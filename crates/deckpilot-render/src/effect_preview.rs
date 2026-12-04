//! The app's previews of key effects (`docs/key-effects.md`, "Previews"):
//! the frames the device would show, from the same timing
//! ([`deckpilot_core::key_effects::timeline`]) and the same drawing
//! ([`compose`]), never from code of their own.
//!
//! - [`plan`]: how much of an effect a preview plays, and whether it loops
//!   (a pulse's cycle) or plays once (flashes).
//! - [`effect_frames`](crate::effect_frames) over a sample key: the
//!   settings page's preview.
//! - [`overlay_rgba`]: only the border, with its coverage as alpha, to lay
//!   over a key image the app already shows (the editor's device mirror).
//!   It is recovered from [`compose`] itself: over black and over white the
//!   band blends to `c·a` and `255·(1 − a) + c·a`, so `a` and `c` follow
//!   exactly (within rounding), and the browser's `source-over` draws
//!   `base·(1 − a) + c·a` again.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "channels and alphas are 0–255"
)]

use deckpilot_core::key_effects::{EffectSpec, Overlay, Sample, duration_ms, sample};
use deckpilot_device::Frame;
use image::RgbaImage;

use crate::effects::compose;

/// The device's frame interval for a pulse (the agent's
/// `EFFECT_INTERVAL_MS`): a preview steps as the device does.
pub const PREVIEW_FRAME_INTERVAL_MS: u32 = 100;
/// The longest a preview plays: flashes with their hold (at most 80 s)
/// fit, a long border is shown as one frame.
pub const MAX_PREVIEW_MS: u64 = 90_000;
/// Key sizes a preview is drawn at, in pixels.
pub const PREVIEW_PIXELS: std::ops::RangeInclusive<u32> = 24..=288;

/// What a preview of an effect plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewPlan {
    /// How far the frames go, from the start.
    pub horizon_ms: u64,
    /// The frames repeat (one cycle of a pulse) until the effect ends.
    pub looping: bool,
    /// When the effect ends by itself, if it does.
    pub duration_ms: Option<u64>,
}

/// How much of `spec` a preview plays.
pub fn plan(spec: &EffectSpec) -> PreviewPlan {
    let duration = duration_ms(spec);
    match *spec {
        EffectSpec::Pulse { cycle_ms, .. } => {
            let cycle = u64::from(cycle_ms);
            match duration {
                Some(end) if end <= cycle => PreviewPlan {
                    horizon_ms: end + 1,
                    looping: false,
                    duration_ms: duration,
                },
                _ => PreviewPlan {
                    horizon_ms: cycle,
                    looping: true,
                    duration_ms: duration,
                },
            }
        }
        EffectSpec::Flash { .. } | EffectSpec::Solid { .. } => PreviewPlan {
            // One past the end, so the timeline says it finished.
            horizon_ms: duration.map_or(1, |end| end + 1).min(MAX_PREVIEW_MS),
            looping: false,
            duration_ms: duration,
        },
    }
}

/// The overlay that stands for `spec` when nothing may move (reduced
/// motion): a pulse at its brightest, a flash lit, a border as it is.
pub fn still_overlay(spec: &EffectSpec) -> Option<Overlay> {
    let at = match *spec {
        EffectSpec::Pulse { cycle_ms, .. } => u64::from(cycle_ms) / 2,
        EffectSpec::Flash { .. } | EffectSpec::Solid { .. } => 0,
    };
    match sample(spec, at) {
        Sample::Show(overlay) => overlay,
        Sample::Finished => None,
    }
}

/// Only the border of `overlay` on a `width` × `height` key: its colour
/// with the coverage [`compose`] gives each pixel as alpha; transparent
/// elsewhere (and everywhere for `None`).
pub fn overlay_rgba(width: u32, height: u32, overlay: Option<&Overlay>) -> RgbaImage {
    let mut image = RgbaImage::new(width, height);
    let Some(overlay) = overlay else {
        return image;
    };
    let black = compose(&Frame::filled(width, height, [0, 0, 0]), overlay);
    let white = compose(&Frame::filled(width, height, [255, 255, 255]), overlay);
    for y in 0..height {
        for x in 0..width {
            let (Some(over_black), Some(over_white)) = (black.pixel(x, y), white.pixel(x, y))
            else {
                continue;
            };
            // `white − black = 255·(1 − a)` in every channel.
            let spread: u32 = (0..3)
                .map(|c| u32::from(over_white[c].saturating_sub(over_black[c])))
                .sum();
            let alpha = 255.0 - f64::from(spread) / 3.0;
            if alpha < 0.5 {
                continue;
            }
            let colour =
                over_black.map(|c| (f64::from(c) * 255.0 / alpha).round().min(255.0) as u8);
            image.put_pixel(
                x,
                y,
                image::Rgba([colour[0], colour[1], colour[2], alpha.round() as u8]),
            );
        }
    }
    image
}

/// [`overlay_rgba`] as PNG.
pub fn overlay_png(width: u32, height: u32, overlay: Option<&Overlay>) -> Option<Vec<u8>> {
    let mut png = Vec::new();
    overlay_rgba(width, height, overlay)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

#[cfg(test)]
mod tests {
    use deckpilot_core::key_effects::{
        EffectSpec, FAILURE_RED, FlashRestore, RUNNING_YELLOW, SUCCESS_GREEN, timeline,
    };

    use super::*;

    #[test]
    fn pulses_loop_a_cycle_and_flashes_play_once() {
        let pulse = EffectSpec::pulse(RUNNING_YELLOW);
        assert_eq!(
            plan(&pulse),
            PreviewPlan {
                horizon_ms: 1_400,
                looping: true,
                duration_ms: None
            }
        );
        let flash = EffectSpec::flash(SUCCESS_GREEN, 5);
        let flashes = plan(&flash);
        assert_eq!((flashes.looping, flashes.duration_ms), (false, Some(1_200)));
        // The device's frames: 5 on, 5 off (merged), then the end.
        let frames = timeline(&flash, PREVIEW_FRAME_INTERVAL_MS, flashes.horizon_ms);
        assert_eq!(frames.len(), 11, "{frames:?}");
        assert_eq!(frames.last(), Some(&(None, 0)));
        let shown: u64 = frames.iter().map(|(_, ms)| ms).sum();
        assert_eq!(shown, 1_200);
        // A pulse that ends within its first cycle plays once.
        let short = EffectSpec::Pulse {
            color: FAILURE_RED,
            min_opacity: 18,
            max_opacity: 100,
            cycle_ms: 1_400,
            thickness: 4,
            radius: 8,
            easing: deckpilot_core::key_effects::Easing::Sine,
            timeout_ms: Some(1_000),
        };
        assert!(!plan(&short).looping);
        // A steady border without end is one frame.
        let solid = EffectSpec::solid(FAILURE_RED);
        let frames = timeline(&solid, PREVIEW_FRAME_INTERVAL_MS, plan(&solid).horizon_ms);
        assert_eq!(frames.len(), 1);
        // A hold is one more frame, within the preview's length.
        let held = EffectSpec::Flash {
            color: SUCCESS_GREEN,
            count: 10,
            on_ms: 1_000,
            off_ms: 1_000,
            thickness: 6,
            radius: 8,
            restore: FlashRestore::Hold { ms: 60_000 },
        };
        assert_eq!(plan(&held).duration_ms, Some(80_000));
        assert!(plan(&held).horizon_ms <= MAX_PREVIEW_MS);
    }

    #[test]
    fn the_still_frame_is_the_brightest() {
        let pulse = EffectSpec::pulse(RUNNING_YELLOW);
        assert_eq!(still_overlay(&pulse).unwrap().alpha, 255);
        assert_eq!(
            still_overlay(&EffectSpec::flash(SUCCESS_GREEN, 2))
                .unwrap()
                .color,
            SUCCESS_GREEN
        );
    }

    /// Laid over a key in the browser (`source-over`), the overlay gives
    /// what the device shows ([`compose`]) within rounding.
    #[test]
    fn the_overlay_over_a_key_is_what_the_device_composes() {
        let overlay = Overlay {
            color: RUNNING_YELLOW,
            alpha: 140,
            thickness: 4,
            radius: 8,
        };
        let mut rgb = Vec::new();
        for y in 0..72u32 {
            for x in 0..72u32 {
                rgb.extend([(x * 3) as u8, (y * 3) as u8, 90]);
            }
        }
        let base = Frame::from_rgb(72, 72, rgb).unwrap();
        let device = compose(&base, &overlay);
        let layer = overlay_rgba(72, 72, Some(&overlay));
        let mut worst = 0;
        for y in 0..72 {
            for x in 0..72 {
                let under = base.pixel(x, y).unwrap();
                let image::Rgba([r, g, b, a]) = *layer.get_pixel(x, y);
                let a = f64::from(a) / 255.0;
                for (c, top) in [r, g, b].into_iter().enumerate() {
                    let browser = (f64::from(under[c]) * (1.0 - a) + f64::from(top) * a).round();
                    let diff = (browser - f64::from(device.pixel(x, y).unwrap()[c])).abs();
                    worst = worst.max(diff as u8);
                }
            }
        }
        assert!(worst <= 3, "{worst}");
        // The middle is untouched: fully transparent.
        assert_eq!(layer.get_pixel(36, 36).0[3], 0);
        assert_eq!(overlay_rgba(8, 8, None).get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert!(
            overlay_png(72, 72, Some(&overlay))
                .unwrap()
                .starts_with(b"\x89PNG")
        );
    }
}
