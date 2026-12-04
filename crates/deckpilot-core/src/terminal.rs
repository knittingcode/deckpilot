//! Interactive terminal sessions an action starts (`terminal.run`,
//! `docs/terminal.md`).
//!
//! An action asks for a session with [`ExecutionContext::start_terminal`](crate::ExecutionContext::start_terminal),
//! which requires the module's
//! [`Capability::ProcessExecution`](crate::Capability::ProcessExecution)
//! and the engine's [`TerminalLauncher`]. The agent's launcher runs the
//! program in a terminal session it owns, which the configuration app
//! shows. By default the action does not wait for the program; in a
//! workflow it may hand the run its session to wait for
//! ([`TerminalHandoff::Await`]), and the run continues with the session's
//! [`TerminalResult`] when it ends.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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
    /// Show the session's state on the key that started it
    /// (`keyFeedback`); `None`: the key keeps its own look.
    pub feedback: Option<TerminalFeedback>,
}

/// A session's automatic key feedback (`terminal.run`'s `keyFeedback`,
/// `docs/key-effects.md`): the launcher shows the profile's running effect
/// on `key` while the program runs, then the effect of how it ended. The
/// effects belong to the session (`EffectOwner::Session`), never to the
/// run, so they never clear another owner's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFeedback {
    /// The key that started the action, where it was when pressed.
    pub key: crate::key_effects::KeyAnchor,
    pub profile: crate::key_effects::EffectProfile,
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
    /// The program exited with a code that is not accepted (the code Run
    /// Command uses for the same).
    pub const EXIT: &str = "command-exit";
    /// A signal DeckPilot did not send ended the program (a crash, an
    /// external `kill`).
    pub const SIGNAL: &str = "terminal-signal";
    /// The user stopped the session (Terminals › Stop), or DeckPilot did
    /// for a cancelled run.
    pub const CANCELLED: &str = "terminal-cancelled";
    /// The session ended without DeckPilot seeing how (closed first).
    pub const LOST: &str = "terminal-lost";
    /// The run cannot wait for the session (it runs inside a Loop or a
    /// Sub-workflow); the session runs on without it.
    pub const WAIT_UNAVAILABLE: &str = "terminal-wait-unavailable";
}

/// Where a terminal session the run knows of stands
/// (`docs/terminal.md`, "Execution result"). Opening a session is not
/// success: only an exit with an accepted code is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalStatus {
    /// Launch mode: the session runs; nothing is known about success.
    Started,
    /// The program exited with an accepted code (`0` unless the node
    /// accepts others).
    Succeeded,
    /// The program exited with a code that is not accepted.
    Failed,
    /// The user stopped the session (Terminals › Stop), or DeckPilot did
    /// because the run waiting for it was cancelled.
    Cancelled,
    /// A signal DeckPilot did not send ended the program.
    Signaled,
    /// The session never started: there is an error code, never an exit
    /// code.
    LaunchFailed,
    /// The session ended without DeckPilot seeing how; no exit code is
    /// invented.
    Lost,
}

impl TerminalStatus {
    /// The value of the `status` output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Signaled => "signaled",
            Self::LaunchFailed => "launchFailed",
            Self::Lost => "lost",
        }
    }

    /// The `errorCode` of a final status other than success (a launch
    /// failure has its own code from the launcher).
    pub fn error_code(self) -> Option<&'static str> {
        match self {
            Self::Failed => Some(codes::EXIT),
            Self::Cancelled => Some(codes::CANCELLED),
            Self::Signaled => Some(codes::SIGNAL),
            Self::Lost => Some(codes::LOST),
            Self::Started | Self::Succeeded | Self::LaunchFailed => None,
        }
    }
}

/// How a supervised session ended, as the agent recorded it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionExit {
    /// Absent when a signal ended the program.
    pub code: Option<i64>,
    /// The signal that ended it (Unix), e.g. `Terminated`.
    pub signal: Option<String>,
    /// The user stopped it, or DeckPilot did.
    pub terminated: bool,
    /// Milliseconds since the Unix epoch.
    pub ended_at: u64,
}

/// What an exit means: stopped by the user or DeckPilot is
/// [`TerminalStatus::Cancelled`] (whatever the program did when told to
/// stop); otherwise an exit code decides with `accepted`, and a signal
/// without one is [`TerminalStatus::Signaled`].
pub fn classify(exit: &SessionExit, accepted: &dyn Fn(i32) -> bool) -> TerminalStatus {
    if exit.terminated {
        return TerminalStatus::Cancelled;
    }
    match exit.code {
        Some(code) => match i32::try_from(code) {
            Ok(code) if accepted(code) => TerminalStatus::Succeeded,
            _ => TerminalStatus::Failed,
        },
        None if exit.signal.is_some() => TerminalStatus::Signaled,
        None => TerminalStatus::Lost,
    }
}

/// The exit codes a `terminal.run` session succeeds with: `0`.
pub fn exit_zero(code: i32) -> bool {
    code == 0
}

/// A terminal session's result, given to the nodes after it as outputs
/// ([`TerminalResult::outputs`]) and by the agent to a waiting run
/// (`Answer::SessionFinished`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalResult {
    pub session: u64,
    pub status: TerminalStatus,
    /// Only when the program exited by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// Only when a signal ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// When the session started, in milliseconds since the Unix epoch;
    /// absent when it is not known (a lost session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// When it ended, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// `finished_at - started_at`, when both are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

impl TerminalResult {
    /// A session that ended: its status with exit code `0` accepted (the
    /// node applies its own accepted codes, [`Self::accepting`]).
    pub fn ended(session: u64, started_at: u64, exit: &SessionExit) -> Self {
        let status = classify(exit, &exit_zero);
        Self {
            session,
            status,
            // A code is reported only when the program exited by itself.
            exit_code: exit.code.filter(|_| !exit.terminated),
            signal: exit.signal.clone(),
            started_at: Some(started_at),
            finished_at: Some(exit.ended_at),
            duration_ms: Some(exit.ended_at.saturating_sub(started_at)),
        }
    }

    /// A session that ended unseen: nothing but that it is gone.
    pub fn lost(session: u64) -> Self {
        Self {
            session,
            status: TerminalStatus::Lost,
            exit_code: None,
            signal: None,
            started_at: None,
            finished_at: None,
            duration_ms: None,
        }
    }

    /// The same result judged by the node's accepted exit codes: only an
    /// exit with a code changes between succeeded and failed.
    #[must_use]
    pub fn accepting(mut self, accepted: &dyn Fn(i32) -> bool) -> Self {
        if matches!(
            self.status,
            TerminalStatus::Succeeded | TerminalStatus::Failed
        ) && let Some(code) = self.exit_code
        {
            self.status = match i32::try_from(code) {
                Ok(code) if accepted(code) => TerminalStatus::Succeeded,
                _ => TerminalStatus::Failed,
            };
        }
        self
    }

    /// The node outputs (`session`, `status`, `exitCode`, `signal`,
    /// `startedAt`, `finishedAt`, `durationMs`, and `errorCode` unless it
    /// succeeded); absent values are left out.
    pub fn outputs(&self) -> BTreeMap<String, String> {
        let mut outputs = BTreeMap::from([
            ("session".to_owned(), self.session.to_string()),
            ("status".to_owned(), self.status.as_str().to_owned()),
        ]);
        let mut put = |key: &str, value: Option<String>| {
            if let Some(value) = value {
                outputs.insert(key.to_owned(), value);
            }
        };
        put("exitCode", self.exit_code.map(|c| c.to_string()));
        put("signal", self.signal.clone());
        put("startedAt", self.started_at.map(|t| t.to_string()));
        put("finishedAt", self.finished_at.map(|t| t.to_string()));
        put("durationMs", self.duration_ms.map(|d| d.to_string()));
        put("errorCode", self.status.error_code().map(ToOwned::to_owned));
        outputs
    }

    /// What happened, for the node's report (never an argument).
    pub fn message(&self) -> String {
        match (self.status, self.exit_code, &self.signal) {
            (TerminalStatus::Succeeded | TerminalStatus::Failed, Some(code), _) => {
                format!("the program exited with {code}")
            }
            (TerminalStatus::Cancelled, _, _) => "the terminal session was stopped".into(),
            (TerminalStatus::Signaled, _, Some(signal)) => {
                format!("the program was ended by a signal ({signal})")
            }
            (TerminalStatus::Lost, _, _) => {
                "the terminal session ended without DeckPilot seeing how".into()
            }
            _ => format!("the terminal session is {}", self.status.as_str()),
        }
    }
}

/// What a `terminal.run` action tells the workflow engine besides its
/// result (`ActionResult::terminal`); never stored, never sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalHandoff {
    /// Wait mode: the run waits for `session` to end, without blocking
    /// (it pauses like an Interactive Terminal). Honoured only for an
    /// action node of a workflow; a key never waits.
    Await {
        session: u64,
        /// The program's name, shown while the run waits (never its
        /// arguments).
        program: String,
        /// When the action started it, in milliseconds since the Unix
        /// epoch.
        started_at: u64,
    },
    /// The session never started: `code` from [`codes`] or the agent's
    /// rules. The node reports `status` `launchFailed` and this
    /// `errorCode`, never an exit code.
    LaunchFailed { code: String },
}

/// Milliseconds since the Unix epoch now.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit(code: Option<i64>, signal: Option<&str>, terminated: bool) -> SessionExit {
        SessionExit {
            code,
            signal: signal.map(ToOwned::to_owned),
            terminated,
            ended_at: 1_500,
        }
    }

    #[test]
    fn every_end_has_a_status_and_none_invents_an_exit_code() {
        for (exit, status, code, error) in [
            (
                exit(Some(0), None, false),
                TerminalStatus::Succeeded,
                Some(0),
                None,
            ),
            (
                exit(Some(3), None, false),
                TerminalStatus::Failed,
                Some(3),
                Some(codes::EXIT),
            ),
            (
                exit(None, Some("Terminated"), false),
                TerminalStatus::Signaled,
                None,
                Some(codes::SIGNAL),
            ),
            // Stopped by the user: cancelled, whatever the program did then.
            (
                exit(None, Some("Hangup"), true),
                TerminalStatus::Cancelled,
                None,
                Some(codes::CANCELLED),
            ),
            (
                exit(Some(0), None, true),
                TerminalStatus::Cancelled,
                None,
                Some(codes::CANCELLED),
            ),
            (
                exit(None, None, false),
                TerminalStatus::Lost,
                None,
                Some(codes::LOST),
            ),
        ] {
            let result = TerminalResult::ended(4, 1_000, &exit);
            assert_eq!(result.status, status, "{exit:?}");
            assert_eq!(result.exit_code, code, "{exit:?}");
            assert_eq!(result.duration_ms, Some(500));
            let outputs = result.outputs();
            assert_eq!(outputs["status"], status.as_str());
            assert_eq!(outputs["session"], "4");
            assert_eq!(
                outputs.get("exitCode").cloned(),
                code.map(|c| c.to_string())
            );
            assert_eq!(outputs.get("errorCode").map(String::as_str), error);
            assert_eq!(outputs["startedAt"], "1000");
            assert_eq!(outputs["finishedAt"], "1500");
            assert_eq!(outputs["durationMs"], "500");
        }
    }

    #[test]
    fn a_node_s_accepted_codes_judge_only_an_exit_with_a_code() {
        let accepts_3 = |code: i32| code == 3;
        let three = TerminalResult::ended(1, 0, &exit(Some(3), None, false));
        assert_eq!(
            three.accepting(&accepts_3).status,
            TerminalStatus::Succeeded
        );
        let zero = TerminalResult::ended(1, 0, &exit(Some(0), None, false));
        assert_eq!(zero.accepting(&accepts_3).status, TerminalStatus::Failed);
        let stopped = TerminalResult::ended(1, 0, &exit(Some(3), None, true));
        assert_eq!(
            stopped.accepting(&accepts_3).status,
            TerminalStatus::Cancelled
        );
    }

    #[test]
    fn a_lost_session_has_no_times_and_no_code() {
        let outputs = TerminalResult::lost(9).outputs();
        assert_eq!(
            outputs,
            BTreeMap::from([
                ("session".to_owned(), "9".to_owned()),
                ("status".to_owned(), "lost".to_owned()),
                ("errorCode".to_owned(), codes::LOST.to_owned()),
            ])
        );
    }

    #[test]
    fn the_result_keeps_its_wire_form() {
        let result = TerminalResult::ended(2, 10, &exit(None, Some("Killed"), false));
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"session": 2, "status": "signaled", "signal": "Killed",
                "startedAt": 10, "finishedAt": 1500, "durationMs": 1490})
        );
        assert_eq!(
            serde_json::from_value::<TerminalResult>(json).unwrap(),
            result
        );
    }
}
