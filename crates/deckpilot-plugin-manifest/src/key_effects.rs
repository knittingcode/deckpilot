//! Plugin API 1.15's `keyEffects` permission (`docs/key-effects.md`,
//! "Plugins"): temporary effects DeckPilot draws on keys (a pulsing,
//! flashing or steady border), described by the plugin, never drawn by it.
//!
//! Every publisher may declare it, with a manifest of `^1.15`
//! ([`KEY_EFFECTS_API`]). The scope says which keys the effects may reach
//! and sets the consent tier: `trigger` (low), `layout` (medium),
//! `devices` (high).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::compat::ApiLevel;

/// The plugin API level that introduced the `keyEffects` permission and
/// the operations `keyEffect.set` and `keyEffect.clear`. The single place
/// the level is written on the host side: the validator, the store and the
/// agent read it from here.
pub const KEY_EFFECTS_API: ApiLevel = ApiLevel::new(1, 15);

/// Which keys a `keyEffects` permission reaches; each includes the ones
/// before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyEffectsScope {
    /// The key that started the run.
    Trigger,
    /// Every key of that device and layout.
    Layout,
    /// Any key of any device, by a key id a workflow hands the plugin.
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
}

impl fmt::Display for KeyEffectsScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
