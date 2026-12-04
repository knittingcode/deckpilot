//! What a key effect looks like: its kind and bounded parameters.
//!
//! Lengths are in key units of a 72 px key; the compositor scales them to
//! the device's key size. Every parameter is bounded ([`EffectSpec::validate`]);
//! a request outside the bounds is refused, never clamped silently.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// An sRGB colour, written `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    /// Parses `#rrggbb` (either case).
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
        Some(Self([channel(0)?, channel(2)?, channel(4)?]))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("expected a colour #rrggbb"))
    }
}

/// The running yellow of the built-in terminal status (new; Synapse has none).
pub const RUNNING_YELLOW: Rgb = Rgb([0xFA, 0xCC, 0x15]);
/// Synapse's "ready" green.
pub const SUCCESS_GREEN: Rgb = Rgb([0x22, 0xC5, 0x5E]);
/// Synapse's "error" red.
pub const FAILURE_RED: Rgb = Rgb([0xDC, 0x26, 0x26]);
/// Synapse's "idle" grey.
pub const CANCELLED_GREY: Rgb = Rgb([0x9C, 0xA3, 0xAF]);

/// How a pulse moves between its opacities.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Easing {
    /// `(1 − cos 2πp) / 2`: slow at either end.
    #[default]
    Sine,
    /// `1 − |2p − 1|`: linear up and down.
    Triangle,
}

/// What a flash leaves when its flashes are over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FlashRestore {
    /// The key's own look again.
    #[default]
    Restore,
    /// The border stays, solid, for `ms`, then the key's own look.
    Hold { ms: u32 },
}

/// One key effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum EffectSpec {
    /// A border whose opacity rises and falls continuously.
    Pulse {
        color: Rgb,
        /// Percent, 0–100.
        min_opacity: u8,
        /// Percent, 10–100, at least `min_opacity`.
        max_opacity: u8,
        cycle_ms: u32,
        thickness: u8,
        radius: u8,
        #[serde(default)]
        easing: Easing,
        /// Ends by itself after this long; `None`: until stopped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    /// `count` flashes of a border, each `on_ms` shown and `off_ms` not.
    Flash {
        color: Rgb,
        count: u8,
        on_ms: u32,
        off_ms: u32,
        thickness: u8,
        radius: u8,
        #[serde(default)]
        restore: FlashRestore,
    },
    /// A steady border.
    Solid {
        color: Rgb,
        thickness: u8,
        radius: u8,
        /// Ends by itself after this long; `None`: until stopped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
    },
}

/// Bounds of [`EffectSpec`] parameters (key units of a 72 px key; times in
/// milliseconds).
pub mod bounds {
    use std::ops::RangeInclusive;

    pub const OPACITY: RangeInclusive<u8> = 0..=100;
    /// The brightest a pulse reaches must be visible.
    pub const MIN_MAX_OPACITY: u8 = 10;
    pub const CYCLE_MS: RangeInclusive<u32> = 400..=10_000;
    pub const THICKNESS: RangeInclusive<u8> = 1..=12;
    /// A flash may fill the whole key (36 = half of 72).
    pub const FLASH_THICKNESS: RangeInclusive<u8> = 1..=36;
    pub const RADIUS: RangeInclusive<u8> = 0..=24;
    pub const PULSE_TIMEOUT_MS: RangeInclusive<u32> = 1_000..=86_400_000;
    pub const FLASH_COUNT: RangeInclusive<u8> = 1..=10;
    pub const FLASH_PHASE_MS: RangeInclusive<u32> = 50..=2_000;
    /// `count · (on + off)` at most.
    pub const FLASH_TOTAL_MS: u32 = 20_000;
    pub const HOLD_MS: RangeInclusive<u32> = 500..=60_000;
    pub const SOLID_DURATION_MS: RangeInclusive<u32> = 200..=86_400_000;
    /// The timeout of a persistent effect (required).
    pub const PERSISTENT_TIMEOUT_MS: RangeInclusive<u32> = 1_000..=86_400_000;
}

/// Why a spec is invalid: the parameter and its bounds, never other values.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EffectError {
    #[error("{parameter} is out of range ({bounds})")]
    OutOfRange {
        parameter: &'static str,
        bounds: &'static str,
    },
    #[error("minOpacity is above maxOpacity")]
    OpacityOrder,
    #[error("the flashes last longer than {} ms in all", bounds::FLASH_TOTAL_MS)]
    FlashTooLong,
    /// A completion effect outlives its owner, so it must end by itself
    /// (or be persistent with a timeout).
    #[error("a completion effect must end by itself")]
    CompletionUnbounded,
}

impl EffectError {
    /// The stable refusal code.
    pub const CODE: &'static str = "effect-invalid";
}

pub(super) fn check<T: PartialOrd + Copy>(
    value: T,
    range: &std::ops::RangeInclusive<T>,
    parameter: &'static str,
    bounds: &'static str,
) -> Result<(), EffectError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(EffectError::OutOfRange { parameter, bounds })
    }
}

/// Defaults (Synapse's glow ring: 18–100 %, 1.4 s; see the design notes).
pub mod defaults {
    pub const MIN_OPACITY: u8 = 18;
    pub const MAX_OPACITY: u8 = 100;
    pub const CYCLE_MS: u32 = 1_400;
    pub const PULSE_THICKNESS: u8 = 4;
    pub const FLASH_THICKNESS: u8 = 6;
    pub const SOLID_THICKNESS: u8 = 4;
    pub const RADIUS: u8 = 8;
    pub const FLASH_COUNT: u8 = 5;
    pub const FLASH_ON_MS: u32 = 120;
    pub const FLASH_OFF_MS: u32 = 120;
}

impl EffectSpec {
    /// A pulse of `color` with the default parameters.
    pub fn pulse(color: Rgb) -> Self {
        Self::Pulse {
            color,
            min_opacity: defaults::MIN_OPACITY,
            max_opacity: defaults::MAX_OPACITY,
            cycle_ms: defaults::CYCLE_MS,
            thickness: defaults::PULSE_THICKNESS,
            radius: defaults::RADIUS,
            easing: Easing::Sine,
            timeout_ms: None,
        }
    }

    /// `count` flashes of `color` with the default parameters.
    pub fn flash(color: Rgb, count: u8) -> Self {
        Self::Flash {
            color,
            count,
            on_ms: defaults::FLASH_ON_MS,
            off_ms: defaults::FLASH_OFF_MS,
            thickness: defaults::FLASH_THICKNESS,
            radius: defaults::RADIUS,
            restore: FlashRestore::Restore,
        }
    }

    /// A steady border of `color`, until stopped.
    pub fn solid(color: Rgb) -> Self {
        Self::Solid {
            color,
            thickness: defaults::SOLID_THICKNESS,
            radius: defaults::RADIUS,
            duration_ms: None,
        }
    }

    pub fn color(&self) -> Rgb {
        match self {
            Self::Pulse { color, .. } | Self::Flash { color, .. } | Self::Solid { color, .. } => {
                *color
            }
        }
    }

    /// The same effect in another colour.
    #[must_use]
    pub fn with_color(mut self, new: Rgb) -> Self {
        match &mut self {
            Self::Pulse { color, .. } | Self::Flash { color, .. } | Self::Solid { color, .. } => {
                *color = new;
            }
        }
        self
    }

    /// Whether it ends by itself.
    pub fn is_bounded(&self) -> bool {
        crate::key_effects::timing::duration_ms(self).is_some()
    }

    /// Whether it changes over time other than at a few edges (a pulse).
    pub fn is_continuous(&self) -> bool {
        matches!(self, Self::Pulse { min_opacity, max_opacity, .. } if min_opacity != max_opacity)
    }

    /// Checks every parameter against [`bounds`].
    pub fn validate(&self) -> Result<(), EffectError> {
        match *self {
            Self::Pulse {
                min_opacity,
                max_opacity,
                cycle_ms,
                thickness,
                radius,
                timeout_ms,
                ..
            } => {
                check(min_opacity, &bounds::OPACITY, "minOpacity", "0–100")?;
                check(max_opacity, &bounds::OPACITY, "maxOpacity", "0–100")?;
                if max_opacity < bounds::MIN_MAX_OPACITY {
                    return Err(EffectError::OutOfRange {
                        parameter: "maxOpacity",
                        bounds: "10–100",
                    });
                }
                if min_opacity > max_opacity {
                    return Err(EffectError::OpacityOrder);
                }
                check(cycle_ms, &bounds::CYCLE_MS, "cycleMs", "400–10000")?;
                check(thickness, &bounds::THICKNESS, "thickness", "1–12")?;
                check(radius, &bounds::RADIUS, "radius", "0–24")?;
                if let Some(timeout) = timeout_ms {
                    check(
                        timeout,
                        &bounds::PULSE_TIMEOUT_MS,
                        "timeoutMs",
                        "1000–86400000",
                    )?;
                }
                Ok(())
            }
            Self::Flash {
                count,
                on_ms,
                off_ms,
                thickness,
                radius,
                restore,
                ..
            } => {
                check(count, &bounds::FLASH_COUNT, "count", "1–10")?;
                check(on_ms, &bounds::FLASH_PHASE_MS, "onMs", "50–2000")?;
                check(off_ms, &bounds::FLASH_PHASE_MS, "offMs", "50–2000")?;
                if u32::from(count) * (on_ms + off_ms) > bounds::FLASH_TOTAL_MS {
                    return Err(EffectError::FlashTooLong);
                }
                check(thickness, &bounds::FLASH_THICKNESS, "thickness", "1–36")?;
                check(radius, &bounds::RADIUS, "radius", "0–24")?;
                if let FlashRestore::Hold { ms } = restore {
                    check(ms, &bounds::HOLD_MS, "restore.ms", "500–60000")?;
                }
                Ok(())
            }
            Self::Solid {
                thickness,
                radius,
                duration_ms,
                ..
            } => {
                check(thickness, &bounds::THICKNESS, "thickness", "1–12")?;
                check(radius, &bounds::RADIUS, "radius", "0–24")?;
                if let Some(duration) = duration_ms {
                    check(
                        duration,
                        &bounds::SOLID_DURATION_MS,
                        "durationMs",
                        "200–86400000",
                    )?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_hex_text() {
        assert_eq!(Rgb::parse("#FACC15"), Some(RUNNING_YELLOW));
        assert_eq!(RUNNING_YELLOW.to_string(), "#facc15");
        for bad in ["FACC15", "#FACC1", "#FACC15A", "#GGGGGG", "", "#ąąą"] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn specs_have_a_stable_json_form() {
        let pulse = EffectSpec::pulse(RUNNING_YELLOW);
        let json = serde_json::to_value(pulse).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "pulse", "color": "#facc15", "minOpacity": 18, "maxOpacity": 100,
                "cycleMs": 1400, "thickness": 4, "radius": 8, "easing": "sine"
            })
        );
        assert_eq!(serde_json::from_value::<EffectSpec>(json).unwrap(), pulse);
        let flash: EffectSpec = serde_json::from_value(serde_json::json!({
            "type": "flash", "color": "#22c55e", "count": 5, "onMs": 120, "offMs": 120,
            "thickness": 6, "radius": 8, "restore": {"mode": "hold", "ms": 800}
        }))
        .unwrap();
        assert!(matches!(
            flash,
            EffectSpec::Flash {
                restore: FlashRestore::Hold { ms: 800 },
                ..
            }
        ));
        // Unknown fields and kinds are refused, not ignored.
        assert!(
            serde_json::from_value::<EffectSpec>(serde_json::json!({
                "type": "solid", "color": "#000000", "thickness": 2, "radius": 0, "speed": 3
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<EffectSpec>(serde_json::json!({
                "type": "rainbow", "color": "#000000"
            }))
            .is_err()
        );
    }

    #[test]
    fn parameters_are_bounded() {
        for spec in [
            EffectSpec::pulse(RUNNING_YELLOW),
            EffectSpec::flash(SUCCESS_GREEN, 5),
            EffectSpec::solid(FAILURE_RED),
        ] {
            assert_eq!(spec.validate(), Ok(()), "{spec:?}");
        }
        let pulse = |min, max, cycle, thickness, radius, timeout| EffectSpec::Pulse {
            color: RUNNING_YELLOW,
            min_opacity: min,
            max_opacity: max,
            cycle_ms: cycle,
            thickness,
            radius,
            easing: Easing::Sine,
            timeout_ms: timeout,
        };
        assert!(pulse(18, 100, 1400, 4, 8, None).validate().is_ok());
        assert!(pulse(18, 101, 1400, 4, 8, None).validate().is_err());
        assert!(pulse(0, 9, 1400, 4, 8, None).validate().is_err());
        assert_eq!(
            pulse(90, 80, 1400, 4, 8, None).validate(),
            Err(EffectError::OpacityOrder)
        );
        assert!(pulse(18, 100, 399, 4, 8, None).validate().is_err());
        assert!(pulse(18, 100, 10_001, 4, 8, None).validate().is_err());
        assert!(pulse(18, 100, 1400, 0, 8, None).validate().is_err());
        assert!(pulse(18, 100, 1400, 13, 8, None).validate().is_err());
        assert!(pulse(18, 100, 1400, 4, 25, None).validate().is_err());
        assert!(pulse(18, 100, 1400, 4, 8, Some(999)).validate().is_err());
        assert!(
            pulse(18, 100, 1400, 4, 8, Some(86_400_001))
                .validate()
                .is_err()
        );
        assert!(pulse(18, 100, 1400, 4, 8, Some(5_000)).validate().is_ok());

        let flash = |count, on, off, thickness| EffectSpec::Flash {
            color: SUCCESS_GREEN,
            count,
            on_ms: on,
            off_ms: off,
            thickness,
            radius: 0,
            restore: FlashRestore::Restore,
        };
        assert!(flash(0, 120, 120, 6).validate().is_err());
        assert!(flash(11, 120, 120, 6).validate().is_err());
        assert!(flash(5, 49, 120, 6).validate().is_err());
        assert!(flash(5, 120, 2_001, 6).validate().is_err());
        assert_eq!(
            flash(10, 2_000, 2_000, 6).validate(),
            Err(EffectError::FlashTooLong)
        );
        assert!(flash(5, 120, 120, 36).validate().is_ok());
        assert!(flash(5, 120, 120, 37).validate().is_err());
        let hold = |ms| EffectSpec::Flash {
            color: SUCCESS_GREEN,
            count: 5,
            on_ms: 120,
            off_ms: 120,
            thickness: 6,
            radius: 0,
            restore: FlashRestore::Hold { ms },
        };
        assert!(hold(499).validate().is_err());
        assert!(hold(60_001).validate().is_err());
        assert!(hold(500).validate().is_ok());

        let solid = |duration| EffectSpec::Solid {
            color: FAILURE_RED,
            thickness: 4,
            radius: 8,
            duration_ms: duration,
        };
        assert!(solid(Some(199)).validate().is_err());
        assert!(solid(Some(200)).validate().is_ok());
        assert!(solid(None).validate().is_ok());
        // The code is stable, the message names no value.
        assert_eq!(EffectError::CODE, "effect-invalid");
        assert_eq!(
            pulse(18, 100, 5, 4, 8, None)
                .validate()
                .unwrap_err()
                .to_string(),
            "cycleMs is out of range (400–10000)"
        );
    }
}
