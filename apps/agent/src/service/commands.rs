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
//!   (fail-closed: unstored, the node does not start and the run asks)
//!   and after it ended (the waiting-run row, phase `running`), so a run
//!   that stopped mid-way continues from there after a restart and the
//!   node that was running asks the user instead of running again.

use std::path::{Path, PathBuf};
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
use crate::terminal::{CommandAudit, CommandEvent, Terminals};
use deckpilot_ipc::terminal::{TerminalOrigin, TerminalSize, TerminalStart};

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
    pub const INVALID_FOLDER: &str = "command-invalid-folder";
    pub const SESSIONS_OFF: &str = "terminal-sessions-off";
    pub const SESSIONS_UNSUPPORTED: &str = "terminal-unsupported";
    pub const SESSION_START_FAILED: &str = "terminal-start-failed";
}

/// The agent's [`CommandRunner`].
pub(crate) struct WorkflowCommands {
    /// *Allow running commands* when the engine was built.
    pub(crate) allow_commands: bool,
    /// The `terminal` module's *Allow sessions* then (Interactive
    /// Terminal nodes).
    pub(crate) allow_sessions: bool,
    pub(crate) terminals: Arc<Terminals>,
    /// Stores consents (the allow-list) in the database.
    pub(crate) commands: UnboundedSender<Command>,
}

/// Which run and node a request is, for the audit log and consent.
struct Run {
    workflow: String,
    execution: Option<String>,
    node: String,
}

impl Run {
    fn of(request: &CommandRequest) -> Self {
        Self {
            workflow: request.workflow.to_string(),
            execution: request.execution.map(|e| e.to_string()),
            node: request.node.to_string(),
        }
    }

    fn key(&self) -> Option<(String, String)> {
        Some((self.execution.clone()?, self.node.clone()))
    }

    fn audit<'a>(
        &'a self,
        event: CommandEvent,
        executable: &'a str,
        cwd: Option<&'a str>,
    ) -> CommandAudit<'a> {
        CommandAudit {
            event,
            workflow: &self.workflow,
            execution: self.execution.as_deref(),
            node: &self.node,
            executable,
            cwd,
            reason: None,
            code: None,
        }
    }
}

impl WorkflowCommands {
    fn refused(
        &self,
        run: &Run,
        executable: &str,
        cwd: Option<&str>,
        code: &str,
        message: &str,
    ) -> CommandOutcome {
        self.terminals.audit_command(&CommandAudit {
            reason: Some(code),
            ..run.audit(CommandEvent::Refused, executable, cwd)
        });
        CommandOutcome::Refused {
            code: code.to_owned(),
            message: message.to_owned(),
        }
    }

    /// Asks the user about `file`, remembering exactly what was shown.
    fn ask(&self, run: &Run, file: &Path, request: &CommandRequest) -> CommandOutcome {
        if let Some(key) = run.key() {
            self.terminals.show_for_consent(key, file.to_path_buf());
        }
        CommandOutcome::NeedsConsent {
            executable: file.to_string_lossy().into_owned(),
            working_directory: request.working_directory.clone(),
        }
    }
}

impl WorkflowCommands {
    /// The folder a command or session runs in: an existing absolute
    /// folder (as for terminal sessions), or the home folder.
    fn folder(&self, run: &Run, request: &CommandRequest) -> Result<PathBuf, CommandOutcome> {
        let cwd = request.working_directory.as_deref();
        match crate::terminal::working_folder(cwd) {
            Ok(folder) if !cwd.is_some_and(|c| c.contains(['\n', '\r'])) => Ok(folder),
            _ => Err(self.refused(
                run,
                &request.program,
                cwd,
                code::INVALID_FOLDER,
                "the folder to run the command in must be an existing absolute folder",
            )),
        }
    }

    /// One judge for Run Command and Interactive Terminal: the program as
    /// it resolves (Windows: never a batch file), never a denied class,
    /// never a shell or a program that runs what it is given with an
    /// interpolated argument (judged on the resolved file), and only an
    /// executable on the allow-list or the exact file the user allowed in
    /// this run's consent question. `Err`: what the node gets instead.
    fn program(&self, run: &Run, request: &CommandRequest) -> Result<PathBuf, CommandOutcome> {
        let cwd = request.working_directory.as_deref();
        let verdict = match judge(&request.program, &self.terminals.allowed()) {
            Ok(verdict) => verdict,
            Err(error) => {
                self.terminals.audit_command(&CommandAudit {
                    reason: Some(code::NOT_FOUND),
                    ..run.audit(CommandEvent::Refused, &request.program, cwd)
                });
                return Err(CommandOutcome::Failed {
                    code: code::NOT_FOUND.into(),
                    message: error.message,
                });
            }
        };
        let shell = |file: &Path| {
            request.interpolated
                && deckpilot_modules::system::support::runs_what_it_is_given(&request.program, file)
        };
        let refuse_shell = |file: &Path| {
            self.refused(
                run,
                &file.to_string_lossy(),
                cwd,
                code::SHELL_INTERPOLATION,
                "a shell or a program that runs what it is given never takes values from \
                 variables or earlier steps",
            )
        };
        let path = match verdict {
            Verdict::Denied(file, why) => {
                return Err(self.refused(
                    run,
                    &file.to_string_lossy(),
                    cwd,
                    code::DENIED_CLASS,
                    why,
                ));
            }
            Verdict::Allowed(path) => path,
            Verdict::NotAllowed(file) => {
                if shell(&file) {
                    return Err(refuse_shell(&file));
                }
                // Consent counts for exactly the file the question showed,
                // unchanged since: anything else asks again.
                let consented = request.consented
                    && run
                        .key()
                        .is_some_and(|key| self.terminals.take_consent(&key, &file));
                if !consented {
                    return Err(self.ask(run, &file, request));
                }
                if self.terminals.allow(file.clone()) {
                    info!(executable = %file.display(), "the user allowed a program for workflows");
                    let _ = self.commands.send(Command::AllowExecutable(file.clone()));
                }
                file
            }
        };
        if shell(&path) {
            return Err(refuse_shell(&path));
        }
        Ok(path)
    }
}

impl CommandRunner for WorkflowCommands {
    fn run(&self, request: &CommandRequest, cancel: &CancellationToken) -> CommandOutcome {
        let run = Run::of(request);
        let cwd = request.working_directory.as_deref();
        if !self.allow_commands {
            return self.refused(
                &run,
                &request.program,
                cwd,
                code::COMMANDS_OFF,
                "running commands is off on this computer (Settings › System › Allow running \
                 commands)",
            );
        }
        let folder = match self.folder(&run, request) {
            Ok(folder) => folder,
            Err(refused) => return refused,
        };
        match self.program(&run, request) {
            Ok(path) => run_program(&self.terminals, &run, &path, &folder, request, cancel),
            Err(outcome) => outcome,
        }
    }

    /// An Interactive Terminal: the gates of `terminal.run` (sessions
    /// allowed on this computer, on Windows only once sessions run there:
    /// `WINDOWS_SESSIONS`) and the same judge as Run
    /// Command; the session starts and the run waits until it ends.
    fn start_session(
        &self,
        request: &CommandRequest,
        _cancel: &CancellationToken,
    ) -> CommandOutcome {
        let run = Run::of(request);
        let cwd = request.working_directory.as_deref();
        if cfg!(windows) && !deckpilot_modules::terminal::WINDOWS_SESSIONS {
            return self.refused(
                &run,
                &request.program,
                cwd,
                code::SESSIONS_UNSUPPORTED,
                "interactive terminal sessions are not available on Windows yet",
            );
        }
        if !self.allow_sessions {
            return self.refused(
                &run,
                &request.program,
                cwd,
                code::SESSIONS_OFF,
                "terminal sessions are off on this computer (Settings › Terminal › Allow \
                 sessions)",
            );
        }
        let folder = match self.folder(&run, request) {
            Ok(folder) => folder,
            Err(refused) => return refused,
        };
        let path = match self.program(&run, request) {
            Ok(path) => path,
            Err(outcome) => return outcome,
        };
        let executable = path.to_string_lossy().into_owned();
        let start = TerminalStart {
            program: executable.clone(),
            args: request.args.clone(),
            cwd: Some(folder.to_string_lossy().into_owned()),
            env: std::collections::BTreeMap::new(),
            size: TerminalSize::default(),
            title: Some(request.node.to_string()),
        };
        match self.terminals.start(&start, TerminalOrigin::Action) {
            Ok(session) => {
                self.terminals
                    .audit_command(&run.audit(CommandEvent::Started, &executable, cwd));
                CommandOutcome::SessionStarted {
                    session: session.id,
                }
            }
            Err(error) => {
                self.terminals.audit_command(&CommandAudit {
                    reason: Some(code::SESSION_START_FAILED),
                    ..run.audit(CommandEvent::Refused, &executable, cwd)
                });
                CommandOutcome::Failed {
                    code: code::SESSION_START_FAILED.into(),
                    message: error.message,
                }
            }
        }
    }

    /// A run cancelled as its `terminal.run` session started: nobody will
    /// wait for the session, so it stops.
    fn stop_session(&self, session: u64) {
        if let Err(error) = self.terminals.stop_for_run(session) {
            tracing::info!(session, error = %error.message, "the terminal session is already gone");
        }
    }
}

/// Runs the program: no shell, minimal environment, bounded output and
/// time, stopped when the run is cancelled.
fn run_program(
    terminals: &Terminals,
    run: &Run,
    path: &Path,
    folder: &Path,
    request: &CommandRequest,
    cancel: &CancellationToken,
) -> CommandOutcome {
    let executable = path.to_string_lossy().into_owned();
    let cwd = request.working_directory.as_deref();
    // Counted before the cancellation is checked: a stopping agent waits
    // for the program, or the program never starts (a run cancelled — the
    // agent stopping — before its command started never starts it).
    let guard = terminals.command_started();
    let Some(guard) = guard.filter(|_| !cancel.is_cancelled()) else {
        terminals.audit_command(&run.audit(CommandEvent::Cancelled, &executable, cwd));
        return CommandOutcome::Failed {
            code: code::CANCELLED.into(),
            message: "the run was stopped before the command started".into(),
        };
    };
    let mut command = std::process::Command::new(path);
    command.args(&request.args).current_dir(folder);
    minimal_environment(&mut command, &[]);
    let seconds = request
        .timeout_seconds
        .clamp(1, deckpilot_core::graph::command::MAX_COMMAND_SECONDS);
    let started = Instant::now();
    let token = cancel.child_with_deadline(started + Duration::from_secs(u64::from(seconds)));
    terminals.audit_command(&run.audit(CommandEvent::Started, &executable, cwd));
    let limits = ProcessLimits {
        max_output: request.max_output_bytes.max(1),
        ..ProcessLimits::default()
    };
    // The program runs in its own tree (process group, job object), which
    // a stopping agent ends when the program outlived its wait.
    let outcome =
        deckpilot_core::process::run_in(command, Some(&token), limits, None, guard.tree());
    drop(guard);
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(output) => {
            terminals.audit_command(&CommandAudit {
                code: output.code,
                ..run.audit(CommandEvent::Exited, &executable, cwd)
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
            terminals.audit_command(&run.audit(CommandEvent::TimedOut, &executable, cwd));
            CommandOutcome::Finished {
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: true,
                duration_ms,
            }
        }
        Err(ProcessError::Cancelled) => {
            terminals.audit_command(&run.audit(CommandEvent::Cancelled, &executable, cwd));
            CommandOutcome::Failed {
                code: code::CANCELLED.into(),
                message: ProcessError::Cancelled.to_string(),
            }
        }
        Err(error) => {
            terminals.audit_command(&CommandAudit {
                reason: Some(code::START_FAILED),
                ..run.audit(CommandEvent::Refused, &executable, cwd)
            });
            CommandOutcome::Failed {
                code: code::START_FAILED.into(),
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
    /// Stored, or `false`: not confirmed in time, the agent gone, or the
    /// store failed (fail-closed; the core does not start the node).
    fn checkpoint(&self, execution: Option<ExecutionId>, snapshot: &RunSnapshot) -> bool {
        // A run without an id is never kept or continued: nothing to store.
        let Some(execution) = execution else {
            return true;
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
            return false;
        }
        if let Ok(stored) = wait.recv_timeout(CHECKPOINT_WAIT) {
            stored
        } else {
            warn!(%execution, "the run's checkpoint was not confirmed in time");
            false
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
            allow_sessions: true,
            terminals,
            commands: tokio::sync::mpsc::unbounded_channel().0,
        }
    }

    fn request(
        execution: ExecutionId,
        program: &str,
        interpolated: bool,
        consented: bool,
    ) -> CommandRequest {
        CommandRequest {
            workflow: WorkflowId::new(),
            execution: Some(execution),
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
            CommandOutcome::SessionStarted { .. } => "session",
        }
    }

    fn run(runner: &WorkflowCommands, request: &CommandRequest) -> CommandOutcome {
        runner.run(request, &CancellationToken::new())
    }

    #[test]
    fn nothing_runs_while_commands_are_off() {
        let outcome = run(
            &runner(false, Vec::new()),
            &request(ExecutionId::new(), "/nonexistent/tool", false, true),
        );
        assert_eq!(code(&outcome), code::COMMANDS_OFF);
    }

    #[test]
    fn the_folder_is_an_existing_absolute_one() {
        let mut relative = request(ExecutionId::new(), "/nonexistent/tool", false, false);
        relative.working_directory = Some("../somewhere".into());
        assert_eq!(
            code(&run(&runner(true, Vec::new()), &relative)),
            code::INVALID_FOLDER
        );
    }

    /// A shell named by a variable (the graph cannot tell) never takes an
    /// interpolated argument, allowed or consented.
    #[cfg(unix)]
    #[test]
    fn a_shell_from_a_variable_never_takes_interpolated_arguments() {
        let sh = std::fs::canonicalize("/bin/sh").unwrap();
        let execution = ExecutionId::new();
        let allowed = runner(true, vec![sh.clone()]);
        let outcome = run(&allowed, &request(execution, "/bin/sh", true, false));
        assert_eq!(code(&outcome), code::SHELL_INTERPOLATION);
        let consented = runner(true, Vec::new());
        let outcome = run(&consented, &request(execution, "/bin/sh", true, true));
        assert_eq!(code(&outcome), code::SHELL_INTERPOLATION);
        assert_eq!(
            consented.terminals.allowed(),
            Vec::<PathBuf>::new(),
            "never allowed"
        );
        // Typed by the user, it asks for consent like any program.
        let outcome = run(&consented, &request(execution, "/bin/sh", false, false));
        assert_eq!(code(&outcome), "consent");
    }

    #[cfg(unix)]
    #[test]
    fn a_denied_class_never_asks() {
        let outcome = run(
            &runner(true, Vec::new()),
            &request(ExecutionId::new(), "su", false, false),
        );
        assert!(
            matches!(code(&outcome), code::DENIED_CLASS | code::NOT_FOUND),
            "{outcome:?}"
        );
    }

    /// M1: the consent counts for the file the question showed. A link
    /// repointed between the question and the answer asks again about
    /// the new file, which is not allowed meanwhile.
    #[cfg(unix)]
    #[test]
    fn consent_is_bound_to_the_file_shown() {
        let dir = std::env::temp_dir().join(format!("deckpilot-consent-{}", ExecutionId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("tool");
        let echo = std::fs::canonicalize("/bin/echo").unwrap();
        let cat = std::fs::canonicalize("/bin/cat").unwrap();
        std::os::unix::fs::symlink(&echo, &link).unwrap();
        let program = link.to_string_lossy().into_owned();
        let runner = runner(true, Vec::new());
        let execution = ExecutionId::new();
        let key = (execution.to_string(), "run".to_owned());
        let CommandOutcome::NeedsConsent { executable, .. } =
            run(&runner, &request(execution, &program, false, false))
        else {
            panic!("asks first")
        };
        assert_eq!(PathBuf::from(&executable), echo);
        runner
            .terminals
            .answer_consent(key.clone(), PathBuf::from(&executable), true);
        // Repointed before the run continues.
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&cat, &link).unwrap();
        let CommandOutcome::NeedsConsent { executable, .. } =
            run(&runner, &request(execution, &program, false, true))
        else {
            panic!("asks again")
        };
        assert_eq!(PathBuf::from(&executable), cat);
        assert_eq!(runner.terminals.allowed(), Vec::<PathBuf>::new());
        // Allowing that file allows exactly it.
        runner
            .terminals
            .answer_consent(key, PathBuf::from(&executable), true);
        let outcome = run(&runner, &request(execution, &program, false, true));
        assert_eq!(code(&outcome), "finished");
        assert_eq!(runner.terminals.allowed(), [cat]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The pids `file` lists, once there are `count`.
    fn pids(file: &Path, count: usize) -> Vec<u32> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let pids: Vec<u32> = std::fs::read_to_string(file)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect();
            if pids.len() >= count {
                return pids;
            }
            assert!(
                Instant::now() < deadline,
                "the program did not start: {pids:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether process `pid` still runs (a zombie waiting to be reaped by
    /// its new parent runs nothing).
    fn running(pid: u32) -> bool {
        #[cfg(unix)]
        {
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            !state.is_empty() && !state.starts_with('Z')
        }
        #[cfg(windows)]
        {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
        }
    }

    /// The program and its arguments of a command that keeps running and
    /// leaves descendants: on Unix they ignore `SIGTERM`; on both one is a
    /// grandchild whose parent already exited (`taskkill /T` misses it on
    /// Windows). Its pids go to `pids` (3 in all).
    #[cfg(unix)]
    fn stubborn(_dir: &Path, pids: &Path) -> (PathBuf, Vec<String>) {
        let script = format!(
            "trap '' TERM; sleep 300 & echo $! >> '{pids}'; \
             sh -c 'sleep 300 & echo $! >> \"$1\"' sh '{pids}'; \
             echo $$ >> '{pids}'; wait",
            pids = pids.display()
        );
        (
            std::fs::canonicalize("/bin/sh").unwrap(),
            vec!["-c".into(), script],
        )
    }

    #[cfg(windows)]
    fn stubborn(dir: &Path, pids: &Path) -> (PathBuf, Vec<String>) {
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let start = |script: &str| {
            format!(
                "$ps = [System.Diagnostics.Process]::GetCurrentProcess().MainModule.FileName\r\n\
                 $si = [System.Diagnostics.ProcessStartInfo]::new($ps, '{script}')\r\n\
                 $si.UseShellExecute = $false\r\n\
                 $p = [System.Diagnostics.Process]::Start($si)\r\n\
                 [System.IO.File]::AppendAllText('{pids}', \"$($p.Id)`r`n\")\r\n",
                pids = pids.display()
            )
        };
        let flags = "-NoProfile -NonInteractive -ExecutionPolicy Bypass";
        let inner = dir.join("inner.ps1");
        // The inner script starts the grandchild and exits at once.
        std::fs::write(
            &inner,
            start(&format!(
                "{flags} -Command [System.Threading.Thread]::Sleep(300000)"
            )),
        )
        .unwrap();
        let outer = dir.join("outer.ps1");
        std::fs::write(
            &outer,
            format!(
                "{}[System.IO.File]::AppendAllText('{pids}', \"$PID`r`n\")\r\n\
                 [System.Threading.Thread]::Sleep(300000)\r\n",
                start(&format!("{flags} -File \"{}\"", inner.display())),
                pids = pids.display()
            ),
        )
        .unwrap();
        let mut args: Vec<String> = flags.split(' ').map(str::to_owned).collect();
        args.extend(["-File".into(), outer.to_string_lossy().into_owned()]);
        (powershell, args)
    }

    /// #591: a command that outlived the agent's stop wait (its run did not
    /// stop it) is ended with everything it started — on Unix its process
    /// group, also what ignores `SIGTERM`; on Windows its job, also a
    /// process whose parent already exited.
    #[test]
    fn what_outlives_the_stop_wait_is_ended_with_its_descendants() {
        let dir = std::env::temp_dir().join(format!("deckpilot-survivors-{}", ExecutionId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pids");
        let (program, args) = stubborn(&dir, &file);
        let runner = runner(true, vec![std::fs::canonicalize(&program).unwrap()]);
        let mut request = request(ExecutionId::new(), &program.to_string_lossy(), false, false);
        request.args = args;
        request.timeout_seconds = 300;
        let (outcome, all) = std::thread::scope(|scope| {
            // Never cancelled: the run does not stop the program by itself.
            let run = scope.spawn(|| run(&runner, &request));
            let all = pids(&file, 3);
            assert!(
                !runner
                    .terminals
                    .wait_for_commands(Duration::from_millis(200))
            );
            assert_eq!(runner.terminals.end_commands(), 1);
            (run.join().unwrap(), all)
        });
        assert!(
            matches!(
                outcome,
                CommandOutcome::Finished {
                    timed_out: false,
                    ..
                }
            ),
            "{outcome:?}"
        );
        assert!(runner.terminals.wait_for_commands(Duration::from_secs(5)));
        let deadline = Instant::now() + Duration::from_secs(10);
        while all.iter().any(|&p| running(p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left: Vec<u32> = all.iter().copied().filter(|&p| running(p)).collect();
        assert!(left.is_empty(), "processes {left:?} outlived the command");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A command that has not started its program when the stopping agent
    /// ends what is left never starts it.
    #[test]
    fn a_command_ended_before_its_program_started_never_starts_it() {
        let terminals = Terminals::new(tokio::sync::broadcast::channel(4).0, None);
        let guard = terminals.command_started().unwrap();
        assert_eq!(terminals.end_commands(), 1);
        #[cfg(unix)]
        let command = std::process::Command::new("/bin/sh");
        #[cfg(windows)]
        let command = std::process::Command::new("cmd.exe");
        let result = deckpilot_core::process::run_in(
            command,
            None,
            ProcessLimits::default(),
            None,
            guard.tree(),
        );
        assert!(matches!(result, Err(ProcessError::Spawn(_))), "{result:?}");
        drop(guard);
        assert!(terminals.wait_for_commands(Duration::ZERO));
    }
}
