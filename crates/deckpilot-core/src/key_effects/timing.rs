//! The timing of key effects, as pure functions of the time since an
//! effect started. The device's animator and the app's preview call the
//! same functions, so both show the same thing at the same moment.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "alphas are 0–255 and times at most a day in milliseconds"
)]

use super::spec::{Easing, EffectSpec, FlashRestore, Rgb};

/// Distinct alpha levels a pulse is quantized to: a frame changes only
/// when its level does, so a slow pulse sends fewer frames.
pub const ALPHA_LEVELS: u8 = 32;

/// Step of the search for a pulse's next visible change, in milliseconds.
const SEARCH_STEP_MS: u64 = 5;

/// What is drawn over a key at one moment: a rounded border.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Overlay {
    pub color: Rgb,
    /// 0–255, one of [`ALPHA_LEVELS`] levels.
    pub alpha: u8,
    /// Key units of a 72 px key.
    pub thickness: u8,
    /// Key units of a 72 px key.
    pub radius: u8,
}

/// An effect at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sample {
    /// Running; `None` draws nothing now (a flash between flashes).
    Show(Option<Overlay>),
    /// Over: the key's own look.
    Finished,
}

/// `alpha` (0–1) to the nearest of [`ALPHA_LEVELS`] levels, as 0–255.
pub fn quantize(alpha: f64) -> u8 {
    let top = f64::from(ALPHA_LEVELS - 1);
    let level = (alpha.clamp(0.0, 1.0) * top).round();
    (level * 255.0 / top).round() as u8
}

/// How long the effect lasts in all, if it ends by itself.
pub fn duration_ms(spec: &EffectSpec) -> Option<u64> {
    match *spec {
        EffectSpec::Pulse { timeout_ms, .. } => timeout_ms.map(u64::from),
        EffectSpec::Flash {
            count,
            on_ms,
            off_ms,
            restore,
            ..
        } => {
            let flashes = u64::from(count) * u64::from(on_ms + off_ms);
            Some(match restore {
                FlashRestore::Restore => flashes,
                FlashRestore::Hold { ms } => flashes + u64::from(ms),
            })
        }
        EffectSpec::Solid { duration_ms, .. } => duration_ms.map(u64::from),
    }
}

/// The pulse's weight (0–1) at `phase` (0–1) of its cycle; 0 at the start.
fn weight(easing: Easing, phase: f64) -> f64 {
    match easing {
        Easing::Sine => (1.0 - (std::f64::consts::TAU * phase).cos()) / 2.0,
        Easing::Triangle => 1.0 - (2.0 * phase - 1.0).abs(),
    }
}

/// `spec` at `elapsed_ms` after it started.
pub fn sample(spec: &EffectSpec, elapsed_ms: u64) -> Sample {
    if duration_ms(spec).is_some_and(|end| elapsed_ms >= end) {
        return Sample::Finished;
    }
    match *spec {
        EffectSpec::Pulse {
            color,
            min_opacity,
            max_opacity,
            cycle_ms,
            thickness,
            radius,
            easing,
            ..
        } => {
            let cycle = u64::from(cycle_ms.max(1));
            let phase = (elapsed_ms % cycle) as f64 / cycle as f64;
            let (min, max) = (f64::from(min_opacity), f64::from(max_opacity));
            let opacity = (min + (max - min) * weight(easing, phase)) / 100.0;
            Sample::Show(Some(Overlay {
                color,
                alpha: quantize(opacity),
                thickness,
                radius,
            }))
        }
        EffectSpec::Flash {
            color,
            count,
            on_ms,
            off_ms,
            thickness,
            radius,
            ..
        } => {
            let period = u64::from(on_ms + off_ms).max(1);
            let border = Overlay {
                color,
                alpha: 255,
                thickness,
                radius,
            };
            if elapsed_ms / period >= u64::from(count) {
                // Holding (Restore is finished above).
                Sample::Show(Some(border))
            } else {
                Sample::Show((elapsed_ms % period < u64::from(on_ms)).then_some(border))
            }
        }
        EffectSpec::Solid {
            color,
            thickness,
            radius,
            ..
        } => Sample::Show(Some(Overlay {
            color,
            alpha: 255,
            thickness,
            radius,
        })),
    }
}

/// When (milliseconds since the start) [`sample`] next differs from its
/// value at `elapsed_ms`; `None` when it never does.
///
/// A pulse is sampled no sooner than `min_interval_ms` after `elapsed_ms`
/// (its frame rate), except that its end is exact. A flash and a solid
/// border change only at their edges, which are exact: their rate is
/// bounded by their own parameters (at least 50 ms per phase), and a
/// skipped edge would change the number of flashes.
pub fn next_change_ms(spec: &EffectSpec, elapsed_ms: u64, min_interval_ms: u32) -> Option<u64> {
    let end = duration_ms(spec);
    if end.is_some_and(|end| elapsed_ms >= end) {
        return None;
    }
    match *spec {
        EffectSpec::Pulse { cycle_ms, .. } => {
            let now = sample(spec, elapsed_ms);
            let horizon = elapsed_ms + u64::from(cycle_ms) + u64::from(min_interval_ms);
            let mut at = elapsed_ms + u64::from(min_interval_ms.max(1));
            while at <= horizon {
                if let Some(end) = end
                    && at >= end
                {
                    return Some(end);
                }
                if sample(spec, at) != now {
                    return Some(at);
                }
                at += SEARCH_STEP_MS;
            }
            // Never changes within a cycle (min = max): only its end.
            end
        }
        EffectSpec::Flash { on_ms, off_ms, .. } => {
            let period = u64::from(on_ms + off_ms).max(1);
            let flashes = flashes_end(spec);
            if elapsed_ms >= flashes {
                // Holding until the end.
                return end;
            }
            let start = elapsed_ms / period * period;
            let phase = elapsed_ms - start;
            Some(if phase < u64::from(on_ms) {
                start + u64::from(on_ms)
            } else {
                start + period
            })
        }
        EffectSpec::Solid { .. } => end,
    }
}

/// When a flash's last flash is over.
fn flashes_end(spec: &EffectSpec) -> u64 {
    match *spec {
        EffectSpec::Flash {
            count,
            on_ms,
            off_ms,
            ..
        } => u64::from(count) * u64::from(on_ms + off_ms),
        _ => 0,
    }
}

/// The overlays of `spec` from its start until it ends, or `horizon_ms`
/// at most, each with how long it shows, stepping by [`next_change_ms`]:
/// what the app's preview plays, frame for frame what the device shows.
/// Consecutive equal samples are merged; the end is a last `None` of
/// length 0 when the effect finished before the horizon.
pub fn timeline(
    spec: &EffectSpec,
    min_interval_ms: u32,
    horizon_ms: u64,
) -> Vec<(Option<Overlay>, u64)> {
    let mut frames: Vec<(Option<Overlay>, u64)> = Vec::new();
    let mut at = 0;
    while at < horizon_ms {
        let Sample::Show(overlay) = sample(spec, at) else {
            frames.push((None, 0));
            break;
        };
        let until = next_change_ms(spec, at, min_interval_ms)
            .unwrap_or(horizon_ms)
            .min(horizon_ms);
        match frames.last_mut() {
            Some((last, shown)) if *last == overlay => *shown += until - at,
            _ => frames.push((overlay, until - at)),
        }
        at = until;
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::super::spec::{CANCELLED_GREY, FAILURE_RED, RUNNING_YELLOW, SUCCESS_GREEN};
    use super::*;

    fn alpha(sample: Sample) -> Option<u8> {
        match sample {
            Sample::Show(overlay) => overlay.map(|o| o.alpha),
            Sample::Finished => None,
        }
    }

    #[test]
    fn a_pulse_starts_at_its_minimum_and_peaks_half_way() {
        let pulse = EffectSpec::pulse(RUNNING_YELLOW);
        // 18 % → level round(0.18·31) = 6 → 49.
        assert_eq!(alpha(sample(&pulse, 0)), Some(quantize(0.18)));
        assert_eq!(quantize(0.18), 49);
        assert_eq!(alpha(sample(&pulse, 700)), Some(255));
        // Symmetric, and periodic: the next cycle repeats it.
        for t in (0..1400).step_by(35) {
            assert_eq!(sample(&pulse, t), sample(&pulse, 1400 - t), "{t}");
            assert_eq!(sample(&pulse, t), sample(&pulse, t + 1400), "{t}");
        }
        // Rises in the first half.
        let rising: Vec<u8> = (0..=700)
            .step_by(50)
            .map(|t| alpha(sample(&pulse, t)).unwrap())
            .collect();
        assert!(rising.windows(2).all(|w| w[0] <= w[1]), "{rising:?}");
        // The colour, thickness and radius are the spec's.
        let Sample::Show(Some(overlay)) = sample(&pulse, 300) else {
            panic!()
        };
        assert_eq!(
            (overlay.color, overlay.thickness, overlay.radius),
            (RUNNING_YELLOW, 4, 8)
        );
    }

    #[test]
    fn the_triangle_easing_is_linear() {
        let triangle = EffectSpec::Pulse {
            color: RUNNING_YELLOW,
            min_opacity: 0,
            max_opacity: 100,
            cycle_ms: 1000,
            thickness: 4,
            radius: 8,
            easing: Easing::Triangle,
            timeout_ms: None,
        };
        assert_eq!(alpha(sample(&triangle, 250)), Some(quantize(0.5)));
        assert_eq!(alpha(sample(&triangle, 750)), Some(quantize(0.5)));
        assert_eq!(alpha(sample(&triangle, 500)), Some(255));
        assert_eq!(alpha(sample(&triangle, 0)), Some(0));
    }

    #[test]
    fn a_pulse_ends_at_its_timeout_only() {
        let mut pulse = EffectSpec::pulse(RUNNING_YELLOW);
        assert!(matches!(sample(&pulse, 86_400_000 * 2), Sample::Show(_)));
        if let EffectSpec::Pulse { timeout_ms, .. } = &mut pulse {
            *timeout_ms = Some(3_000);
        }
        assert!(matches!(sample(&pulse, 2_999), Sample::Show(Some(_))));
        assert_eq!(sample(&pulse, 3_000), Sample::Finished);
        // The end is exact even between frames.
        assert_eq!(next_change_ms(&pulse, 2_990, 100), Some(3_000));
        assert_eq!(next_change_ms(&pulse, 3_000, 100), None);
    }

    #[test]
    fn pulse_frames_are_at_least_the_interval_apart_and_always_change() {
        let pulse = EffectSpec::pulse(RUNNING_YELLOW);
        for interval in [66, 100, 150] {
            let mut at = 0;
            let mut changes = 0;
            while at < 1400 * 3 {
                let next = next_change_ms(&pulse, at, interval).unwrap();
                assert!(next >= at + u64::from(interval), "{at} → {next}");
                assert_ne!(sample(&pulse, at), sample(&pulse, next), "{at} → {next}");
                at = next;
                changes += 1;
            }
            // Bounded by the interval: at most 3 cycles · 1400 / interval.
            assert!(changes <= 3 * 1400 / interval as usize + 1, "{changes}");
            assert!(changes >= 3 * 1400 / (2 * interval as usize), "{changes}");
        }
    }

    #[test]
    fn five_flashes_are_ten_edges_with_exact_on_and_off_phases() {
        let flash = EffectSpec::flash(SUCCESS_GREEN, 5);
        let mut edges = Vec::new();
        let mut at = 0;
        while let Some(next) = next_change_ms(&flash, at, 100) {
            edges.push(next);
            at = next;
        }
        assert_eq!(
            edges,
            [120, 240, 360, 480, 600, 720, 840, 960, 1080, 1200],
            "on 120, off 120, five times"
        );
        for i in 0..5 {
            let start = i * 240;
            let on = sample(&flash, start);
            let Sample::Show(Some(overlay)) = on else {
                panic!("{start}")
            };
            assert_eq!((overlay.color, overlay.alpha), (SUCCESS_GREEN, 255));
            assert_eq!(sample(&flash, start + 119), on);
            assert_eq!(sample(&flash, start + 120), Sample::Show(None));
            assert_eq!(sample(&flash, start + 239), Sample::Show(None));
        }
        assert_eq!(sample(&flash, 1200), Sample::Finished);
        // Visible flashes in the timeline: exactly five.
        let timeline = timeline(&flash, 100, 10_000);
        let shown = timeline.iter().filter(|(o, _)| o.is_some()).count();
        assert_eq!(shown, 5, "{timeline:?}");
        assert_eq!(timeline.last(), Some(&(None, 0)));
        let total: u64 = timeline.iter().map(|(_, ms)| ms).sum();
        assert_eq!(total, 1200);
    }

    #[test]
    fn a_held_flash_stays_solid_then_ends() {
        let flash = EffectSpec::Flash {
            color: FAILURE_RED,
            count: 2,
            on_ms: 100,
            off_ms: 100,
            thickness: 6,
            radius: 8,
            restore: FlashRestore::Hold { ms: 1_000 },
        };
        assert_eq!(duration_ms(&flash), Some(1_400));
        assert!(matches!(sample(&flash, 400), Sample::Show(Some(_))));
        assert!(matches!(sample(&flash, 1_399), Sample::Show(Some(_))));
        assert_eq!(sample(&flash, 1_400), Sample::Finished);
        assert_eq!(next_change_ms(&flash, 300, 100), Some(400));
        assert_eq!(next_change_ms(&flash, 400, 100), Some(1_400));
    }

    #[test]
    fn a_solid_border_changes_only_when_it_ends() {
        let solid = EffectSpec::solid(CANCELLED_GREY);
        assert_eq!(next_change_ms(&solid, 0, 100), None, "no timer at all");
        assert_eq!(
            alpha(sample(&solid, 1_000_000)),
            Some(255),
            "the same forever"
        );
        let timed = EffectSpec::Solid {
            color: CANCELLED_GREY,
            thickness: 4,
            radius: 8,
            duration_ms: Some(2_000),
        };
        assert_eq!(next_change_ms(&timed, 0, 100), Some(2_000));
        assert_eq!(sample(&timed, 2_000), Sample::Finished);
    }

    #[test]
    fn a_pulse_that_never_changes_has_no_timer() {
        let steady = EffectSpec::Pulse {
            color: RUNNING_YELLOW,
            min_opacity: 60,
            max_opacity: 60,
            cycle_ms: 1_000,
            thickness: 4,
            radius: 8,
            easing: Easing::Sine,
            timeout_ms: None,
        };
        assert!(!steady.is_continuous());
        assert_eq!(next_change_ms(&steady, 0, 100), None);
    }
}
