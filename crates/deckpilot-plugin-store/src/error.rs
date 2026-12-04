//! Errors of the plugin store and its lifecycle operations.

use std::path::Path;

use deckpilot_plugin_manifest::PluginId;
use deckpilot_plugin_package::PackageError;

use crate::failpoint::{Failpoint, Operation};
use crate::grants::GrantKey;
use crate::state::{PluginState, TombstoneDecision};

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The key does not open the file (or the file is not a database).
    #[error("the plugin database key is wrong, or the file is not a plugin database")]
    InvalidKey,
    /// This build links plain SQLite; nothing may be stored unencrypted.
    #[error("this build has no SQLCipher, so the plugin database cannot be opened")]
    EncryptionUnavailable,
    /// SQLCipher is linked but did not initialize on the connection.
    #[error("SQLCipher is incomplete on the plugin database connection: {0}")]
    SqlCipherIncomplete(String),
    #[error("the plugin database is damaged: {0}")]
    Corrupt(String),
    #[error("the plugin database has schema {found}; this build supports up to {supported}")]
    UnsupportedSchema { found: u32, supported: u32 },
    /// The path names the configuration database, which this crate never
    /// opens.
    #[error("{0} is the configuration database, not the plugin database")]
    ConfigDatabase(String),
    /// Another manager holds the plugin directory.
    #[error("the plugin directory {0} is in use by another process")]
    Locked(String),
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("{path}: {message}")]
    Io { path: String, message: String },
    #[error(transparent)]
    Package(#[from] PackageError),
    #[error("a stored record is invalid: {0}")]
    InvalidRecord(String),

    #[error("plugin {0} is not installed")]
    NotInstalled(PluginId),
    /// A first-party (`deckpilot.*`) id from a source other than the
    /// application bundle or a registry, or a bundled plugin that is not
    /// first-party.
    #[error("plugin {id} cannot be installed from source {origin}")]
    SourceNotAllowed { id: PluginId, origin: &'static str },
    /// The user uninstalled or disabled this first-party plugin; only the
    /// user can undo that (`PluginManager::clear_tombstone`).
    #[error("plugin {id} was {decision} by the user and stays so until the user changes it")]
    Tombstoned {
        id: PluginId,
        decision: TombstoneDecision,
    },
    #[error("plugin {id} is already installed (version {version})")]
    AlreadyInstalled { id: PluginId, version: String },
    #[error("plugin {id} cannot go from {from} to {to}")]
    IllegalTransition {
        id: PluginId,
        from: PluginState,
        to: PluginState,
    },
    #[error("plugin {id} has an unfinished {op} operation; run recovery first")]
    OperationInProgress { id: PluginId, op: Operation },
    #[error("plugin {id} needs consent for: {}", list(missing))]
    ConsentRequired {
        id: PluginId,
        missing: Vec<GrantKey>,
    },
    #[error("plugin {id} does not declare the permission {key}")]
    UnknownGrant { id: PluginId, key: GrantKey },
    /// A bundled plugin is seeded with low-tier grants only
    /// (`docs/marketplace/module-migration.md` §4.2); anything else needs
    /// the user's consent in the normal dialog.
    #[error("plugin {id} is bundled: {key} ({tier:?} tier) needs the user's consent")]
    BundledGrant {
        id: PluginId,
        key: GrantKey,
        tier: crate::grants::Tier,
    },
    #[error("plugin {0} has no previous version to roll back to")]
    NoPreviousVersion(PluginId),
    #[error("plugin {0} has no update waiting for approval")]
    NoStagedUpdate(PluginId),
    #[error("plugin {id} already has version {version} waiting for approval")]
    UpdatePending { id: PluginId, version: String },
    #[error("plugin {id} version {version} is already installed")]
    VersionInstalled { id: PluginId, version: String },
    #[error("plugin {id} version {version} is not newer than the active version {active}")]
    NotNewer {
        id: PluginId,
        version: String,
        active: String,
    },
    #[error("plugin {id} version {version} is revoked: {reason}")]
    Revoked {
        id: PluginId,
        version: String,
        reason: String,
    },
    #[error("plugin {id} version {version} failed its integrity check: {problem}")]
    Integrity {
        id: PluginId,
        version: String,
        problem: String,
    },
    /// Plugin data (a credential, settings) the plugin does not declare,
    /// or out of bounds. Never contains a secret.
    #[error("{0}")]
    InvalidData(String),
    /// Enabled plugins require this one (`deps.rs`): disabling or
    /// uninstalling it is refused unless they are disabled with it.
    #[error("{id} is required by {}; disable {} first", .dependents.join(", "), if .dependents.len() == 1 { "it" } else { "them" })]
    RequiredBy {
        id: PluginId,
        dependents: Vec<String>,
    },
    /// A dependency plan failed at `step`; what it had done is undone
    /// (`undo_failed` lists what could not be, left in a state recovery
    /// and the user can resolve).
    #[error("{step} failed: {source}{}", if .undo_failed.is_empty() { String::new() } else { format!(" (could not undo: {})", .undo_failed.join("; ")) })]
    PlanFailed {
        step: String,
        #[source]
        source: Box<StoreError>,
        undo_failed: Vec<String>,
    },
    #[error("the secret cleanup of plugin {id} failed: {message}")]
    Hook { id: PluginId, message: String },
    /// An injected crash (tests): the operation stopped exactly here, with
    /// no clean-up, as if the process had died.
    #[error("simulated crash during {op} at {point:?}")]
    Crashed { op: Operation, point: Failpoint },
}

impl StoreError {
    pub(crate) fn io(path: &Path, error: &std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        }
    }

    pub(crate) fn record(message: impl std::fmt::Display) -> Self {
        Self::InvalidRecord(message.to_string())
    }

    /// A stored record that does not parse: the kind of problem and where,
    /// never the record itself (serde's own message repeats the values it
    /// refuses, and a record may hold plugin data or credentials).
    ///
    /// Its own words, close to `deckpilot_core::JsonProblem`'s: this crate
    /// stays off the app's core crates.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "for `map_err(StoreError::json)`"
    )]
    pub(crate) fn json(error: serde_json::Error) -> Self {
        use serde_json::error::Category;
        let kind = match error.classify() {
            Category::Syntax => "it is not valid JSON",
            Category::Data => "a field is missing or not allowed, or a value has the wrong type",
            Category::Eof => "it ends too early",
            Category::Io => "it could not be read",
        };
        Self::InvalidRecord(if error.line() > 0 {
            format!("{kind} (line {}, column {})", error.line(), error.column())
        } else {
            kind.to_owned()
        })
    }

    /// Whether this is an injected crash (nothing may clean up after it).
    pub fn is_crash(&self) -> bool {
        matches!(self, Self::Crashed { .. })
    }
}

fn list(keys: &[GrantKey]) -> String {
    keys.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stored record that does not parse is refused without its content.
    #[test]
    fn an_invalid_record_is_reported_without_its_content() {
        for text in [
            r#"{"token": "hunter2"}"#,
            r#""hunter2""#,
            r#"{"token": hunter2}"#,
            r#"["hunter2""#,
        ] {
            let error = serde_json::from_str::<Vec<u32>>(text).unwrap_err();
            let error = StoreError::json(error);
            for shown in [error.to_string(), format!("{error:?}")] {
                assert!(!shown.contains("hunter2"), "{shown}");
                assert!(
                    shown.contains("a stored record is invalid") || shown.contains("InvalidRecord")
                );
            }
        }
    }
}
