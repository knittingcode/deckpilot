//! Interactive terminal sessions an action starts (`terminal.run`,
//! `docs/terminal.md`).
//!
//! An action asks for a session with [`ExecutionContext::start_terminal`](crate::ExecutionContext::start_terminal),
//! which requires the module's
//! [`Capability::ProcessExecution`](crate::Capability::ProcessExecution)
//! and the engine's [`TerminalLauncher`]. The agent's launcher runs the
//! program in a terminal session it owns, which the configuration app
//! shows; the action does not wait for the program.

use std::path::PathBuf;

/// What a session runs: a program and its arguments, never a command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalRun {
    /// Resolved: an absolute path, or a name on `PATH`.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// An existing absolute folder; the user's home folder when absent.
    pub cwd: Option<PathBuf>,
    /// Shown in the app; the program's name when absent.
    pub title: Option<String>,
}

/// Starts terminal sessions for actions.
pub trait TerminalLauncher: Send + Sync + std::fmt::Debug {
    /// Starts `run`; the session's id, or why it did not start (an error
    /// code from [`codes`] and a message).
    fn start(&self, run: &TerminalRun) -> Result<u64, (&'static str, String)>;
}

/// Stable error codes of starting a session.
pub mod codes {
    /// No launcher: the action does not run in the agent.
    pub const UNAVAILABLE: &str = "terminal-unavailable";
    /// The program, folder or session limit refused the start.
    pub const START_FAILED: &str = "terminal-start-failed";
}
