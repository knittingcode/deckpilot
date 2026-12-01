//! What the engine needs from the agent for decision workflows
//! (`deckpilot_core::graph::command`, decisions 3 and 11):
//!
//! - [`WorkflowCommands`] runs the programs of Run Command nodes under the
//!   policy of terminal sessions (`docs/terminal.md`): the machine-local
//!   switch *Allow running commands* (the `system` module's
//!   `allowCommands`) first, then the program as it resolves — never a
//!   denied class (privilege escalation, containers; no consent is
//!   offered), never a shell or a program that runs what it is given when
//!   an argument came from a reference, and only an executable on the
//!   allow-list (the `terminal` module's `executableAllowList`). One that
//!   is not asks for consent; when the user allows it, exactly that file
//!   is added to the allow-list and stored. The program runs without a
//!   shell, with the minimal environment, bounded output and time, and
//!   stops when the run is cancelled. The audit log records the
//!   executable, the folder and the outcome (origin `workflowCommand`) —
//!   never arguments or output.
//! - [`Journal`] stores the run's snapshot before a node that acts starts
//!   and after it ended (the waiting-run row, phase `running`), so a run
//!   that stopped mid-way continues from there after a restart and the
//!   node that was running asks the user instead of running again.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deckpilot_core::ExecutionId;
use deckpilot_core::graph::command::{
    CommandOutcome, CommandRequest, CommandRunner, EffectJournal,
};
use deckpilot_core::graph::{CancellationToken, RunSnapshot};
use deckpilot_core::process::{ProcessError, ProcessLimits, minimal_environment};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};

use super::Command;
use crate::terminal::policy::{Verdict, judge};
use crate::terminal::{CommandAudit, Terminals};

/// How long a run waits for its checkpoint to be stored.
const CHECKPOINT_WAIT: Duration = Duration::from_secs(5);

/// Refusal and failure codes of Run Command (`docs/workflow-graphs.md`).
pub(crate) mod code {
    pub const COMMANDS_OFF: &str = "permission-commands-off";
    pub const DENIED_CLASS: &str = "command-denied-class";
    pub const SHELL_INTERPOLATION: &str = "command-shell-interpolation";
    pub const NOT_FOUND: &str = "command-not-found";
    pub const CANCELLED: &str = "cancelled";
    pub const START_FAILED: &str = "command-start-failed";
}

/// The agent's [`CommandRunner`].
pub(crate) struct WorkflowCommands {
    /// *Allow running commands* when the engine was built.
    pub(crate) allow_commands: bool,
    pub(crate) terminals: Arc<Terminals>,
    /// Stores consents (the allow-list) in the database.
    pub(crate) commands: UnboundedSender<Command>,
}

impl WorkflowCommands {
    fn refused(
        &self,
        executable: &str,
        cwd: Option<&str>,
        code: &str,
        message: &str,
    ) -> CommandOutcome {
        self.terminals.audit_command(CommandAudit::Refused {
            executable,
            cwd,
            reason: code,
        });
        CommandOutcome::Refused {
            code: code.to_owned(),
            message: message.to_owned(),
        }
    }
}

impl CommandRunner for WorkflowCommands {
    fn run(&self, request: &CommandRequest, cancel: &CancellationToken) -> CommandOutcome {
        let cwd = request.working_directory.as_deref();
        if !self.allow_commands {
            return self.refused(
                &request.program,
                cwd,
                code::COMMANDS_OFF,
                "running commands is off on this computer (Settings › System › Allow running \
                 commands)",
            );
        }
        let verdict = match judge(&request.program, &self.terminals.allowed()) {
            Ok(verdict) => verdict,
            Err(error) => {
                self.terminals.audit_command(CommandAudit::Refused {
                    executable: &request.program,
                    cwd,
                    reason: code::NOT_FOUND,
                });
                return CommandOutcome::Failed {
                    code: code::NOT_FOUND.into(),
                    message: error.message,
                };
            }
        };
        let path = match verdict {
            Verdict::Denied(file, why) => {
                return self.refused(&file.to_string_lossy(), cwd, code::DENIED_CLASS, why);
            }
            Verdict::Allowed(path) => path,
            Verdict::NotAllowed(file) => {
                if request.interpolated
                    && deckpilot_modules::system::support::runs_what_it_is_given(
                        &request.program,
                        &file,
                    )
                {
                    return self.refused(
                        &file.to_string_lossy(),
                        cwd,
                        code::SHELL_INTERPOLATION,
                        "a shell or a program that runs what it is given never takes values \
                         from variables or earlier steps",
                    );
                }
                if !request.consented {
                    return CommandOutcome::NeedsConsent {
                        executable: file.to_string_lossy().into_owned(),
                        working_directory: request.working_directory.clone(),
                    };
                }
                if self.terminals.allow(file.clone()) {
                    info!(executable = %file.display(), "the user allowed a program for workflows");
                    let _ = self.commands.send(Command::AllowExecutable(file.clone()));
                }
                file
            }
        };
        if request.interpolated
            && deckpilot_modules::system::support::runs_what_it_is_given(&request.program, &path)
        {
            return self.refused(
                &path.to_string_lossy(),
                cwd,
                code::SHELL_INTERPOLATION,
                "a shell or a program that runs what it is given never takes values from \
                 variables or earlier steps",
            );
        }
        run_program(&self.terminals, &path, request, cancel)
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// Runs the program: no shell, minimal environment, bounded output and
/// time, stopped when the run is cancelled.
fn run_program(
    terminals: &Terminals,
    path: &std::path::Path,
    request: &CommandRequest,
    cancel: &CancellationToken,
) -> CommandOutcome {
    let executable = path.to_string_lossy().into_owned();
    let cwd = request.working_directory.as_deref();
    let mut command = std::process::Command::new(path);
    command.args(&request.args);
    minimal_environment(&mut command, &[]);
    match request
        .working_directory
        .as_ref()
        .map(PathBuf::from)
        .or_else(home)
    {
        Some(folder) if folder.is_dir() => {
            command.current_dir(folder);
        }
        Some(_) if request.working_directory.is_some() => {
            terminals.audit_command(CommandAudit::Refused {
                executable: &executable,
                cwd,
                reason: code::START_FAILED,
            });
            return CommandOutcome::Failed {
                code: code::START_FAILED.into(),
                message: "the folder to run the command in does not exist".into(),
            };
        }
        _ => {}
    }
    let seconds = request
        .timeout_seconds
        .clamp(1, deckpilot_core::graph::command::MAX_COMMAND_SECONDS);
    let started = Instant::now();
    let token = cancel.child_with_deadline(started + Duration::from_secs(u64::from(seconds)));
    terminals.audit_command(CommandAudit::Started {
        executable: &executable,
        cwd,
    });
    let limits = ProcessLimits {
        max_output: request.max_output_bytes.max(1),
        ..ProcessLimits::default()
    };
    let outcome = deckpilot_core::process::run(command, Some(&token), limits);
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(output) => {
            terminals.audit_command(CommandAudit::Exited {
                executable: &executable,
                cwd,
                code: output.code,
            });
            CommandOutcome::Finished {
                exit_code: output.code.unwrap_or(-1),
                stdout: output.stdout,
                stderr: output.stderr,
                truncated: output.stdout_truncated || output.stderr_truncated,
                timed_out: false,
                duration_ms,
            }
        }
        Err(ProcessError::TimedOut) => {
            terminals.audit_command(CommandAudit::Exited {
                executable: &executable,
                cwd,
                code: None,
            });
            CommandOutcome::Finished {
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: true,
                duration_ms,
            }
        }
        Err(error) => {
            terminals.audit_command(CommandAudit::Exited {
                executable: &executable,
                cwd,
                code: None,
            });
            let code = match error {
                ProcessError::Cancelled => code::CANCELLED,
                _ => code::START_FAILED,
            };
            CommandOutcome::Failed {
                code: code.into(),
                message: error.to_string(),
            }
        }
    }
}

/// The agent's [`EffectJournal`]: the snapshot goes to the agent's loop,
/// which stores it; the run waits (bounded) until it is stored, so the
/// marker of a node that acts is on disk before the node starts.
pub(crate) struct Journal {
    pub(crate) commands: UnboundedSender<Command>,
}

impl EffectJournal for Journal {
    fn checkpoint(&self, execution: Option<ExecutionId>, snapshot: &RunSnapshot) {
        let Some(execution) = execution else {
            return;
        };
        let (stored, wait) = std::sync::mpsc::channel();
        if self
            .commands
            .send(Command::Checkpoint {
                execution,
                snapshot: Box::new(snapshot.clone()),
                stored,
            })
            .is_err()
        {
            return;
        }
        if wait.recv_timeout(CHECKPOINT_WAIT).is_err() {
            warn!(%execution, "the run's checkpoint was not confirmed in time");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckpilot_core::graph::command::CommandRequest;
    use deckpilot_core::{ExecutionId, WorkflowId};

    fn runner(allow_commands: bool, allowed: Vec<PathBuf>) -> WorkflowCommands {
        let terminals = Arc::new(Terminals::new(tokio::sync::broadcast::channel(4).0, None));
        terminals.set_allowed(allowed);
        WorkflowCommands {
            allow_commands,
            terminals,
            commands: tokio::sync::mpsc::unbounded_channel().0,
        }
    }

    fn request(program: &str, interpolated: bool, consented: bool) -> CommandRequest {
        CommandRequest {
            workflow: WorkflowId::new(),
            execution: Some(ExecutionId::new()),
            node: deckpilot_core::graph::NodeId::new("run").unwrap(),
            program: program.into(),
            args: vec!["-c".into(), "echo injected".into()],
            working_directory: None,
            timeout_seconds: 5,
            max_output_bytes: 1024,
            interpolated,
            consented,
        }
    }

    fn code(outcome: &CommandOutcome) -> &str {
        match outcome {
            CommandOutcome::Refused { code, .. } | CommandOutcome::Failed { code, .. } => code,
            CommandOutcome::NeedsConsent { .. } => "consent",
            CommandOutcome::Finished { .. } => "finished",
        }
    }

    #[test]
    fn nothing_runs_while_commands_are_off() {
        let outcome = runner(false, Vec::new()).run(
            &request("/nonexistent/tool", false, true),
            &CancellationToken::new(),
        );
        assert_eq!(code(&outcome), code::COMMANDS_OFF);
    }

    /// A shell named by a variable (the graph cannot tell) never takes an
    /// interpolated argument, allowed or consented.
    #[cfg(unix)]
    #[test]
    fn a_shell_from_a_variable_never_takes_interpolated_arguments() {
        let sh = std::fs::canonicalize("/bin/sh").unwrap();
        let allowed = runner(true, vec![sh.clone()]);
        let outcome = allowed.run(&request("/bin/sh", true, false), &CancellationToken::new());
        assert_eq!(code(&outcome), code::SHELL_INTERPOLATION);
        let consented = runner(true, Vec::new());
        let outcome = consented.run(&request("/bin/sh", true, true), &CancellationToken::new());
        assert_eq!(code(&outcome), code::SHELL_INTERPOLATION);
        assert!(consented.terminals.allowed().is_empty(), "never allowed");
        // Typed by the user, it asks for consent like any program.
        let outcome = consented.run(&request("/bin/sh", false, false), &CancellationToken::new());
        assert_eq!(code(&outcome), "consent");
    }

    #[cfg(unix)]
    #[test]
    fn a_denied_class_never_asks() {
        let outcome =
            runner(true, Vec::new()).run(&request("su", false, false), &CancellationToken::new());
        assert!(
            matches!(code(&outcome), code::DENIED_CLASS | code::NOT_FOUND),
            "{outcome:?}"
        );
    }
}
