//! The profile an action names by its id: `terminal.run`'s `keyFeedback`
//! and Set Key Effect's `profile`, both stored as plain text profile ids
//! ([`EffectProfileId`]: `builtin:<name>` or a lowercase UUID).
//!
//! The one place actions resolve an id: built-in ids with [`builtin`],
//! the user's own through [`EffectProfiles`], which the agent provides
//! from its store (`SqliteStore::effect_profile`) and the engine hands to
//! actions ([`crate::ExecutionContext::effect_profile`]).

use thiserror::Error;

use super::profile::{EffectProfile, EffectProfileId, builtin};
use super::spec::EffectError;

/// Why a profile id names no profile. [`ProfileLookupError::code`] is
/// stable.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProfileLookupError {
    /// Never says what the text was (it may come from a variable).
    #[error("this is not a key appearance profile id (builtin:<name> or a profile's id)")]
    Invalid,
    #[error("there is no key appearance profile with this id")]
    Unknown(EffectProfileId),
}

impl ProfileLookupError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid => EffectError::CODE,
            Self::Unknown(_) => "effect-profile-unknown",
        }
    }
}

/// The user's own profiles, by id: what the agent stored. Never blocks
/// beyond a short lock; `None` when there is no such profile.
pub trait EffectProfiles: Send + Sync {
    fn profile(&self, id: &EffectProfileId) -> Option<EffectProfile>;
}

/// The profile `text` names: a built-in one, or one of `profiles`.
pub fn find_profile_in(
    profiles: Option<&dyn EffectProfiles>,
    text: &str,
) -> Result<EffectProfile, ProfileLookupError> {
    let text = text.trim();
    let id: EffectProfileId = text.parse().map_err(|_| ProfileLookupError::Invalid)?;
    let found = if id.is_builtin() {
        builtin(&id)
    } else {
        profiles.and_then(|profiles| profiles.profile(&id))
    };
    found.ok_or(ProfileLookupError::Unknown(id))
}

/// The built-in profile `text` names (no user profiles at hand).
pub fn find_profile(text: &str) -> Result<EffectProfile, ProfileLookupError> {
    find_profile_in(None, text)
}

/// What is wrong with `text` as a saved profile id, checked without any
/// storage: not an id, or a built-in id that names none. A user's own
/// profile's id passes (it is looked up when the action runs).
pub fn profile_id_problem(text: &str) -> Option<ProfileLookupError> {
    match find_profile(text) {
        Ok(_) => None,
        Err(ProfileLookupError::Unknown(id)) if !id.is_builtin() => None,
        Err(error) => Some(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_effects::TERMINAL_STATUS;

    #[test]
    fn built_in_ids_resolve_and_others_are_told_apart() {
        assert_eq!(
            find_profile(&format!(" {TERMINAL_STATUS} ")).unwrap(),
            EffectProfile::terminal_status()
        );
        for bad in ["", "x y", "Builtin:Terminal", "{{ shared.x }}"] {
            assert_eq!(
                find_profile(bad).unwrap_err().code(),
                "effect-invalid",
                "{bad}"
            );
            assert!(profile_id_problem(bad).is_some(), "{bad}");
        }
        let unknown = find_profile("builtin:rainbow").unwrap_err();
        assert_eq!(unknown.code(), "effect-profile-unknown");
        // Errors never repeat the text.
        for text in ["builtin:rainbow", "s3cr3t value"] {
            assert!(!find_profile(text).unwrap_err().to_string().contains(text));
        }
        assert!(profile_id_problem("builtin:rainbow").is_some());
        // A profile of the user's own: not here yet, but a valid saved id.
        let custom = "0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a";
        assert_eq!(
            find_profile(custom).unwrap_err().code(),
            "effect-profile-unknown"
        );
        assert_eq!(profile_id_problem(custom), None);
    }
}
