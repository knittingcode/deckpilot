//! The capability operations of plugin API 1.15's `keyEffects` kind
//! (`docs/key-effects.md`, "Plugins"): `keyEffect.set` and
//! `keyEffect.clear`.
//!
//! A plugin **describes** a temporary effect on a key (a pulsing,
//! flashing or steady border); DeckPilot draws it, on the device and in
//! the app's preview, and restores the key's own look when it ends. The
//! plugin never sends pixels, never names a USB device and never changes
//! the key's stored configuration.
//!
//! Which keys a plugin may reach is its `keyEffects` grant's
//! [`KeyEffectsScope`]:
//!
//! - `trigger`: only the key that started the invocation's run;
//! - `layout`: also the other keys of that device and layout;
//! - `devices`: any key, by a key id a workflow handed the plugin.
//!
//! The effect JSON is DeckPilot's own (`{"type":"pulse",…}`), with the
//! same fields and the same bounds; the agent checks every bound and
//! refuses a request outside them, never clamping it. Each plugin is
//! limited in how many effects it holds and how often it sets or clears
//! them; its effects end with the run that set them, and all of them
//! when the plugin stops, crashes, is disabled or uninstalled.
//!
//! Added compatibly within ABI 1: a guest built before them never sends
//! them, and a host or agent that predates them refuses the unknown op.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::capability::RequestError;

/// Longest key id (`dk1:…`) a request may name, in bytes.
pub const MAX_KEY_ID: usize = 256;

/// Longest effect instance id (`fx-<n>`), in bytes.
pub const MAX_INSTANCE_ID: usize = 24;

/// The highest key index a `layoutKey` target may name.
pub const MAX_LAYOUT_KEY_INDEX: u16 = 255;

/// The longest a plugin's effect may last, in milliseconds (one hour):
/// a pulse's `timeoutMs`, a steady border's `durationMs` and a
/// `persistentTimeoutMs`. A pulse or a steady border without its own end
/// is given this one by the host.
pub const MAX_PLUGIN_EFFECT_MS: u32 = 3_600_000;

/// The shortest `persistentTimeoutMs`.
pub const MIN_PERSISTENT_TIMEOUT_MS: u32 = 1_000;

/// Which keys a `keyEffects` grant reaches; each one includes the ones
/// before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyEffectsScope {
    /// The key that started the run (low tier).
    Trigger,
    /// Every key of the trigger's device and layout (medium tier).
    Layout,
    /// Any key of any device (high tier).
    Devices,
}

impl KeyEffectsScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trigger => "trigger",
            Self::Layout => "layout",
            Self::Devices => "devices",
        }
    }

    /// Whether this grant reaches what `needed` reaches.
    pub fn covers(self, needed: Self) -> bool {
        self >= needed
    }
}

impl fmt::Display for KeyEffectsScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where an effect goes: `"trigger"`, `{"layoutKey": 3}` or
/// `{"key": "dk1:…"}`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "RawTarget", into = "RawTarget")]
pub enum EffectTarget {
    /// The key that started the run.
    #[default]
    Trigger,
    /// Another key of the trigger's device, layout and page, by index.
    LayoutKey(u16),
    /// Any key, by the id a workflow handed the plugin
    /// (`workflow.trigger.key.id` of a run).
    Key(String),
}

impl EffectTarget {
    /// The grant scope the target needs at least. A `key` may still be
    /// refused under `layout` when it is not on the trigger's device and
    /// layout; only the host knows that.
    pub fn needs(&self) -> KeyEffectsScope {
        match self {
            Self::Trigger => KeyEffectsScope::Trigger,
            Self::LayoutKey(_) | Self::Key(_) => KeyEffectsScope::Layout,
        }
    }

    fn validate(&self) -> Result<(), RequestError> {
        match self {
            Self::Trigger => Ok(()),
            Self::LayoutKey(index) if *index <= MAX_LAYOUT_KEY_INDEX => Ok(()),
            Self::LayoutKey(_) => Err(RequestError::TooLarge("layoutKey")),
            Self::Key(id) if id.len() > MAX_KEY_ID => Err(RequestError::TooLarge("key")),
            Self::Key(id) if !id.starts_with("dk1:") || id.chars().any(char::is_control) => {
                Err(RequestError::Invalid("key"))
            }
            Self::Key(_) => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RawTarget {
    Name(String),
    LayoutKey {
        #[serde(rename = "layoutKey")]
        layout_key: u16,
    },
    Key {
        key: String,
    },
}

impl TryFrom<RawTarget> for EffectTarget {
    type Error = String;

    fn try_from(raw: RawTarget) -> Result<Self, String> {
        match raw {
            RawTarget::Name(name) if name == "trigger" => Ok(Self::Trigger),
            RawTarget::Name(_) => {
                Err("a target is \"trigger\", {\"layoutKey\": n} or {\"key\": id}".into())
            }
            RawTarget::LayoutKey { layout_key } => Ok(Self::LayoutKey(layout_key)),
            RawTarget::Key { key } => Ok(Self::Key(key)),
        }
    }
}

impl From<EffectTarget> for RawTarget {
    fn from(target: EffectTarget) -> Self {
        match target {
            EffectTarget::Trigger => Self::Name("trigger".into()),
            EffectTarget::LayoutKey(layout_key) => Self::LayoutKey { layout_key },
            EffectTarget::Key(key) => Self::Key { key },
        }
    }
}

/// Which effects win on a key, lowest first: a completion flash shows
/// over a running pulse, which shows over a lasting status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EffectLayer {
    Status,
    Activity,
    Completion,
}

/// How a pulse moves between its opacities.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Easing {
    #[default]
    Sine,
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
    #[default]
    Restore,
    Hold {
        ms: u32,
    },
}

/// One effect, as DeckPilot's own definitions write it. Lengths are in key
/// units of a 72 px key, times in milliseconds, opacities in percent,
/// colours `#rrggbb`. The bounds are DeckPilot's (`docs/key-effects.md`);
/// the agent refuses a value outside them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Effect {
    /// A border whose opacity rises and falls continuously.
    Pulse {
        color: String,
        min_opacity: u8,
        max_opacity: u8,
        cycle_ms: u32,
        thickness: u8,
        radius: u8,
        #[serde(default)]
        easing: Easing,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    /// `count` flashes, each `onMs` shown and `offMs` not.
    Flash {
        color: String,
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
        color: String,
        thickness: u8,
        radius: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
    },
}

impl Effect {
    pub fn color(&self) -> &str {
        match self {
            Self::Pulse { color, .. } | Self::Flash { color, .. } | Self::Solid { color, .. } => {
                color
            }
        }
    }

    /// The layer an effect goes on when the request names none: a flash
    /// tells how something ended, the others what is happening.
    pub fn default_layer(&self) -> EffectLayer {
        match self {
            Self::Flash { .. } => EffectLayer::Completion,
            Self::Pulse { .. } | Self::Solid { .. } => EffectLayer::Activity,
        }
    }

    fn validate(&self) -> Result<(), RequestError> {
        if !is_color(self.color()) {
            return Err(RequestError::Invalid("color"));
        }
        let own_end = match self {
            Self::Pulse { timeout_ms, .. } => *timeout_ms,
            Self::Solid { duration_ms, .. } => *duration_ms,
            Self::Flash { .. } => None,
        };
        if own_end.is_some_and(|ms| ms > MAX_PLUGIN_EFFECT_MS) {
            return Err(RequestError::TooLarge("effect duration"));
        }
        Ok(())
    }
}

/// Whether `text` is a colour `#rrggbb`.
pub fn is_color(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text.bytes().skip(1).all(|b| b.is_ascii_hexdigit())
}

/// Whether `text` is an effect instance id, `fx-<n>`.
pub fn is_instance_id(text: &str) -> bool {
    text.len() <= MAX_INSTANCE_ID
        && text
            .strip_prefix("fx-")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The arguments of `keyEffect.set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyEffectSet {
    /// Absent: the key that started the run.
    #[serde(default)]
    pub target: EffectTarget,
    pub effect: Effect,
    /// Absent: [`Effect::default_layer`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<EffectLayer>,
    /// The effect outlives the run that set it, until cleared or this many
    /// milliseconds passed ([`MIN_PERSISTENT_TIMEOUT_MS`] to
    /// [`MAX_PLUGIN_EFFECT_MS`]). Absent: it ends with the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistent_timeout_ms: Option<u32>,
}

impl KeyEffectSet {
    pub fn validate(&self) -> Result<(), RequestError> {
        self.target.validate()?;
        self.effect.validate()?;
        if let Some(ms) = self.persistent_timeout_ms
            && !(MIN_PERSISTENT_TIMEOUT_MS..=MAX_PLUGIN_EFFECT_MS).contains(&ms)
        {
            return Err(RequestError::TooLarge("persistentTimeoutMs"));
        }
        Ok(())
    }
}

/// The `ok` value of `keyEffect.set`. Unknown fields are **ignored** (host
/// to guest only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEffectSetReply {
    /// The effect's id (`fx-<n>`), for `keyEffect.clear`.
    pub instance: String,
}

/// The arguments of `keyEffect.clear`: the plugin's own effects only. With
/// `instance`, that one; with `target`, the plugin's effects of this run
/// on that key; with neither, all of this run's.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyEffectClear {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<EffectTarget>,
}

impl KeyEffectClear {
    pub fn validate(&self) -> Result<(), RequestError> {
        if let Some(target) = &self.target {
            target.validate()?;
        }
        if self
            .instance
            .as_deref()
            .is_some_and(|id| !is_instance_id(id))
        {
            return Err(RequestError::Invalid("instance"));
        }
        Ok(())
    }
}

/// The `ok` value of `keyEffect.clear`. Unknown fields are **ignored**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEffectClearReply {
    /// How many effects stopped.
    pub cleared: u32,
}

/// The stable codes at the start of a refusal's message
/// (`effect-limit: …`), as DeckPilot's own Set Key Effect reports them.
pub mod codes {
    /// A parameter outside its bounds.
    pub const INVALID: &str = "effect-invalid";
    /// Too many effects (on the key, of the plugin, on the device).
    pub const LIMIT: &str = "effect-limit";
    /// Effects set or cleared too often.
    pub const RATE: &str = "effect-rate";
    /// The grant does not reach that key.
    pub const TARGET_NOT_PERMITTED: &str = "effect-target-not-permitted";
    /// The run was not started by a key, and the target needs one.
    pub const NO_TRIGGER_KEY: &str = "no-trigger-key";
    /// The run that set the effects has ended.
    pub const OWNER_ENDED: &str = "effect-owner-ended";
    /// This DeckPilot draws no key effects (no device runtime).
    pub const UNAVAILABLE: &str = "effects-unavailable";

    /// Every code above.
    pub const ALL: &[&str] = &[
        INVALID,
        LIMIT,
        RATE,
        TARGET_NOT_PERMITTED,
        NO_TRIGGER_KEY,
        OWNER_ENDED,
        UNAVAILABLE,
    ];
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::CapabilityRequest;

    fn parse(value: serde_json::Value) -> Result<CapabilityRequest, serde_json::Error> {
        serde_json::from_value(value)
    }

    fn pulse() -> serde_json::Value {
        json!({"type": "pulse", "color": "#facc15", "minOpacity": 18, "maxOpacity": 100,
               "cycleMs": 1400, "thickness": 4, "radius": 8})
    }

    #[test]
    fn targets_read_as_documented() {
        for (value, target) in [
            (json!("trigger"), EffectTarget::Trigger),
            (json!({"layoutKey": 3}), EffectTarget::LayoutKey(3)),
            (
                json!({"key": "dk1:20#A/l/p/key-1"}),
                EffectTarget::Key("dk1:20#A/l/p/key-1".into()),
            ),
        ] {
            let parsed: EffectTarget = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(parsed, target);
            assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        }
        for bad in [json!("layout"), json!({"device": 1}), json!(3)] {
            assert!(serde_json::from_value::<EffectTarget>(bad).is_err());
        }
    }

    #[test]
    fn a_set_names_no_plugin_and_no_pixels() {
        let request = parse(json!({"op": "keyEffect.set", "args": {"effect": pulse()}})).unwrap();
        let CapabilityRequest::KeyEffectSet(set) = &request else {
            panic!("{request:?}");
        };
        assert_eq!(set.target, EffectTarget::Trigger);
        assert_eq!(set.effect.default_layer(), EffectLayer::Activity);
        assert_eq!(request.op(), "keyEffect.set");
        request.validate().unwrap();
        // No plugin id, no image, no device handle: unknown fields.
        for extra in [
            json!({"plugin": "x"}),
            json!({"image": "AAAA"}),
            json!({"device": "20#A"}),
        ] {
            let mut args = json!({"effect": pulse()});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(parse(json!({"op": "keyEffect.set", "args": args})).is_err());
        }
        let mut effect = pulse();
        effect["frames"] = json!([]);
        assert!(parse(json!({"op": "keyEffect.set", "args": {"effect": effect}})).is_err());
    }

    #[test]
    fn sizes_and_shapes_are_bounded() {
        let set = |args: serde_json::Value| {
            parse(json!({"op": "keyEffect.set", "args": args}))
                .unwrap()
                .validate()
        };
        let mut effect = pulse();
        effect["color"] = json!("yellow");
        assert!(set(json!({"effect": effect})).is_err());
        let mut effect = pulse();
        effect["timeoutMs"] = json!(MAX_PLUGIN_EFFECT_MS + 1);
        assert!(set(json!({"effect": effect})).is_err());
        assert!(set(json!({"effect": pulse(), "persistentTimeoutMs": 999})).is_err());
        assert!(
            set(json!({"effect": pulse(), "persistentTimeoutMs": MAX_PLUGIN_EFFECT_MS + 1}))
                .is_err()
        );
        set(json!({"effect": pulse(), "persistentTimeoutMs": 60_000})).unwrap();
        assert!(set(json!({"effect": pulse(), "target": {"layoutKey": 256}})).is_err());
        let long = format!("dk1:{}", "a".repeat(MAX_KEY_ID));
        assert!(set(json!({"effect": pulse(), "target": {"key": long}})).is_err());
        assert!(set(json!({"effect": pulse(), "target": {"key": "20#A/l/p/key-1"}})).is_err());

        let clear = |args: serde_json::Value| {
            parse(json!({"op": "keyEffect.clear", "args": args}))
                .unwrap()
                .validate()
        };
        clear(json!({})).unwrap();
        clear(json!({"instance": "fx-12"})).unwrap();
        assert!(clear(json!({"instance": "12"})).is_err());
        assert!(clear(json!({"instance": "fx-"})).is_err());
        assert!(parse(json!({"op": "keyEffect.clear", "args": {"scope": "all"}})).is_err());
    }

    #[test]
    fn scopes_are_ordered() {
        use KeyEffectsScope::{Devices, Layout, Trigger};
        assert!(Devices.covers(Layout) && Layout.covers(Trigger) && Trigger.covers(Trigger));
        assert!(!Trigger.covers(Layout) && !Layout.covers(Devices));
        assert_eq!(EffectTarget::Trigger.needs(), Trigger);
        assert_eq!(EffectTarget::LayoutKey(1).needs(), Layout);
        assert_eq!(EffectTarget::Key("dk1:x".into()).needs(), Layout);
        assert_eq!(serde_json::to_value(Devices).unwrap(), json!("devices"));
    }
}
