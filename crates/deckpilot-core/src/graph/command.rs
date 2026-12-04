//! Run Command: a node that runs a program with its arguments and gives its
//! exit code and output to the nodes after it (decision 3, design D7).
//!
//! The command is a list — item 0 the program, the rest its arguments,
//! one per line of the `command` mapping — and is never a shell string:
//! nothing splits, quotes or interprets it. The engine checks what it can
//! from the graph alone before anything runs ([`CommandRequest`] says
//! which items came from a reference): a node output with a line break
//! never becomes extra arguments (the M1 rule), a shell or a program that
//! runs whatever it is given never takes an interpolated argument, and a
//! secret never becomes text. Everything that needs this computer — the
//! machine-local switch *Allow running commands*, the executable
//! allow-list, the classes that never run, the user's consent, the audit
//! log — is the [`CommandRunner`]'s, which the agent implements with the
//! same policy as terminal sessions; the core never starts a process
//! itself.
//!
//! When the program is not on the allow-list yet, the runner answers
//! [`CommandOutcome::NeedsConsent`]; the run pauses with a consent
//! interaction and, if the user allows it, runs the command with
//! [`CommandRequest::consented`] set. A denied class never asks.

use serde::{Deserialize, Serialize};

use super::{ConfirmSpec, ErrorPolicy, Mapping, NodeId, OutputSpec, ValueKind};
use crate::{ExecutionId, WorkflowId};

/// The failure of a node that acts whose progress could not be stored
/// before it started ([`EffectJournal`]): it did not run.
pub const CHECKPOINT_FAILED: &str = "checkpoint-failed";

/// Longest command timeout, in seconds (the node bound).
pub const MAX_COMMAND_SECONDS: u32 = 600;
/// Default timeout, in seconds.
pub const DEFAULT_COMMAND_SECONDS: u32 = 60;
/// Most output kept per stream, in KiB.
pub const MAX_OUTPUT_KIB: u32 = 256;
/// Default output kept per stream, in KiB.
pub const DEFAULT_OUTPUT_KIB: u32 = 64;
/// Most arguments (the program included).
pub const MAX_COMMAND_ITEMS: usize = 64;
/// Longest argument, in characters.
pub const MAX_COMMAND_ITEM_CHARS: usize = 4096;

/// The Run Command node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandNode {
    /// One item per line: the program (a name on `PATH` or an absolute
    /// path), then its arguments. A whole-value reference of an `argv`
    /// project variable fills it item by item.
    pub command: Mapping,
    /// The folder it runs in: a path (a template or a variable, such as a
    /// repository's `path`); the home folder when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<Mapping>,
    /// At most [`MAX_COMMAND_SECONDS`]; [`DEFAULT_COMMAND_SECONDS`] when
    /// unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u32>,
    /// Output kept per stream; more is cut (`truncated`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_kib: Option<u32>,
    /// Exit codes that count as success; `[0]` when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accept_exit_codes: Vec<i32>,
    /// Ask the user before it runs, showing the program (never the
    /// arguments).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<ConfirmSpec>,
    #[serde(default)]
    pub policy: ErrorPolicy,
}

impl CommandNode {
    pub fn timeout_seconds(&self) -> u32 {
        self.timeout_seconds.unwrap_or(DEFAULT_COMMAND_SECONDS)
    }

    pub fn max_output_bytes(&self) -> usize {
        usize::try_from(self.max_output_kib.unwrap_or(DEFAULT_OUTPUT_KIB))
            .unwrap_or(usize::MAX)
            .saturating_mul(1024)
    }

    pub fn accepts(&self, exit_code: i32) -> bool {
        if self.accept_exit_codes.is_empty() {
            exit_code == 0
        } else {
            self.accept_exit_codes.contains(&exit_code)
        }
    }
}

/// The outputs of a Run Command node. `stdout` and `stderr` are sensitive:
/// later nodes can use them, history and events never show them.
pub fn command_outputs() -> Vec<OutputSpec> {
    vec![
        OutputSpec::new("exitCode", "Exit code", ValueKind::Integer),
        OutputSpec::new("stdout", "Output", ValueKind::Text).private_data(),
        OutputSpec::new("stderr", "Errors", ValueKind::Text).private_data(),
        OutputSpec::new("truncated", "Output was cut", ValueKind::Boolean),
        OutputSpec::new("timedOut", "Timed out", ValueKind::Boolean),
        OutputSpec::new("durationMs", "Duration (ms)", ValueKind::Integer),
        // On the error path: why it failed (`command-exit`, `timeout`,
        // `command-not-allowed`, …).
        OutputSpec::new("errorCode", "Error code", ValueKind::Text).optional(),
    ]
}

/// The outputs of an Interactive Terminal node: the session's result
/// ([`crate::terminal::TerminalResult::outputs`]) when it ended — its exit
/// code only when the program exited by itself — and whether it ended
/// (`false` when the user continued while it ran).
pub fn terminal_outputs() -> Vec<OutputSpec> {
    let mut outputs = vec![
        OutputSpec::new("exitCode", "Exit code", ValueKind::Integer).optional(),
        OutputSpec::new("ended", "Session ended", ValueKind::Boolean),
        OutputSpec::new("errorCode", "Error code", ValueKind::Text).optional(),
    ];
    outputs.extend(
        session_result_outputs()
            .into_iter()
            .filter(|o| !matches!(o.key.as_str(), "exitCode" | "errorCode"))
            .map(|o| {
                // Not given by a session end an older agent reported.
                if matches!(o.key.as_str(), "session" | "status") {
                    o
                } else {
                    o.optional()
                }
            }),
    );
    outputs
}

/// The outputs of `terminal.run`: the session and its status
/// (`started` in launch mode, the final one when the run waited, or
/// `launchFailed`), the exit code only when the program exited by itself,
/// the signal that ended it, its times and why it did not succeed
/// (`errorCode`: `command-exit`, `terminal-signal`, `terminal-cancelled`,
/// `terminal-lost` or the launch failure's code).
pub fn session_result_outputs() -> Vec<OutputSpec> {
    vec![
        OutputSpec::new("session", "Terminal session", ValueKind::Integer),
        OutputSpec::new("status", "Status", ValueKind::Text),
        OutputSpec::new("exitCode", "Exit code", ValueKind::Integer).optional(),
        OutputSpec::new("signal", "Signal", ValueKind::Text).optional(),
        OutputSpec::new("startedAt", "Started at (ms)", ValueKind::Integer),
        OutputSpec::new("finishedAt", "Finished at (ms)", ValueKind::Integer).optional(),
        OutputSpec::new("durationMs", "Duration (ms)", ValueKind::Integer).optional(),
        OutputSpec::new("errorCode", "Error code", ValueKind::Text).optional(),
    ]
}

/// What a Run Command node asks the runner to run (and an Interactive
/// Terminal node to start as a session: `timeout_seconds` and
/// `max_output_bytes` do not apply then).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRequest {
    pub workflow: WorkflowId,
    pub execution: Option<ExecutionId>,
    pub node: NodeId,
    /// As written: a name or a path; the runner resolves and judges it.
    pub program: String,
    pub args: Vec<String>,
    pub working_directory: Option<String>,
    pub timeout_seconds: u32,
    pub max_output_bytes: usize,
    /// Whether any item came from a reference (a variable or an earlier
    /// node), not only from what the user typed: a shell or a program that
    /// runs its arguments is then refused.
    pub interpolated: bool,
    /// The user allowed this program in the consent interaction of this
    /// run (the runner adds it to the allow-list and runs it).
    pub consented: bool,
}

/// What the runner did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// The program ran (whatever its exit code).
    Finished {
        exit_code: i32,
        stdout: String,
        stderr: String,
        truncated: bool,
        timed_out: bool,
        duration_ms: u64,
    },
    /// The program is not on the allow-list: the user may allow it. The
    /// executable as it will run (canonical), for the consent interaction.
    NeedsConsent {
        executable: String,
        working_directory: Option<String>,
    },
    /// Refused without asking (commands off, a denied class, a shell with
    /// an interpolated argument, Windows terminal rules): a stable code
    /// (`command-not-allowed`, `command-denied-class`,
    /// `command-shell-interpolation`, `permission-commands-off`) and a
    /// message without arguments.
    Refused { code: String, message: String },
    /// It could not start or was cancelled: code and message.
    Failed { code: String, message: String },
    /// An interactive terminal session started
    /// ([`CommandRunner::start_session`]); the run waits until the session
    /// ends (`Answer::SessionFinished`) or the user continues.
    SessionStarted { session: u64 },
}

/// Runs commands for Run Command nodes; implemented by the agent with the
/// terminal's policy (allow-list, denied classes, consent, audit) and
/// [`crate::process`]. Never called in a test run without
/// `allow_side_effects` (the node is mocked or skipped).
pub trait CommandRunner: Send + Sync {
    fn run(&self, request: &CommandRequest, cancel: &super::CancellationToken) -> CommandOutcome;

    /// Starts `request` as an interactive terminal session (an Interactive
    /// Terminal node) through the terminal module's gates (sessions
    /// allowed, allow-list, denied classes, consent, audit; refused where
    /// sessions are not supported) and returns at once:
    /// [`CommandOutcome::SessionStarted`], `NeedsConsent`, `Refused` or
    /// `Failed`. When the session ends, however it ends, the caller
    /// answers the waiting run with `Answer::SessionFinished`. Without an
    /// implementation sessions are unavailable (`terminal-unavailable`).
    fn start_session(
        &self,
        request: &CommandRequest,
        cancel: &super::CancellationToken,
    ) -> CommandOutcome {
        let _ = (request, cancel);
        CommandOutcome::Refused {
            code: crate::terminal::codes::UNAVAILABLE.into(),
            message: "terminal sessions run only in the DeckPilot agent".into(),
        }
    }

    /// Stops terminal session `session` that a `terminal.run` started for
    /// a run that waits for it, because the run was cancelled. Without an
    /// implementation nothing is stopped.
    fn stop_session(&self, session: u64) {
        let _ = session;
    }
}

/// A runner that records requests and answers from a script, for tests on
/// every system (no process is ever started).
#[derive(Debug, Default)]
pub struct ScriptedRunner {
    answers: std::sync::Mutex<Vec<CommandOutcome>>,
    calls: std::sync::Mutex<Vec<CommandRequest>>,
    stopped: std::sync::Mutex<Vec<u64>>,
}

impl ScriptedRunner {
    /// Answers each call with the next of `answers`; when they run out, a
    /// failure `test-no-answer`.
    pub fn new(answers: Vec<CommandOutcome>) -> Self {
        Self {
            answers: std::sync::Mutex::new(answers.into_iter().rev().collect()),
            calls: std::sync::Mutex::new(Vec::new()),
            stopped: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The sessions it was asked to stop, in order.
    pub fn stopped(&self) -> Vec<u64> {
        self.stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Every request it was given, in order.
    pub fn calls(&self) -> Vec<CommandRequest> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl CommandRunner for ScriptedRunner {
    fn run(&self, request: &CommandRequest, _cancel: &super::CancellationToken) -> CommandOutcome {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
            .unwrap_or(CommandOutcome::Failed {
                code: "test-no-answer".into(),
                message: "the scripted runner has no answer left".into(),
            })
    }

    /// Scripted like [`CommandRunner::run`] (the same calls and answers).
    fn start_session(
        &self,
        request: &CommandRequest,
        cancel: &super::CancellationToken,
    ) -> CommandOutcome {
        self.run(request, cancel)
    }

    fn stop_session(&self, session: u64) {
        self.stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(session);
    }
}

/// Where the engine keeps a run's progress around the nodes that act
/// (decision 11). Before a node that opens or changes something (a Run
/// Command node, an action whose effect is not read-only) starts, and
/// again after it was recorded, the engine hands the caller a snapshot of
/// the run (version 3) whose `in_flight` lists the nodes running then. The
/// agent stores it with the run: a run found after a crash continues from
/// it, and a node still listed asks the user instead of running again.
/// Only runs that can pause have a journal entry (a run that cannot pause
/// is never continued after a restart).
///
/// Fail-closed: `checkpoint` returns whether the snapshot is stored. A node
/// that acts does not start when its "before" snapshot was not stored: it
/// pauses with a failure (`checkpoint-failed`) the user retries or
/// cancels. The "after" snapshot is best-effort (a missing one only means
/// an extra *interrupted* question after a crash).
pub trait EffectJournal: Send + Sync {
    fn checkpoint(&self, execution: Option<ExecutionId>, snapshot: &super::RunSnapshot) -> bool;
}
