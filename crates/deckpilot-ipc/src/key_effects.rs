//! Key effects over IPC (capability `keyEffects`, protocol 28;
//! `docs/key-effects.md`): the user's effect profiles (list, save, delete)
//! and the effects a device's keys show now, for the app's device mirror.
//!
//! - `listEffectProfiles` → [`crate::Response::EffectProfiles`]: the
//!   built-in profiles first, then the user's, each with where it is used.
//! - `saveEffectProfile{profile, expectedRevision}` →
//!   [`crate::Response::EffectProfile`]: creates (no revision) or changes
//!   (the revision it was edited from) a custom profile.
//! - `deleteEffectProfile{id}` → `ok`; refused while something uses it.
//! - `watchKeyEffects{device, layout, page}` →
//!   [`crate::Response::KeyEffects`] with the effects on that page's keys
//!   now; every change follows as [`crate::ServerMessage::KeyEffects`] on
//!   the same connection, until it watches something else or closes.
//!
//! A refusal carries the reason `effectProfile.<code>` (see
//! `deckpilot_storage::key_effect_profiles::EffectProfileError::code`).
//! Nothing here carries a workflow's inputs or outputs: an effect is its
//! spec (colours, timings), its key and ids.
//!
//! The protocol is 28, which the trigger context also introduced: no
//! release shipped 28 before both, so a peer of 27 or older has neither.
//! Such a client never sends these requests (refused locally, and by the
//! agent from such a connection) and never receives the message.

use serde::{Deserialize, Serialize};

use deckpilot_core::key_effects::{EffectLayer, EffectSpec, ScheduledEffect};
use deckpilot_device::ControlId;

/// The protocol of key effects ([`crate::Capability::KeyEffects`]).
pub const KEY_EFFECTS_PROTOCOL: u32 = 28;

/// The prefix of the reasons of refused profile requests.
pub const REASON_PREFIX: &str = "effectProfile.";

/// The layer an effect is drawn on, as the wire names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EffectLayerName {
    Status,
    Activity,
    Completion,
}

impl From<EffectLayer> for EffectLayerName {
    fn from(layer: EffectLayer) -> Self {
        match layer {
            EffectLayer::Status => Self::Status,
            EffectLayer::Activity => Self::Activity,
            EffectLayer::Completion => Self::Completion,
        }
    }
}

/// The effect drawn on one key of the watched page now: the one that wins
/// there (`docs/key-effects.md`, "Who shows what").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyEffectEntry {
    pub control: ControlId,
    /// `fx-<n>`, unique while the agent runs.
    pub instance: String,
    pub layer: EffectLayerName,
    pub spec: EffectSpec,
    /// How long it has run (its timing's clock).
    pub elapsed_ms: u64,
    /// When it ends by itself, from its start, if it does (a persistent
    /// effect's timeout may end it before its spec would).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_ms: Option<u64>,
}

impl KeyEffectEntry {
    /// The entry of `effect`, the winning one on `control`, at `now` on
    /// the agent's animation clock.
    pub fn of(control: ControlId, effect: &ScheduledEffect, now: std::time::Duration) -> Self {
        let millis = |d: std::time::Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        Self {
            control,
            instance: effect.instance.to_string(),
            layer: effect.rank.layer.into(),
            spec: effect.spec,
            elapsed_ms: millis(now.saturating_sub(effect.started)),
            ends_ms: effect
                .ends
                .map(|ends| millis(ends.saturating_sub(effect.started))),
        }
    }
}

/// A `keyEffects` message as a client keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEffectsUpdate {
    pub device: deckpilot_device::DeviceId,
    pub layout: deckpilot_core::LayoutId,
    pub page: deckpilot_core::PageId,
    pub effects: Vec<KeyEffectEntry>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use deckpilot_core::key_effects::{
        EffectInstanceId, EffectProfile, EffectProfileId, RUNNING_YELLOW, Rank,
    };

    use deckpilot_core::{LayoutId, PageId};
    use deckpilot_device::DeviceId;

    use super::*;
    use crate::protocol::{Capability, PROTOCOL_VERSION, Request, Response, ServerMessage};

    struct Watch {
        device: DeviceId,
        layout: LayoutId,
        page: PageId,
    }

    fn watch() -> Watch {
        Watch {
            device: DeviceId {
                model: deckpilot_device::DeviceModelId::new("elgato.stream-deck-mk2"),
                serial: "SIM-01".into(),
            },
            layout: LayoutId::new(),
            page: PageId::new(),
        }
    }

    #[test]
    fn entries_carry_the_spec_and_its_clock_only() {
        let effect = ScheduledEffect {
            instance: EffectInstanceId(7),
            spec: EffectSpec::pulse(RUNNING_YELLOW),
            started: Duration::from_millis(1_000),
            rank: Rank {
                layer: EffectLayer::Activity,
                owner: 3,
                set: 4,
            },
            ends: None,
        };
        let entry = KeyEffectEntry::of(
            ControlId::Key { index: 2 },
            &effect,
            Duration::from_millis(1_250),
        );
        assert_eq!(entry.elapsed_ms, 250);
        assert_eq!(
            serde_json::to_value(&entry).unwrap(),
            serde_json::json!({
                "control": {"kind": "key", "index": 2},
                "instance": "fx-7",
                "layer": "activity",
                "spec": {
                    "type": "pulse", "color": "#facc15", "minOpacity": 18,
                    "maxOpacity": 100, "cycleMs": 1400, "thickness": 4, "radius": 8,
                    "easing": "sine"
                },
                "elapsedMs": 250
            })
        );
    }

    /// Protocol 28 (shared with the trigger context, which no release
    /// shipped before): a client of 27 has no `keyEffects`, never sends the
    /// requests (refused locally by `AgentClient::request`, which compares
    /// `since_protocol`), and decodes every message it can receive as
    /// before; a client of 28 has all of it.
    #[test]
    fn key_effects_need_protocol_28() {
        assert_eq!(PROTOCOL_VERSION, 28);
        assert_eq!(
            Capability::KeyEffects.since_protocol(),
            KEY_EFFECTS_PROTOCOL
        );
        assert!(!Capability::of_protocol(27).contains(&Capability::KeyEffects));
        assert!(Capability::of_protocol(28).contains(&Capability::KeyEffects));
        assert_eq!(
            serde_json::to_value(Capability::KeyEffects).unwrap(),
            "keyEffects"
        );
        let mut profile = EffectProfile::terminal_status();
        profile.id = EffectProfileId::new_custom();
        profile.name = "Build".into();
        let w = watch();
        let requests = [
            Request::ListEffectProfiles,
            Request::SaveEffectProfile {
                profile: Box::new(profile.clone()),
                expected_revision: Some(1),
            },
            Request::DeleteEffectProfile {
                id: profile.id.clone(),
            },
            Request::WatchKeyEffects {
                device: w.device.clone(),
                layout: w.layout,
                page: w.page,
            },
        ];
        for request in &requests {
            assert_eq!(request.since_protocol(), 28, "{}", request.name());
            assert_eq!(request.validate(), Ok(()), "{}", request.name());
            // Round trip on the wire.
            let json = serde_json::to_value(request).unwrap();
            assert_eq!(&serde_json::from_value::<Request>(json).unwrap(), request);
        }
        assert_eq!(
            requests.iter().map(Request::name).collect::<Vec<_>>(),
            [
                "listEffectProfiles",
                "saveEffectProfile",
                "deleteEffectProfile",
                "watchKeyEffects"
            ]
        );
        // An invalid profile is refused before it is sent: the same bounds
        // as the engine.
        let mut bad = profile;
        bad.name = String::new();
        assert!(
            Request::SaveEffectProfile {
                profile: Box::new(bad),
                expected_revision: None
            }
            .validate()
            .is_err()
        );
        // The answers are new; an older client never asks for them, and
        // a downgrade leaves them as they are.
        let answer = Response::KeyEffects {
            effects: Vec::new(),
        };
        assert_eq!(answer.clone().for_protocol(27), answer);
        // A client of 27 decodes the messages it gets as before; the new
        // message is never sent to it (only to a connection that watched).
        let welcome = ServerMessage::Welcome {
            protocol: 27,
            agent_version: "0.21.0".into(),
            capabilities: Capability::of_protocol(27),
        };
        let wire = serde_json::to_string(&welcome).unwrap();
        assert!(!wire.contains("keyEffects"), "{wire}");
        let message = ServerMessage::KeyEffects {
            device: w.device,
            layout: w.layout,
            page: w.page,
            effects: Vec::new(),
        };
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["type"], "keyEffects");
    }
}
