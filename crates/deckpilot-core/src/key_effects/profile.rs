//! Effect profiles: a named set of effects for the states of something
//! that runs (`docs/key-effects.md`, "Effect profiles"). The built-in
//! `builtin:terminal-status` is the look of *Run in terminal*'s automatic
//! feedback; users add their own (stored by `deckpilot-storage`).
//!
//! A profile is referenced by its id ([`EffectProfileId`]), e.g. from the
//! `keyFeedback` parameter of `terminal.run`. Resolving an id:
//!
//! - [`builtin`] answers built-in ids without any storage;
//! - `SqliteStore::effect_profile` (`deckpilot-storage`) answers both
//!   built-in and custom ids, and is what the agent uses at run time.
//!
//! A reference to a profile that no longer exists resolves to nothing: the
//! caller shows no effect, it never invents one.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use super::registry::EffectLayer;
use super::spec::{
    CANCELLED_GREY, EffectError, EffectSpec, FAILURE_RED, RUNNING_YELLOW, SUCCESS_GREEN,
};
use crate::terminal::TerminalStatus;

/// Longest profile id (the `keyFeedback` parameter's bound).
pub const MAX_PROFILE_ID: usize = 64;
/// Longest profile name, in characters.
pub const MAX_PROFILE_NAME: usize = 60;
/// Most custom profiles a database keeps.
pub const MAX_CUSTOM_PROFILES: usize = 100;
/// The prefix of built-in profile ids.
pub const BUILTIN_PREFIX: &str = "builtin:";
/// The built-in profile of *Run in terminal*'s automatic feedback.
pub const TERMINAL_STATUS: &str = "builtin:terminal-status";

/// The id of an effect profile: `builtin:<name>` (lowercase letters,
/// digits and `-`) for a built-in one, a lowercase UUID for a custom one.
/// Written as that text wherever it is referenced.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EffectProfileId(String);

impl EffectProfileId {
    /// A new id for a custom profile.
    pub fn new_custom() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// The id of the built-in terminal status profile.
    pub fn terminal_status() -> Self {
        Self(TERMINAL_STATUS.to_owned())
    }

    pub fn is_builtin(&self) -> bool {
        self.0.starts_with(BUILTIN_PREFIX)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for EffectProfileId {
    type Err = ProfileError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() > MAX_PROFILE_ID {
            return Err(ProfileError::InvalidId);
        }
        if let Some(name) = text.strip_prefix(BUILTIN_PREFIX) {
            let valid = !name.is_empty()
                && !name.starts_with('-')
                && !name.ends_with('-')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            return if valid {
                Ok(Self(text.to_owned()))
            } else {
                Err(ProfileError::InvalidId)
            };
        }
        // Custom: exactly the hyphenated lowercase form, so one profile
        // has one spelling (references are compared as text).
        match uuid::Uuid::parse_str(text) {
            Ok(id) if id.hyphenated().to_string() == text => Ok(Self(text.to_owned())),
            _ => Err(ProfileError::InvalidId),
        }
    }
}

impl fmt::Display for EffectProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for EffectProfileId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for EffectProfileId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The states a profile has an effect for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EffectState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl EffectState {
    pub const ALL: [Self; 4] = [
        Self::Running,
        Self::Succeeded,
        Self::Failed,
        Self::Cancelled,
    ];

    /// The layer its effect is set on: what is happening now (Activity)
    /// or how it ended (Completion, which must end by itself).
    pub fn layer(self) -> EffectLayer {
        match self {
            Self::Running => EffectLayer::Activity,
            Self::Succeeded | Self::Failed | Self::Cancelled => EffectLayer::Completion,
        }
    }

    /// The state a terminal session's status shows: a session that ended
    /// by a signal DeckPilot did not send, never started, or ended unseen
    /// shows as failed.
    pub fn of_terminal(status: TerminalStatus) -> Self {
        match status {
            TerminalStatus::Started => Self::Running,
            TerminalStatus::Succeeded => Self::Succeeded,
            TerminalStatus::Cancelled => Self::Cancelled,
            TerminalStatus::Failed
            | TerminalStatus::Signaled
            | TerminalStatus::LaunchFailed
            | TerminalStatus::Lost => Self::Failed,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A named set of effects, one per state; a state without one shows
/// nothing (the key's own look).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectProfile {
    pub id: EffectProfileId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<EffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub succeeded: Option<EffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<EffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<EffectSpec>,
}

/// Why a profile is refused: never with a parameter's value or the name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProfileError {
    #[error("the effect profile id is not valid")]
    InvalidId,
    #[error("the name is empty")]
    NameEmpty,
    #[error("the name is longer than {MAX_PROFILE_NAME} characters")]
    NameTooLong,
    #[error("the name contains control characters")]
    NameInvalid,
    #[error("the profile has no effect for any state")]
    NoEffects,
    #[error("the {} effect: {error}", .state.as_str())]
    Effect {
        state: EffectState,
        error: EffectError,
    },
}

impl ProfileError {
    /// The stable code (`effectProfile.<code>`).
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidId => "invalidId",
            Self::NameEmpty => "nameEmpty",
            Self::NameTooLong => "nameTooLong",
            Self::NameInvalid => "nameInvalid",
            Self::NoEffects => "noEffects",
            Self::Effect { .. } => "invalidEffect",
        }
    }
}

/// Checks a profile name: 1–60 characters once trimmed, no control
/// characters.
pub fn validate_name(name: &str) -> Result<(), ProfileError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ProfileError::NameEmpty);
    }
    if trimmed.chars().count() > MAX_PROFILE_NAME {
        return Err(ProfileError::NameTooLong);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ProfileError::NameInvalid);
    }
    Ok(())
}

impl EffectProfile {
    /// The effect of `state`, if any.
    pub fn spec(&self, state: EffectState) -> Option<&EffectSpec> {
        match state {
            EffectState::Running => self.running.as_ref(),
            EffectState::Succeeded => self.succeeded.as_ref(),
            EffectState::Failed => self.failed.as_ref(),
            EffectState::Cancelled => self.cancelled.as_ref(),
        }
    }

    pub fn spec_mut(&mut self, state: EffectState) -> &mut Option<EffectSpec> {
        match state {
            EffectState::Running => &mut self.running,
            EffectState::Succeeded => &mut self.succeeded,
            EffectState::Failed => &mut self.failed,
            EffectState::Cancelled => &mut self.cancelled,
        }
    }

    /// Checks the name and every effect with the engine's own bounds
    /// ([`EffectSpec::validate`]); the effects of the completion states
    /// must end by themselves, as on the Completion layer.
    pub fn validate(&self) -> Result<(), ProfileError> {
        validate_name(&self.name)?;
        let mut any = false;
        for state in EffectState::ALL {
            let Some(spec) = self.spec(state) else {
                continue;
            };
            any = true;
            spec.validate()
                .map_err(|error| ProfileError::Effect { state, error })?;
            if state.layer() == EffectLayer::Completion && !spec.is_bounded() {
                return Err(ProfileError::Effect {
                    state,
                    error: EffectError::CompletionUnbounded,
                });
            }
        }
        if any {
            Ok(())
        } else {
            Err(ProfileError::NoEffects)
        }
    }

    /// The built-in terminal status: a yellow pulse while running, five
    /// green flashes on success, five red ones on failure, two grey ones
    /// when cancelled (`docs/key-effects.md`).
    pub fn terminal_status() -> Self {
        Self {
            id: EffectProfileId::terminal_status(),
            name: "Terminal status".to_owned(),
            running: Some(EffectSpec::pulse(RUNNING_YELLOW)),
            succeeded: Some(EffectSpec::flash(SUCCESS_GREEN, 5)),
            failed: Some(EffectSpec::flash(FAILURE_RED, 5)),
            cancelled: Some(EffectSpec::flash(CANCELLED_GREY, 2)),
        }
    }
}

/// Most uses listed with a profile (the count is exact).
pub const MAX_LISTED_USES: usize = 20;

/// Where a profile is used, by name (never a parameter's value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectProfileUse {
    pub kind: UseKind,
    /// The action's, layout's or workflow's name.
    pub name: String,
    /// The DeckPilot profile of a workflow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UseKind {
    /// A saved action (e.g. *Run in terminal* with key feedback).
    Action,
    /// A key of a layout with an action of its own.
    Layout,
    /// A step or node of a workflow.
    Workflow,
}

/// A profile as listed (storage, IPC): built-in or the user's, with where
/// it is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectProfileEntry {
    pub profile: EffectProfile,
    pub builtin: bool,
    /// 0 for a built-in profile; from 1, raised by every save.
    pub revision: u32,
    /// Seconds since the Unix epoch; absent for a built-in profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    /// How many places use it.
    pub use_count: u32,
    /// The first [`MAX_LISTED_USES`] of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<EffectProfileUse>,
}

/// Every built-in profile, in display order.
pub fn builtin_profiles() -> Vec<EffectProfile> {
    vec![EffectProfile::terminal_status()]
}

/// The built-in profile `id`, if it is one.
pub fn builtin(id: &EffectProfileId) -> Option<EffectProfile> {
    builtin_profiles()
        .into_iter()
        .find(|profile| profile.id == *id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_effects::spec::FlashRestore;

    #[test]
    fn ids_are_builtin_names_or_lowercase_uuids() {
        let builtin: EffectProfileId = TERMINAL_STATUS.parse().unwrap();
        assert!(builtin.is_builtin());
        assert_eq!(builtin, EffectProfileId::terminal_status());
        let custom = EffectProfileId::new_custom();
        assert!(!custom.is_builtin());
        assert_eq!(custom.as_str().parse::<EffectProfileId>().unwrap(), custom);
        for bad in [
            "",
            "builtin:",
            "builtin:Terminal",
            "builtin:-x",
            "builtin:x-",
            "builtin:a b",
            "terminal-status",
            "6F9619FF-8B86-D011-B42D-00CF4FC964FF",
            "6f9619ff8b86d011b42d00cf4fc964ff",
            "{6f9619ff-8b86-d011-b42d-00cf4fc964ff}",
        ] {
            assert!(bad.parse::<EffectProfileId>().is_err(), "{bad}");
        }
        assert!(
            format!("builtin:{}", "a".repeat(MAX_PROFILE_ID))
                .parse::<EffectProfileId>()
                .is_err()
        );
        // JSON is the text, and an invalid one does not decode.
        assert_eq!(
            serde_json::to_value(&builtin).unwrap(),
            serde_json::json!(TERMINAL_STATUS)
        );
        assert!(serde_json::from_value::<EffectProfileId>(serde_json::json!("x")).is_err());
    }

    #[test]
    fn the_terminal_status_is_the_design_s() {
        let profile = builtin(&EffectProfileId::terminal_status()).unwrap();
        assert_eq!(profile.validate(), Ok(()));
        assert_eq!(profile.running, Some(EffectSpec::pulse(RUNNING_YELLOW)));
        assert!(matches!(
            profile.succeeded,
            Some(EffectSpec::Flash {
                count: 5,
                on_ms: 120,
                off_ms: 120,
                thickness: 6,
                ..
            })
        ));
        assert_eq!(profile.failed.unwrap().color(), FAILURE_RED);
        assert!(matches!(
            profile.cancelled,
            Some(EffectSpec::Flash { count: 2, .. })
        ));
        assert!(builtin(&EffectProfileId::new_custom()).is_none());
    }

    #[test]
    fn states_map_to_layers_and_terminal_statuses() {
        assert_eq!(EffectState::Running.layer(), EffectLayer::Activity);
        for state in [
            EffectState::Succeeded,
            EffectState::Failed,
            EffectState::Cancelled,
        ] {
            assert_eq!(state.layer(), EffectLayer::Completion);
        }
        use TerminalStatus as T;
        assert_eq!(EffectState::of_terminal(T::Started), EffectState::Running);
        assert_eq!(
            EffectState::of_terminal(T::Succeeded),
            EffectState::Succeeded
        );
        assert_eq!(
            EffectState::of_terminal(T::Cancelled),
            EffectState::Cancelled
        );
        for failed in [T::Failed, T::Signaled, T::LaunchFailed, T::Lost] {
            assert_eq!(EffectState::of_terminal(failed), EffectState::Failed);
        }
    }

    #[test]
    fn profiles_are_validated_with_the_engine_s_bounds() {
        let mut profile = EffectProfile::terminal_status();
        profile.id = EffectProfileId::new_custom();
        profile.name = "  Build  ".into();
        assert_eq!(profile.validate(), Ok(()));

        let named = |name: &str| EffectProfile {
            name: name.into(),
            ..profile.clone()
        };
        assert_eq!(named("   ").validate(), Err(ProfileError::NameEmpty));
        assert_eq!(
            named(&"ż".repeat(MAX_PROFILE_NAME)).validate(),
            Ok(()),
            "characters, not bytes"
        );
        assert_eq!(
            named(&"x".repeat(MAX_PROFILE_NAME + 1)).validate(),
            Err(ProfileError::NameTooLong)
        );
        assert_eq!(named("a\u{7}b").validate(), Err(ProfileError::NameInvalid));

        let empty = EffectProfile {
            running: None,
            succeeded: None,
            failed: None,
            cancelled: None,
            ..profile.clone()
        };
        assert_eq!(empty.validate(), Err(ProfileError::NoEffects));

        // Out of the engine's bounds: refused with the state, never clamped.
        let mut bad = profile.clone();
        bad.succeeded = Some(EffectSpec::flash(SUCCESS_GREEN, 11));
        let error = bad.validate().unwrap_err();
        assert!(matches!(
            error,
            ProfileError::Effect {
                state: EffectState::Succeeded,
                error: EffectError::OutOfRange {
                    parameter: "count",
                    ..
                }
            }
        ));
        assert_eq!(error.code(), "invalidEffect");
        assert_eq!(
            error.to_string(),
            "the succeeded effect: count is out of range (1–10)"
        );

        // A completion effect must end by itself; a running one need not.
        let mut endless = profile.clone();
        endless.failed = Some(EffectSpec::pulse(FAILURE_RED));
        assert_eq!(
            endless.validate(),
            Err(ProfileError::Effect {
                state: EffectState::Failed,
                error: EffectError::CompletionUnbounded
            })
        );
        let mut held = profile.clone();
        held.cancelled = Some(EffectSpec::Flash {
            color: CANCELLED_GREY,
            count: 1,
            on_ms: 200,
            off_ms: 200,
            thickness: 36,
            radius: 0,
            restore: FlashRestore::Hold { ms: 1_000 },
        });
        assert_eq!(held.validate(), Ok(()));
        let running_only = EffectProfile {
            running: Some(EffectSpec::solid(RUNNING_YELLOW)),
            succeeded: None,
            failed: None,
            cancelled: None,
            ..profile
        };
        assert_eq!(running_only.validate(), Ok(()));
    }

    #[test]
    fn profiles_have_a_stable_json_form() {
        let profile = EffectProfile {
            id: EffectProfileId::terminal_status(),
            name: "Terminal status".into(),
            running: Some(EffectSpec::pulse(RUNNING_YELLOW)),
            succeeded: None,
            failed: None,
            cancelled: None,
        };
        let json = serde_json::to_value(&profile).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": "builtin:terminal-status", "name": "Terminal status",
                "running": {
                    "type": "pulse", "color": "#facc15", "minOpacity": 18,
                    "maxOpacity": 100, "cycleMs": 1400, "thickness": 4, "radius": 8,
                    "easing": "sine"
                }
            })
        );
        assert_eq!(
            serde_json::from_value::<EffectProfile>(json).unwrap(),
            profile
        );
        // Unknown states are refused, not dropped.
        assert!(
            serde_json::from_value::<EffectProfile>(serde_json::json!({
                "id": "builtin:x", "name": "X", "paused": null
            }))
            .is_err()
        );
    }
}
