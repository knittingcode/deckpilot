//! Encrypted configuration export and import.
//!
//! An export contains the portable configuration: profiles (with their
//! projects, actions, workflows and layouts), the portable settings of
//! feature modules as declared by each module's [`Portability`] contract, and
//! the logical resource keys the profiles use, with their kinds. It never
//! contains machine-specific values (paths, application locations), the
//! database key, IPC tokens, passwords or runtime state.
//!
//! Imports are untrusted: the archive is size-limited, authenticated and
//! validated (structure, identifiers, references, limits) before anything is
//! written, and everything is written in one transaction.
//!
//! [`Portability`]: deckpilot_core::Portability

pub mod archive;
pub mod import;
pub mod payload;
pub mod workflow_file;

use thiserror::Error;

pub use import::{
    ConflictResolution, ImportMode, ImportOptions, ImportPreview, ImportSummary, plan, preview,
};
pub use payload::{
    AppSettings, ExportOptions, ExportedScript, ExportedValue, LibraryExport, ModuleExport,
    PAYLOAD_VERSION, PAYLOAD_VERSION_WITH_DECISION_WORKFLOWS, PAYLOAD_VERSION_WITH_LABELS,
    PAYLOAD_VERSION_WITH_LIBRARY, PAYLOAD_VERSION_WITH_PROJECT_VARIABLES,
    PAYLOAD_VERSION_WITH_REPOSITORIES, PAYLOAD_VERSION_WITH_SCRIPTS,
    PAYLOAD_VERSION_WITH_WORKDAY_RULES, PAYLOAD_VERSION_WITHOUT_LIBRARY, Payload, UpdateSettings,
    VariablesExport, export, referenced_effect_profiles,
};

#[derive(Debug, Error)]
pub enum PortabilityError {
    #[error("the file is not a DeckPilot configuration export")]
    NotAnArchive,
    #[error("the export uses format version {0}, which this DeckPilot cannot read")]
    UnsupportedVersion(u32),
    #[error("the password is wrong or the file was modified")]
    WrongPasswordOrDamaged,
    #[error("the file is too large")]
    TooLarge,
    #[error("encryption failed")]
    Crypto,
    #[error(transparent)]
    Kdf(#[from] deckpilot_storage::crypto::CryptoError),
    #[error("the export is invalid: {0}")]
    Invalid(String),
    #[error(transparent)]
    Storage(#[from] deckpilot_storage::StorageError),
    #[error("the export is malformed: {0}")]
    Json(JsonProblem),
}

impl From<serde_json::Error> for PortabilityError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(JsonProblem::from(&error))
    }
}

/// Where a file could not be parsed and what kind of problem it is, never
/// what the file says there: serde's own messages repeat the values they
/// refuse (`invalid type: string "…"`), and a file may hold secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonProblem {
    pub kind: JsonProblemKind,
    /// 1-based; 0 when the position is not known (a value that was parsed
    /// already, then refused for its shape).
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonProblemKind {
    /// Not valid JSON.
    Syntax,
    /// Valid JSON, but a field is missing or unknown, or a value has the
    /// wrong type or is not one of the allowed values.
    Shape,
    /// The text ends before the JSON does.
    Truncated,
    /// The text could not be read.
    Io,
}

impl From<&serde_json::Error> for JsonProblem {
    fn from(error: &serde_json::Error) -> Self {
        use serde_json::error::Category;
        let kind = match error.classify() {
            Category::Syntax => JsonProblemKind::Syntax,
            Category::Data => JsonProblemKind::Shape,
            Category::Eof => JsonProblemKind::Truncated,
            Category::Io => JsonProblemKind::Io,
        };
        Self {
            kind,
            line: error.line(),
            column: error.column(),
        }
    }
}

impl std::fmt::Display for JsonProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.kind {
            JsonProblemKind::Syntax => "it is not valid JSON",
            JsonProblemKind::Shape => {
                "a field is missing or not allowed, or a value has the wrong type"
            }
            JsonProblemKind::Truncated => "it ends too early (it may be incomplete)",
            JsonProblemKind::Io => "it could not be read",
        })?;
        if self.line > 0 {
            write!(f, " (line {}, column {})", self.line, self.column)?;
        }
        Ok(())
    }
}
