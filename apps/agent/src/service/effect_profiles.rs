//! Key effect profiles over IPC (`listEffectProfiles`, `saveEffectProfile`,
//! `deleteEffectProfile`; protocol 28, `docs/key-effects.md`). The store
//! keeps them (`deckpilot_storage::key_effect_profiles`) and checks every
//! save; this answers, and refreshes the copy actions resolve profile ids
//! from (`StoredProfiles`) after every change, so an edit applies to the
//! next run.
//!
//! A refusal has the reason `effectProfile.<code>` and a message without
//! any parameter's value. Logs name the operation and the code only.

use deckpilot_ipc::key_effects::REASON_PREFIX;
use deckpilot_ipc::{ErrorCode, IpcError, Request, Response};
use deckpilot_storage::StorageError;
use tracing::info;

use super::{Agent, storage_error};

/// `error` as the client gets it: a refusal with its stable reason, or a
/// storage failure.
fn refusal(error: &StorageError) -> IpcError {
    match error {
        StorageError::EffectProfile(refused) => {
            let code = if matches!(
                **refused,
                deckpilot_storage::key_effect_profiles::EffectProfileError::Unknown
            ) {
                ErrorCode::NotFound
            } else {
                ErrorCode::InvalidRequest
            };
            IpcError::new(code, refused.to_string())
                .with_reason(&format!("{REASON_PREFIX}{}", refused.code()))
        }
        other => storage_error(other),
    }
}

impl Agent {
    pub(super) fn effect_profile_request(
        &mut self,
        request: Request,
    ) -> Result<Response, IpcError> {
        let store = self.store()?;
        match request {
            Request::ListEffectProfiles => Ok(Response::EffectProfiles {
                profiles: store.effect_profiles().map_err(|e| refusal(&e))?,
            }),
            Request::SaveEffectProfile {
                profile,
                expected_revision,
            } => {
                let saved = store
                    .save_effect_profile(&profile, expected_revision)
                    .map_err(|e| {
                        let error = refusal(&e);
                        info!(reason = ?error.reason, "effect profile not saved");
                        error
                    })?;
                info!(revision = saved.revision, "effect profile saved");
                self.handle.stored_profiles.load(store);
                Ok(Response::EffectProfile {
                    profile: Box::new(saved),
                })
            }
            Request::DeleteEffectProfile { id } => {
                store.delete_effect_profile(&id).map_err(|e| {
                    let error = refusal(&e);
                    info!(reason = ?error.reason, "effect profile not deleted");
                    error
                })?;
                info!("effect profile deleted");
                self.handle.stored_profiles.load(store);
                Ok(Response::Ok)
            }
            other => Err(IpcError::new(
                ErrorCode::InvalidRequest,
                format!("`{}` is not an effect profile request", other.name()),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_core::key_effects::{EffectProfile, EffectProfileId};
    use deckpilot_storage::key_effect_profiles::EffectProfileError;

    use super::*;

    #[test]
    fn refusals_carry_a_stable_reason_and_no_values() {
        let error = refusal(&StorageError::from(EffectProfileError::NameTaken));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.reason.as_deref(), Some("effectProfile.nameTaken"));
        let error = refusal(&StorageError::from(EffectProfileError::Unknown));
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.reason.as_deref(), Some("effectProfile.unknown"));
        let mut profile = EffectProfile::terminal_status();
        profile.id = EffectProfileId::new_custom();
        profile.succeeded = Some(deckpilot_core::key_effects::EffectSpec::flash(
            deckpilot_core::key_effects::SUCCESS_GREEN,
            11,
        ));
        let invalid = profile.validate().unwrap_err();
        let error = refusal(&StorageError::from(EffectProfileError::from(invalid)));
        assert_eq!(error.reason.as_deref(), Some("effectProfile.invalidEffect"));
        assert_eq!(
            error.message,
            "the succeeded effect: count is out of range (1–10)"
        );
    }
}
