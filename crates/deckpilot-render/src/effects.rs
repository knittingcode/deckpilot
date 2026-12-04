//! Key effects drawn over a key's frame (`docs/key-effects.md`): a rounded
//! border band at the effect's colour and opacity. The agent's animator and
//! the app's preview both draw with [`compose`], so they look the same.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "keys are at most a few hundred pixels; channels are 0–255"
)]

use deckpilot_core::key_effects::{EffectSpec, Overlay, timeline};
use deckpilot_device::Frame;

/// The key size effect lengths are given in.
pub const EFFECT_UNIT_PX: f32 = 72.0;

/// The signed distance from `(x, y)` to a rounded rectangle centred at
/// `(cx, cy)` with half sizes `(hx, hy)` and corner radius `r`: negative
/// inside.
fn rounded_rect_distance(x: f32, y: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.min(hx).min(hy).max(0.0);
    let qx = (x - cx).abs() - (hx - r);
    let qy = (y - cy).abs() - (hy - r);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    outside + qx.max(qy).min(0.0) - r
}

/// `base` with `overlay` drawn over it: a band `thickness` wide inside the
/// key's edge, its outer corners rounded by `radius` (both scaled from a
/// 72 px key to the frame's size), anti-aliased over one pixel, blended
/// `base·(1 − a·c) + colour·a·c` in sRGB bytes. Pixels outside the band are
/// the base's, byte for byte.
pub fn compose(base: &Frame, overlay: &Overlay) -> Frame {
    let (width, height) = (base.width(), base.height());
    let mut out = base.clone();
    if width == 0 || height == 0 || overlay.alpha == 0 {
        return out;
    }
    let scale = width.min(height) as f32 / EFFECT_UNIT_PX;
    let thickness = f32::from(overlay.thickness) * scale;
    let radius = f32::from(overlay.radius) * scale;
    let (w, h) = (width as f32, height as f32);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (hx, hy) = (w / 2.0, h / 2.0);
    let (ix, iy) = (hx - thickness, hy - thickness);
    let inner_radius = (radius - thickness).max(0.0);
    let alpha = f32::from(overlay.alpha) / 255.0;
    let color = overlay.color.0;
    // Only the band's rows and columns can change; the middle is skipped.
    let band = thickness.ceil() as u32 + 1;
    for y in 0..height {
        let row_in_band = y < band || y + band >= height;
        for x in 0..width {
            if !row_in_band && x >= band && x + band < width {
                continue;
            }
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let outer = rounded_rect_distance(px, py, cx, cy, hx, hy, radius);
            let inside_outer = (0.5 - outer).clamp(0.0, 1.0);
            let outside_inner = if ix <= 0.0 || iy <= 0.0 {
                1.0
            } else {
                let inner = rounded_rect_distance(px, py, cx, cy, ix, iy, inner_radius);
                (0.5 + inner).clamp(0.0, 1.0)
            };
            let coverage = inside_outer * outside_inner * alpha;
            if coverage <= 0.0 {
                continue;
            }
            let Some(pixel) = base.pixel(x, y) else {
                continue;
            };
            let mut blended = [0; 3];
            for channel in 0..3 {
                let value = f32::from(pixel[channel]) * (1.0 - coverage)
                    + f32::from(color[channel]) * coverage;
                blended[channel] = value.round().clamp(0.0, 255.0) as u8;
            }
            out.put(x, y, blended);
        }
    }
    out
}

/// The frames of `spec` over `base` from its start, each with how long it
/// shows in milliseconds, up to `horizon_ms`: what the app's preview plays,
/// built from the same timing as the device ([`timeline`]). A finished
/// effect ends with the base, shown for 0 ms.
pub fn effect_frames(
    base: &Frame,
    spec: &EffectSpec,
    min_interval_ms: u32,
    horizon_ms: u64,
) -> Vec<(Frame, u64)> {
    timeline(spec, min_interval_ms, horizon_ms)
        .into_iter()
        .map(|(overlay, shown)| {
            let frame = overlay.map_or_else(|| base.clone(), |overlay| compose(base, &overlay));
            (frame, shown)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use deckpilot_core::key_effects::{
        EffectSpec, FAILURE_RED, RUNNING_YELLOW, Rgb, SUCCESS_GREEN,
    };

    use super::*;

    fn overlay(color: Rgb, alpha: u8, thickness: u8, radius: u8) -> Overlay {
        Overlay {
            color,
            alpha,
            thickness,
            radius,
        }
    }

    /// A base with distinct pixels, so a changed pixel is noticed.
    fn base(side: u32) -> Frame {
        let mut rgb = Vec::new();
        for y in 0..side {
            for x in 0..side {
                rgb.extend([(x * 3) as u8, (y * 3) as u8, 77]);
            }
        }
        Frame::from_rgb(side, side, rgb).unwrap()
    }

    #[test]
    fn the_band_is_the_colour_and_the_middle_is_untouched() {
        let base = base(72);
        let frame = compose(&base, &overlay(SUCCESS_GREEN, 255, 6, 0));
        // Inside the band: the colour exactly (opaque, no corner rounding).
        for (x, y) in [(0, 0), (3, 36), (36, 1), (71, 71), (66, 40), (5, 5)] {
            assert_eq!(frame.pixel(x, y), Some(SUCCESS_GREEN.0), "{x},{y}");
        }
        // Beyond it: the base, byte for byte.
        for y in 7..65 {
            for x in 7..65 {
                assert_eq!(frame.pixel(x, y), base.pixel(x, y), "{x},{y}");
            }
        }
    }

    #[test]
    fn rounded_corners_leave_the_corner_to_the_base_and_blend_the_edge() {
        let base = Frame::filled(72, 72, [0, 0, 0]);
        let frame = compose(&base, &overlay(FAILURE_RED, 255, 4, 12));
        assert_eq!(frame.pixel(0, 0), Some([0, 0, 0]), "outside the corner");
        assert_eq!(frame.pixel(36, 0), Some(FAILURE_RED.0), "an edge's middle");
        // Somewhere on the curve the band is partly covered.
        let partial = (0..12).any(|i| {
            let [r, ..] = frame.pixel(i, 12 - i).unwrap();
            r > 0 && r < FAILURE_RED.0[0]
        });
        assert!(partial, "anti-aliased");
    }

    #[test]
    fn opacity_blends_with_the_base() {
        let base = Frame::filled(72, 72, [100, 100, 100]);
        let frame = compose(&base, &overlay(Rgb([200, 0, 100]), 128, 4, 0));
        let [r, g, b] = frame.pixel(1, 36).unwrap();
        // 100 + (200 − 100)·0.502 ≈ 150; 100·0.498 ≈ 50; 100.
        assert!((149..=151).contains(&r), "{r}");
        assert!((49..=51).contains(&g), "{g}");
        assert_eq!(b, 100);
        // Fully transparent: the base itself.
        assert_eq!(compose(&base, &overlay(Rgb([200, 0, 0]), 0, 4, 0)), base);
    }

    #[test]
    fn lengths_scale_with_the_key_size() {
        for side in [72_u32, 80, 96, 120, 144] {
            let frame = compose(
                &Frame::filled(side, side, [0; 3]),
                &overlay(RUNNING_YELLOW, 255, 4, 0),
            );
            let band = (0..side)
                .take_while(|x| frame.pixel(*x, side / 2) == Some(RUNNING_YELLOW.0))
                .count();
            let expected = (4.0 * side as f32 / 72.0).floor() as usize;
            assert!(
                band == expected || band == expected + 1,
                "{side}: {band} vs {expected}"
            );
            assert_eq!((frame.width(), frame.height()), (side, side));
        }
    }

    #[test]
    fn the_thickest_flash_fills_the_key() {
        let base = Frame::filled(72, 72, [1, 2, 3]);
        let frame = compose(&base, &overlay(SUCCESS_GREEN, 255, 36, 0));
        assert_eq!(frame, Frame::filled(72, 72, SUCCESS_GREEN.0));
    }

    #[test]
    fn preview_frames_follow_the_device_timing() {
        let base = base(72);
        let frames = effect_frames(&base, &EffectSpec::flash(SUCCESS_GREEN, 5), 100, 10_000);
        let flashes = frames.iter().filter(|(frame, _)| *frame != base).count();
        assert_eq!(flashes, 5);
        let total: u64 = frames.iter().map(|(_, ms)| ms).sum();
        assert_eq!(total, 1_200);
        assert_eq!(
            frames.last().map(|(frame, ms)| (frame == &base, *ms)),
            Some((true, 0))
        );
        // A pulse: a frame per change, bounded by the interval.
        let pulse = effect_frames(&base, &EffectSpec::pulse(RUNNING_YELLOW), 100, 1_400);
        assert!(pulse.len() <= 15, "{}", pulse.len());
        assert!(pulse[..pulse.len() - 1].iter().all(|(_, ms)| *ms >= 100));
    }

    /// What effects cost on the device: compose + JPEG (quality 90, as the
    /// HID driver sends it) per frame, and frames and bytes per second of
    /// one key, for a pulse at several frame intervals and for flashes.
    /// Run with `cargo test --release -p deckpilot-render cost -- --nocapture`
    /// for the numbers in `docs/key-effects.md`.
    #[test]
    fn the_cost_of_an_effect_is_bounded() {
        let icons = crate::Icons::default();
        let face = deckpilot_core::KeyFace::new(deckpilot_core::FaceStyle::Action, "Deploy")
            .with_symbol(Some("rocket"));
        let jpeg = |frame: &Frame| {
            let image =
                image::RgbImage::from_raw(frame.width(), frame.height(), frame.rgb().to_vec())
                    .unwrap();
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
                .encode_image(&image)
                .unwrap();
            bytes.len()
        };
        for side in [72_u32, 96, 120] {
            let base = crate::render_for(
                &face,
                side,
                side,
                &icons,
                &deckpilot_core::DefaultAppearance::BUILTIN,
            );
            for interval in [50_u32, 66, 100, 150] {
                let spec = EffectSpec::pulse(RUNNING_YELLOW);
                let cycle: u32 = 1_400;
                let frames = effect_frames(&base, &spec, interval, u64::from(cycle));
                let started = std::time::Instant::now();
                let mut bytes = 0;
                for (frame, _) in &frames {
                    // Composed again, as the animator does on a cache miss.
                    let _ = compose(&base, &overlay(RUNNING_YELLOW, 200, 4, 8));
                    bytes += jpeg(frame);
                }
                let per_frame = started.elapsed().as_secs_f64() / frames.len() as f64;
                let fps = frames.len() as f64 / (f64::from(cycle) / 1000.0);
                let rate = bytes as f64 / (f64::from(cycle) / 1000.0);
                eprintln!(
                    "{side} px pulse @ {interval} ms: {} frames per 1.4 s cycle = {fps:.1} frames/s, \
                     {:.3} ms per frame (compose + JPEG), {:.1} KB/s; 15 keys: {:.1} % of a core, {:.0} KB/s",
                    frames.len(),
                    per_frame * 1000.0,
                    rate / 1024.0,
                    per_frame * fps * 15.0 * 100.0,
                    rate * 15.0 / 1024.0,
                );
                assert!(
                    frames.len() as f64 <= (f64::from(cycle) / f64::from(interval)).ceil(),
                    "{fps}"
                );
                // Generous for unoptimized builds; see docs/key-effects.md
                // for the release numbers.
                assert!(per_frame < 0.05, "{per_frame}");
                assert!(rate < 400.0 * 1024.0, "{rate}");
            }
            let flash = effect_frames(&base, &EffectSpec::flash(SUCCESS_GREEN, 5), 100, 10_000);
            let writes = flash.iter().filter(|(_, ms)| *ms > 0).count();
            let bytes: usize = flash.iter().map(|(frame, _)| jpeg(frame)).sum();
            eprintln!(
                "{side} px flash x5: {writes} writes in 1.2 s, {:.1} KB in all",
                bytes as f64 / 1024.0
            );
            assert_eq!(writes, 10);
        }
    }
}
