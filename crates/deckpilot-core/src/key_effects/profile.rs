//! Effect profiles: what a key looks like while something runs and how it
//! ended (`docs/key-effects.md`, "Profiles").
//!
//! A profile names one effect per state: running, succeeded, failed and
//! cancelled. Actions refer to a profile by its id ([`EffectProfileId`]):
//! `terminal.run`'s automatic feedback (`keyFeedback`) and the Set Key
//! Effect action (`key-effects.set`). This version has one built-in
//! profile, [`TERMINAL_STATUS`]; profiles of the user's own (a later
//! version) are found by the same ids through [`resolve`], so nothing that
//! refers to a profile changes when they arrive.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::spec::{
    CANCELLED_GREY, EffectError, EffectSpec, FAILURE_RED, RUNNING_YELLOW, SUCCESS_GREEN,
};
use crate::terminal::TerminalStatus;

/// The built-in profile for a command run in a terminal: a pulsing yellow
/// border while it runs; 5 quick green flashes on success, 5 red on
/// failure, 2 grey when it was stopped.
pub const TERMINAL_STATUS: &str = "builtin:terminal-status";

/// The prefix of a built-in profile's id.
pub const BUILTIN_PREFIX: &str = "builtin:";

/// Longest profile id accepted.
pub const MAX_PROFILE_ID: usize = 64;

/// A profile's id: `builtin:<name>` for one DeckPilot provides, otherwise
/// the id of one the user made. Ids only, never a name or a value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EffectProfileId(String);

impl EffectProfileId {
    /// `text`, trimmed, when it can be a profile id: 1 to
    /// [`MAX_PROFILE_ID`] characters of ASCII letters, digits, `:`, `-`
    /// and `_`.
    pub fn new(text: &str) -> Result<Self, ProfileError> {
        let text = text.trim();
        if text.is_empty()
            || text.len() > MAX_PROFILE_ID
            || !text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
        {
            return Err(ProfileError::InvalidId);
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_builtin(&self) -> bool {
        self.0.starts_with(BUILTIN_PREFIX)
    }
}

impl TryFrom<String> for EffectProfileId {
    type Error = ProfileError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<EffectProfileId> for String {
    fn from(value: EffectProfileId) -> Self {
        value.0
    }
}

impl fmt::Display for EffectProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A state a profile has an effect for.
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

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == text.trim())
    }

    /// What a terminal session's status shows: `started` is running; a
    /// signal, a lost session and a launch failure are failures.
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

    /// The layer its effect is drawn on unless the caller says otherwise:
    /// running is an activity, the others a completion (they end by
    /// themselves and replace the same owner's running effect).
    pub fn layer(self) -> super::EffectLayer {
        match self {
            Self::Running => super::EffectLayer::Activity,
            Self::Succeeded | Self::Failed | Self::Cancelled => super::EffectLayer::Completion,
        }
    }
}

/// One effect per state; a state without one shows nothing (the key's own
/// look).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectProfile {
    pub id: EffectProfileId,
    /// 1 to 60 characters.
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

impl EffectProfile {
    /// The effect of `state`, if the profile has one.
    pub fn effect(&self, state: EffectState) -> Option<&EffectSpec> {
        match state {
            EffectState::Running => self.running.as_ref(),
            EffectState::Succeeded => self.succeeded.as_ref(),
            EffectState::Failed => self.failed.as_ref(),
            EffectState::Cancelled => self.cancelled.as_ref(),
        }
    }

    /// Every effect is within its bounds, and those that show how
    /// something ended end by themselves.
    pub fn validate(&self) -> Result<(), ProfileError> {
        if self.name.trim().is_empty() || self.name.chars().count() > 60 {
            return Err(ProfileError::InvalidName);
        }
        for state in EffectState::ALL {
            if let Some(spec) = self.effect(state) {
                spec.validate()?;
                if state != EffectState::Running && !spec.is_bounded() {
                    return Err(EffectError::CompletionUnbounded.into());
                }
            }
        }
        Ok(())
    }
}

/// Why a profile cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProfileError {
    #[error("a key appearance profile id is 1 to 64 letters, digits, `:`, `-` or `_`")]
    InvalidId,
    #[error("a key appearance profile's name is 1 to 60 characters")]
    InvalidName,
    #[error("there is no key appearance profile “{0}”")]
    Unknown(EffectProfileId),
    #[error("{0}")]
    Invalid(#[from] EffectError),
}

impl ProfileError {
    /// Stable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidId | Self::InvalidName | Self::Invalid(_) => EffectError::CODE,
            Self::Unknown(_) => "effect-profile-unknown",
        }
    }
}

/// The profiles DeckPilot provides.
pub fn builtins() -> Vec<EffectProfile> {
    vec![terminal_status()]
}

/// [`TERMINAL_STATUS`]: running, a yellow pulse (18–100 % over 1.4 s);
/// succeeded, 5 green flashes; failed, 5 red flashes; cancelled, 2 grey
/// flashes (120 ms on, 120 ms off).
pub fn terminal_status() -> EffectProfile {
    EffectProfile {
        id: EffectProfileId(TERMINAL_STATUS.to_owned()),
        name: "Terminal status".to_owned(),
        running: Some(EffectSpec::pulse(RUNNING_YELLOW)),
        succeeded: Some(EffectSpec::flash(SUCCESS_GREEN, 5)),
        failed: Some(EffectSpec::flash(FAILURE_RED, 5)),
        cancelled: Some(EffectSpec::flash(CANCELLED_GREY, 2)),
    }
}

/// The profile `id` names. This version knows the built-in ones only; a
/// later version also finds the user's own here.
pub fn resolve(id: &EffectProfileId) -> Result<EffectProfile, ProfileError> {
    builtins()
        .into_iter()
        .find(|profile| profile.id == *id)
        .ok_or_else(|| ProfileError::Unknown(id.clone()))
}

#[cfg(test)]
mod tests {
    use super::super::timing;
    use super::*;

    #[test]
    fn the_terminal_status_profile_is_as_specified() {
        let profile = resolve(&EffectProfileId::new(TERMINAL_STATUS).unwrap()).unwrap();
        profile.validate().unwrap();
        let EffectSpec::Pulse { color, .. } = profile.running.unwrap() else {
            panic!("running pulses")
        };
        assert_eq!(color, RUNNING_YELLOW);
        for (state, colour, count) in [
            (EffectState::Succeeded, SUCCESS_GREEN, 5),
            (EffectState::Failed, FAILURE_RED, 5),
            (EffectState::Cancelled, CANCELLED_GREY, 2),
        ] {
            let spec = *profile.effect(state).unwrap();
            let EffectSpec::Flash {
                color,
                count: flashes,
                ..
            } = spec
            else {
                panic!("{state:?} flashes")
            };
            assert_eq!((color, flashes), (colour, count), "{state:?}");
            // They end by themselves (quick: 240 ms a flash).
            assert_eq!(
                timing::duration_ms(&spec),
                Some(u64::from(count) * 240),
                "{state:?}"
            );
        }
    }

    #[test]
    fn ids_are_checked_and_unknown_profiles_are_refused() {
        assert!(EffectProfileId::new(" builtin:terminal-status ").is_ok());
        for bad in ["", "a b", "x/y", "{{ shared.x }}", &"a".repeat(65)] {
            assert_eq!(
                EffectProfileId::new(bad),
                Err(ProfileError::InvalidId),
                "{bad}"
            );
        }
        let unknown = EffectProfileId::new("builtin:nope").unwrap();
        let error = resolve(&unknown).unwrap_err();
        assert_eq!(error.code(), "effect-profile-unknown");
        assert!(unknown.is_builtin());
    }

    #[test]
    fn terminal_statuses_map_to_states_and_layers() {
        use super::super::EffectLayer;
        assert_eq!(
            EffectState::of_terminal(TerminalStatus::Started),
            EffectState::Running
        );
        assert_eq!(
            EffectState::of_terminal(TerminalStatus::Succeeded),
            EffectState::Succeeded
        );
        assert_eq!(
            EffectState::of_terminal(TerminalStatus::Cancelled),
            EffectState::Cancelled
        );
        for failed in [
            TerminalStatus::Failed,
            TerminalStatus::Signaled,
            TerminalStatus::LaunchFailed,
            TerminalStatus::Lost,
        ] {
            assert_eq!(EffectState::of_terminal(failed), EffectState::Failed);
        }
        assert_eq!(EffectState::Running.layer(), EffectLayer::Activity);
        assert_eq!(EffectState::Failed.layer(), EffectLayer::Completion);
        assert_eq!(
            EffectState::parse("cancelled"),
            Some(EffectState::Cancelled)
        );
        assert_eq!(EffectState::parse("done"), None);
    }

    #[test]
    fn a_completion_that_never_ends_is_refused() {
        let mut profile = terminal_status();
        profile.succeeded = Some(EffectSpec::pulse(SUCCESS_GREEN));
        assert_eq!(
            profile.validate(),
            Err(EffectError::CompletionUnbounded.into())
        );
    }
}
