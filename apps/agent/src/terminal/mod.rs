//! Interactive terminal sessions (IPC protocol 23, `docs/terminal.md`).
//!
//! The agent owns every session: a program it started in a pseudo
//! terminal (`portable-pty`: a PTY on macOS and Linux, a ConPTY on
//! Windows), with the output it keeps and the threads that serve it. A
//! window that shows a session only attaches to it; hiding, closing or
//! reopening the window never stops the program. A session ends when the
//! program exits, when the user stops it (`terminateTerminal`), or when
//! the agent stops.
//!
//! Per session, three threads: the **reader** reads the terminal's output,
//! removes the escape sequences that reach outside a terminal widget
//! ([`filter`]) and keeps the last
//! [`MAX_SCROLLBACK`](deckpilot_ipc::terminal::MAX_SCROLLBACK) bytes ([`scrollback`]);
//! the **writer** writes input, so a program that does not read never
//! blocks a caller; the **waiter** waits for the program's exit, lets the
//! reader take the last output, and records how it ended. Connections are
//! told a session changed (`changes`) and read its output themselves, so a
//! slow or late window misses nothing that is still kept and never holds
//! up the program.
//!
//! What is never kept or logged: input of any kind. Secure input
//! ([`SecureText`]) is zeroized after it is written, and refused while the
//! terminal echoes what is typed (Unix), so a program that would show a
//! password cannot put it into the scrollback. The log names a session's
//! program and how many arguments it got, never the arguments.
//!
//! What runs: a program and its arguments, never a command line. The
//! program is an absolute path or a name on the agent's `PATH`, resolved
//! with the rule of `system.run-command`
//! ([`deckpilot_modules::system::support::program`]); on Windows a batch
//! file is refused, as it would run through `cmd` (choose `cmd.exe` as the
//! program for one). The environment is the agent's minimal one
//! ([`deckpilot_core::process::BASE_ENVIRONMENT`]) with `TERM` and
//! `COLORTERM`, and the entries the start adds, except those that load
//! code into a program or are DeckPilot's own ([`env_refused`]).

mod audit;
mod filter;
pub(crate) mod plugin;
pub(crate) mod policy;
mod scrollback;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deckpilot_core::process::ProcessTree;
use deckpilot_ipc::terminal::{
    MAX_KEPT, MAX_RUNNING, SecureText, TerminalExit, TerminalOrigin, TerminalSession, TerminalSize,
    TerminalStart, reason,
};
use deckpilot_ipc::{AgentEvent, ErrorCode, IpcError};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};

use audit::{AuditLog, Event, Record};

/// A program a workflow run asked consent for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Consent {
    file: PathBuf,
    stamp: Option<(u64, Option<SystemTime>)>,
    allowed: bool,
}

/// A file's size and modification time, when they can be read.
fn file_stamp(file: &Path) -> Option<(u64, Option<SystemTime>)> {
    std::fs::metadata(file)
        .ok()
        .map(|m| (m.len(), m.modified().ok()))
}

/// A workflow command whose program may run ([`Terminals::command_started`]),
/// with the process tree its program runs in.
pub(crate) struct CommandGuard<'a> {
    terminals: &'a Terminals,
    id: u64,
    tree: Arc<dyn ProcessTree>,
}

impl CommandGuard<'_> {
    /// The tree the command's program runs in
    /// (`deckpilot_core::process::run_in`).
    pub(crate) fn tree(&self) -> &dyn ProcessTree {
        &*self.tree
    }
}

impl Drop for CommandGuard<'_> {
    fn drop(&mut self) {
        lock(&self.terminals.commands).running.remove(&self.id);
    }
}

/// The workflow commands whose program may be running, by id, with their
/// process trees.
#[derive(Default)]
struct RunningCommands {
    next: u64,
    running: BTreeMap<u64, Arc<dyn ProcessTree>>,
}

/// A new tree for a workflow command's program: its own process group
/// (Unix), a job object it starts in (Windows).
fn command_tree() -> Arc<dyn ProcessTree> {
    #[cfg(windows)]
    {
        Arc::new(deckpilot_apps::native_windows_job::JobTree::default())
    }
    #[cfg(not(windows))]
    {
        Arc::new(deckpilot_core::process::DefaultTree::default())
    }
}

/// What happened to a workflow's Run Command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandEvent {
    Started,
    Refused,
    Exited,
    TimedOut,
    Cancelled,
    /// The user allowed the program in the run's consent question.
    Consented,
    /// The user did not allow it.
    Declined,
}

/// One audit record of a workflow's Run Command (origin
/// `workflowCommand`): which run and node, the executable, the folder, the
/// outcome — never arguments or output.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CommandAudit<'a> {
    pub(crate) event: CommandEvent,
    pub(crate) workflow: &'a str,
    pub(crate) execution: Option<&'a str>,
    pub(crate) node: &'a str,
    pub(crate) executable: &'a str,
    pub(crate) cwd: Option<&'a str>,
    pub(crate) reason: Option<&'a str>,
    pub(crate) code: Option<i32>,
}

pub use filter::EscapeFilter;
pub use scrollback::Scrollback;

/// Bytes the reader takes from the terminal at once.
const READ_CHUNK: usize = 8 * 1024;
/// Inputs waiting for the writer; more are refused until it caught up.
const INPUT_QUEUE: usize = 64;
/// How long a program may take to end after `SIGHUP` before it is killed.
#[cfg(unix)]
const TERMINATE_GRACE: Duration = Duration::from_secs(2);
/// How often what a program left in its group is killed once it exited,
/// and how far apart (Unix, [`end_group`]).
#[cfg(unix)]
const GROUP_KILLS: usize = 3;
#[cfg(unix)]
const GROUP_KILL_INTERVAL: Duration = Duration::from_millis(10);
/// How long the waiter lets the reader take the last output.
const DRAIN: Duration = Duration::from_secs(2);

/// Ctrl+C as the terminal reads it.
const ETX: u8 = 0x03;

/// Where Windows PowerShell looks for modules; a session keeps it from the
/// agent's environment (Windows).
const POWERSHELL_MODULE_PATH: &str = "PSModulePath";

/// Echo states (`Session::echo`).
const ECHO_UNKNOWN: u8 = 0;
const ECHO_OFF: u8 = 1;
const ECHO_ON: u8 = 2;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn refused(code: ErrorCode, why: &str, message: impl Into<String>) -> IpcError {
    IpcError::new(code, message).with_reason(why)
}

fn not_found(id: u64) -> IpcError {
    refused(
        ErrorCode::NotFound,
        reason::NOT_FOUND,
        format!("no terminal session {id}"),
    )
}

/// Environment names a start may not set: the known ones that load code
/// into a program, the dynamic loader's (`LD_*`, `DYLD_*`) and .NET's
/// (profilers and runtime settings: `COR_ENABLE_PROFILING`,
/// `COR_PROFILER*`, `CORECLR_*`, `COMPLUS_*`, and `DOTNET_*`, which since
/// .NET 5 sets every `COMPlus_` setting too, such as `DOTNET_AltJitName`
/// or `DOTNET_JitPath`, besides `DOTNET_STARTUP_HOOKS` and
/// `DOTNET_ADDITIONAL_DEPS`; Windows PowerShell and PowerShell are .NET
/// programs), and DeckPilot's own (`DECKPILOT_*`), in any case. Of
/// `DOTNET_*`, only the names of the `dotnet` tool itself that load no
/// code may be set ([`DOTNET_ALLOWED`]). The user may set anything else
/// for a program they chose.
pub fn env_refused(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("DOTNET_") {
        return !DOTNET_ALLOWED.iter().any(|allowed| {
            allowed
                .strip_suffix('*')
                .map_or(upper == *allowed, |prefix| upper.starts_with(prefix))
        });
    }
    [
        "LD_",
        "DYLD_",
        "COR_ENABLE_PROFILING",
        "COR_PROFILER",
        "CORECLR_",
        "COMPLUS_",
        "DECKPILOT_",
    ]
    .iter()
    .any(|prefix| upper.starts_with(prefix))
}

/// The `DOTNET_*` names a start may set (upper case; `*` ends a prefix):
/// where the `dotnet` tool finds the runtime, and the tool's own
/// messages and telemetry. None of them is a runtime (`COMPlus_`)
/// setting.
const DOTNET_ALLOWED: &[&str] = &[
    "DOTNET_ROOT",
    "DOTNET_ROOT_*",
    "DOTNET_CLI_*",
    "DOTNET_NOLOGO",
    "DOTNET_ENVIRONMENT",
    "DOTNET_SKIP_FIRST_TIME_EXPERIENCE",
];

/// What the writer thread writes.
enum Input {
    Bytes(Vec<u8>),
    Secret(zeroize::Zeroizing<Vec<u8>>),
}

/// One session.
struct Session {
    info: Mutex<TerminalSession>,
    /// Signalled when the exit is recorded in `info` ([`Terminals::wait_exit`]).
    exited: Condvar,
    output: Mutex<Scrollback>,
    /// [`ECHO_UNKNOWN`], [`ECHO_OFF`] or [`ECHO_ON`], as last read.
    echo: AtomicU8,
    input: Mutex<Option<std::sync::mpsc::SyncSender<Input>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pid: Option<u32>,
    /// The program's process group (Unix), while the agent may signal it:
    /// taken before the program is reaped, as its zombie keeps the group's
    /// id from being reused only until then.
    #[cfg(unix)]
    group: Mutex<Option<rustix::process::Pid>>,
    /// The program's job (Windows): what it started ends with the session,
    /// also when the agent crashes.
    #[cfg(windows)]
    job: Mutex<Option<deckpilot_apps::native_windows_job::KillOnCloseJob>>,
    /// The user or the agent asked it to stop.
    terminated: AtomicBool,
    /// A `terminal.run` action started it ([`ActionLauncher`]): a run
    /// that waits for it and is over stops it. Not an Interactive
    /// Terminal step's session, which is the user's.
    action_run: AtomicBool,
    /// Set once the exit is recorded: the reader keeps nothing after it.
    ended: AtomicBool,
    reader_done: (Mutex<bool>, Condvar),
}

impl Session {
    fn snapshot(&self) -> TerminalSession {
        lock(&self.info).clone()
    }

    fn running(&self) -> bool {
        !self.ended.load(Ordering::SeqCst)
    }

    /// Whether the terminal echoes what is typed now; `None` where that
    /// cannot be told.
    #[cfg_attr(not(unix), allow(clippy::unused_self))]
    fn read_echo(&self) -> Option<bool> {
        #[cfg(unix)]
        {
            let master = lock(&self.master);
            let termios = master.as_ref()?.get_termios()?;
            let echo = termios
                .local_flags
                .contains(nix::sys::termios::LocalFlags::ECHO);
            self.echo
                .store(if echo { ECHO_ON } else { ECHO_OFF }, Ordering::SeqCst);
            Some(echo)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn echo(&self) -> Option<bool> {
        match self.echo.load(Ordering::SeqCst) {
            ECHO_ON => Some(true),
            ECHO_OFF => Some(false),
            _ => None,
        }
    }

    fn send(&self, input: Input) -> Result<(), IpcError> {
        let id = lock(&self.info).id;
        let sender = lock(&self.input);
        let Some(sender) = sender.as_ref().filter(|_| self.running()) else {
            return Err(refused(
                ErrorCode::Failed,
                reason::ENDED,
                format!("terminal session {id} has ended"),
            ));
        };
        sender.try_send(input).map_err(|error| match error {
            std::sync::mpsc::TrySendError::Full(_) => IpcError::new(
                ErrorCode::Failed,
                format!("terminal session {id} is not reading its input; try again"),
            ),
            std::sync::mpsc::TrySendError::Disconnected(_) => refused(
                ErrorCode::Failed,
                reason::ENDED,
                format!("terminal session {id} has ended"),
            ),
        })
    }

    /// Asks the program and its process group to end: `SIGHUP`, then
    /// `SIGKILL` after `TERMINATE_GRACE` (Unix); its job object, or else
    /// its process tree, ended (Windows).
    fn terminate(self: &Arc<Self>) {
        self.terminated.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        {
            if self.pid.is_some() {
                use rustix::process::{Signal, kill_process_group};
                // Signalled only while the group is still the program's;
                // once it is reaped, `end_group` has ended the group.
                if let Some(group) = *lock(&self.group) {
                    let _ = kill_process_group(group, Signal::HUP);
                    let session = self.clone();
                    std::thread::spawn(move || {
                        let deadline = Instant::now() + TERMINATE_GRACE;
                        while session.running() && Instant::now() < deadline {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        if let Some(group) = *lock(&session.group) {
                            let _ = kill_process_group(group, Signal::KILL);
                        }
                    });
                }
                return;
            }
        }
        #[cfg(windows)]
        {
            if let Some(job) = lock(&self.job).as_ref() {
                job.terminate();
            } else if let Some(pid) = self.pid {
                let system = std::env::var_os("SystemRoot")
                    .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
                let _ = std::process::Command::new(system.join(r"System32\taskkill.exe"))
                    .args(["/T", "/F", "/PID", &pid.to_string()])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
        let _ = lock(&self.killer).kill();
    }

    fn mark_reader_done(&self) {
        let (done, changed) = &self.reader_done;
        *lock(done) = true;
        changed.notify_all();
    }

    fn wait_reader(&self, timeout: Duration) -> bool {
        let (done, changed) = &self.reader_done;
        let guard = lock(done);
        let (guard, _) = changed
            .wait_timeout_while(guard, timeout, |done| !*done)
            .unwrap_or_else(PoisonError::into_inner);
        *guard
    }
}

/// Who stops a session (what the log says; the exit is `terminated`
/// either way).
#[derive(Debug, Clone, Copy)]
enum StoppedBy {
    User,
    DeckPilot,
}

/// Every session of the agent.
pub(crate) struct Terminals {
    sessions: Mutex<BTreeMap<u64, Arc<Session>>>,
    next: Mutex<u64>,
    /// A session's id when it has new output or ended.
    changes: broadcast::Sender<u64>,
    /// `terminalsChanged`.
    events: broadcast::Sender<AgentEvent>,
    stopping: AtomicBool,
    /// The executables the user allowed on this computer
    /// ([`policy`]); empty until the configuration is read.
    allowed: Mutex<Vec<PathBuf>>,
    /// Consent questions of workflow runs, by (execution, node).
    consents: Mutex<BTreeMap<(String, String), Consent>>,
    /// Workflow commands (Run Command) whose program may be running: the
    /// agent waits for them when it stops and then ends what is left, so
    /// none outlives it.
    commands: Mutex<RunningCommands>,
    audit: AuditLog,
}

impl std::fmt::Debug for Terminals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terminals")
            .field("sessions", &lock(&self.sessions).len())
            .finish_non_exhaustive()
    }
}

/// What `attachTerminal` answers.
pub(crate) struct Attached {
    pub session: TerminalSession,
    pub start: u64,
    pub end: u64,
}

/// What a connection reads of a session.
pub(crate) enum ReadOutcome {
    Output {
        offset: u64,
        data: Vec<u8>,
        echo: Option<bool>,
    },
    /// Nothing more to read; the exit when it ended.
    Caught(Option<TerminalExit>),
    /// The session was closed.
    Gone,
}

impl Terminals {
    /// The sessions of an agent whose audit log is in `log_dir` (none:
    /// no audit log, tests of the service alone).
    pub(crate) fn new(events: broadcast::Sender<AgentEvent>, log_dir: Option<PathBuf>) -> Self {
        // A session's program inherits whether Ctrl+C is ignored, and an
        // agent the app started in a new process group ignores it: cleared
        // once, before any session starts (Windows, while sessions run
        // there: `WINDOWS_SESSIONS`).
        #[cfg(windows)]
        if deckpilot_modules::terminal::WINDOWS_SESSIONS
            && !deckpilot_apps::native_windows::pass_ctrl_c_to_children()
        {
            warn!("Ctrl+C may not reach the programs of terminal sessions");
        }
        Self {
            sessions: Mutex::new(BTreeMap::new()),
            next: Mutex::new(1),
            changes: broadcast::channel(1024).0,
            events,
            stopping: AtomicBool::new(false),
            allowed: Mutex::new(Vec::new()),
            consents: Mutex::new(BTreeMap::new()),
            commands: Mutex::new(RunningCommands::default()),
            audit: AuditLog::new(log_dir),
        }
    }

    /// The executables the user allowed (the `terminal` module's
    /// `executableAllowList`), read with the configuration.
    pub(crate) fn set_allowed(&self, allowed: Vec<PathBuf>) {
        *lock(&self.allowed) = allowed;
    }

    /// The executables allowed now (terminal sessions and workflow
    /// commands share them).
    pub(crate) fn allowed(&self) -> Vec<PathBuf> {
        lock(&self.allowed).clone()
    }

    /// Adds `executable` (the file the user consented to) to the allowed
    /// ones; `false` when it was there.
    pub(crate) fn allow(&self, executable: PathBuf) -> bool {
        let mut allowed = lock(&self.allowed);
        if allowed.contains(&executable) {
            return false;
        }
        allowed.push(executable);
        true
    }

    /// Records a workflow's Run Command in the audit log.
    pub(crate) fn audit_command(&self, audit: &CommandAudit<'_>) {
        let event = match audit.event {
            CommandEvent::Started => Event::Started,
            CommandEvent::Refused => Event::Refused,
            CommandEvent::Exited => Event::Exited,
            CommandEvent::TimedOut => Event::TimedOut,
            CommandEvent::Cancelled => Event::Cancelled,
            CommandEvent::Consented => Event::Consented,
            CommandEvent::Declined => Event::Declined,
        };
        self.audit.record(
            event,
            &Record {
                origin_name: Some("workflowCommand"),
                workflow: Some(audit.workflow),
                execution: audit.execution,
                node: Some(audit.node),
                executable: Some(audit.executable),
                cwd: audit.cwd,
                started_at: (audit.event == CommandEvent::Started).then(now_ms),
                reason: audit.reason,
                code: audit.code,
                ..Record::default()
            },
        );
    }

    /// The program a run's consent question showed, with its size and
    /// modification time then (the user allows exactly that file).
    pub(crate) fn show_for_consent(&self, run: (String, String), file: PathBuf) {
        let stamp = file_stamp(&file);
        lock(&self.consents).insert(
            run,
            Consent {
                file,
                stamp,
                allowed: false,
            },
        );
    }

    /// The user answered the consent question of `run` about `file` (what
    /// the question showed).
    pub(crate) fn answer_consent(&self, run: (String, String), file: PathBuf, allowed: bool) {
        let mut consents = lock(&self.consents);
        match consents.get_mut(&run) {
            Some(shown) if shown.file == file => shown.allowed = allowed,
            // Shown before a restart: only the path is known.
            _ => {
                let stamp = file_stamp(&file);
                consents.insert(
                    run,
                    Consent {
                        file,
                        stamp,
                        allowed,
                    },
                );
            }
        }
    }

    /// A workflow command about to start its program, counted (with the
    /// tree its program will run in) until the guard drops; `None` when
    /// the agent is stopping (nothing starts then). Take it before checking
    /// the run's cancellation, so a stop that cancels runs either sees it
    /// counted or the command sees the cancellation: `stopping` is read
    /// under the lock that [`Self::wait_for_commands`] and
    /// [`Self::end_commands`] take after it was set.
    pub(crate) fn command_started(&self) -> Option<CommandGuard<'_>> {
        let mut commands = lock(&self.commands);
        let id = commands.next;
        commands.next += 1;
        let tree = command_tree();
        commands.running.insert(id, tree.clone());
        let stopping = self.stopping.load(Ordering::SeqCst);
        drop(commands);
        let guard = CommandGuard {
            terminals: self,
            id,
            tree,
        };
        (!stopping).then_some(guard)
    }

    /// Waits (at most `wait`) until no workflow command runs a program;
    /// whether none does.
    pub(crate) fn wait_for_commands(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        while !lock(&self.commands).running.is_empty() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// Ends, at once, every process of the workflow commands still running
    /// (what outlived the stop wait): each program's process group
    /// (`SIGKILL`) or job. Only their own trees are reached, never another
    /// process, and a command whose program has not started yet never
    /// starts it. How many commands were ended.
    pub(crate) fn end_commands(&self) -> usize {
        let trees: Vec<Arc<dyn ProcessTree>> =
            lock(&self.commands).running.values().cloned().collect();
        for tree in &trees {
            tree.end(true);
        }
        trees.len()
    }

    /// Forgets the consent questions of a run that ended.
    pub(crate) fn forget_consents(&self, execution: &str) {
        lock(&self.consents).retain(|(run, _), _| run != execution);
    }

    /// Whether the user allowed `file`, as it is now, for `run` (the
    /// answer is used once): the same file, unchanged since it was shown.
    pub(crate) fn take_consent(&self, run: &(String, String), file: &Path) -> bool {
        lock(&self.consents)
            .remove(run)
            .is_some_and(|c| c.allowed && c.file == file && c.stamp == file_stamp(file))
    }

    /// Which file `program` is, and whether it may run
    /// (`resolveTerminalProgram`).
    pub(crate) fn resolve(
        &self,
        program: &str,
    ) -> Result<deckpilot_ipc::terminal::TerminalProgram, IpcError> {
        let allowed = lock(&self.allowed).clone();
        Ok(match policy::judge(program, &allowed)? {
            policy::Verdict::Allowed(path) => deckpilot_ipc::terminal::TerminalProgram {
                path: std::fs::canonicalize(&path)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .into_owned(),
                allowed: true,
                denied: None,
            },
            policy::Verdict::NotAllowed(path) => deckpilot_ipc::terminal::TerminalProgram {
                path: path.to_string_lossy().into_owned(),
                allowed: false,
                denied: None,
            },
            policy::Verdict::Denied(path, why) => deckpilot_ipc::terminal::TerminalProgram {
                path: path.to_string_lossy().into_owned(),
                allowed: false,
                denied: Some(why.to_owned()),
            },
        })
    }

    /// The program of a start, as the policy allows it.
    fn permitted(&self, program: &str) -> Result<PathBuf, IpcError> {
        let allowed = lock(&self.allowed).clone();
        match policy::judge(program, &allowed)? {
            policy::Verdict::Allowed(path) => Ok(path),
            policy::Verdict::NotAllowed(file) => Err(refused(
                ErrorCode::Failed,
                reason::NOT_ALLOWED,
                format!(
                    "{} is not an allowed executable; allow it in Settings → Modules → Terminal \
                     first",
                    file.display()
                ),
            )),
            policy::Verdict::Denied(file, why) => Err(refused(
                ErrorCode::Failed,
                reason::DENIED,
                format!("{}: {why}", file.display()),
            )),
        }
    }

    /// Tells a connection which sessions changed.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<u64> {
        self.changes.subscribe()
    }

    fn session(&self, id: u64) -> Result<Arc<Session>, IpcError> {
        lock(&self.sessions)
            .get(&id)
            .cloned()
            .ok_or_else(|| not_found(id))
    }

    /// Every session, oldest first.
    pub(crate) fn list(&self) -> Vec<TerminalSession> {
        lock(&self.sessions)
            .values()
            .map(|session| session.snapshot())
            .collect()
    }

    fn announce(&self) {
        let _ = self.events.send(AgentEvent::TerminalsChanged {
            sessions: self.list(),
        });
    }

    /// Starts `start` in a new session.
    pub(crate) fn start(
        self: &Arc<Self>,
        start: &TerminalStart,
        origin: TerminalOrigin,
    ) -> Result<TerminalSession, IpcError> {
        let started = self.start_checked(start, origin);
        match &started {
            Ok(session) => self.audit.record(
                Event::Started,
                &Record {
                    session: Some(session.id),
                    origin: Some(origin),
                    executable: Some(&session.program),
                    cwd: Some(&session.cwd),
                    started_at: Some(session.started_at),
                    ..Record::default()
                },
            ),
            Err(error) => self.audit.record(
                Event::Refused,
                &Record {
                    origin: Some(origin),
                    executable: Some(&start.program),
                    cwd: start.cwd.as_deref(),
                    reason: Some(error.reason.as_deref().unwrap_or("terminal.invalid")),
                    ..Record::default()
                },
            ),
        }
        started
    }

    fn start_checked(
        self: &Arc<Self>,
        start: &TerminalStart,
        origin: TerminalOrigin,
    ) -> Result<TerminalSession, IpcError> {
        // Off on Windows until the owner's checks on a physical Windows 11
        // computer have passed (`WINDOWS_SESSIONS`, docs/terminal.md): the
        // ConPTY path stays compiled and tested in CI, and nothing starts.
        if cfg!(windows) && !deckpilot_modules::terminal::WINDOWS_SESSIONS {
            return Err(refused(
                ErrorCode::Unsupported,
                reason::UNAVAILABLE,
                "terminal sessions are not available on Windows yet",
            ));
        }
        start
            .validate()
            .map_err(|message| IpcError::new(ErrorCode::InvalidRequest, message))?;
        if self.stopping.load(Ordering::SeqCst) {
            return Err(IpcError::new(ErrorCode::Failed, "the agent is stopping"));
        }
        let program = self.permitted(&start.program)?;
        let cwd = working_folder(start.cwd.as_deref())?;
        if let Some(name) = start.env.keys().find(|name| env_refused(name)) {
            return Err(refused(
                ErrorCode::InvalidRequest,
                reason::INVALID_ENV,
                format!("the environment entry `{name}` is not set for a terminal session"),
            ));
        }
        {
            let mut sessions = lock(&self.sessions);
            let running = sessions.values().filter(|s| s.running()).count();
            if running >= MAX_RUNNING {
                return Err(refused(
                    ErrorCode::Failed,
                    reason::LIMIT,
                    format!("{MAX_RUNNING} terminal sessions are running; stop one first"),
                ));
            }
            // Room for one more: forget the oldest ended sessions.
            while sessions.len() >= MAX_KEPT {
                let Some(oldest) = sessions
                    .iter()
                    .find(|(_, s)| !s.running())
                    .map(|(id, _)| *id)
                else {
                    break;
                };
                sessions.remove(&oldest);
            }
        }
        let id = {
            let mut next = lock(&self.next);
            let id = *next;
            *next += 1;
            id
        };
        let title = start.title.clone().unwrap_or_else(|| {
            program.file_name().map_or_else(
                || start.program.clone(),
                |n| n.to_string_lossy().into_owned(),
            )
        });
        let info = TerminalSession {
            id,
            title,
            program: program.to_string_lossy().into_owned(),
            args: start.args.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            origin,
            started_at: now_ms(),
            size: start.size,
            exit: None,
        };
        let session = self.spawn(info, &program, &cwd, start)?;
        lock(&self.sessions).insert(id, session.clone());
        info!(
            session = id,
            program = %program.display(),
            arguments = start.args.len(),
            ?origin,
            "terminal session started"
        );
        self.announce();
        Ok(session.snapshot())
    }

    fn spawn(
        self: &Arc<Self>,
        info: TerminalSession,
        program: &Path,
        cwd: &Path,
        start: &TerminalStart,
    ) -> Result<Arc<Session>, IpcError> {
        let failed = |what: &str, error: &dyn std::fmt::Display| {
            refused(
                ErrorCode::Failed,
                reason::SPAWN_FAILED,
                format!("{what}: {error}"),
            )
        };
        let pair = portable_pty::native_pty_system()
            .openpty(pty_size(start.size))
            .map_err(|e| failed("the terminal could not be opened", &e))?;
        let command = session_command(program, cwd, start);
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| failed("the program could not be started", &e))?;
        // The program holds the terminal now; without this copy the
        // reader sees the end when the program (and what it started) has
        // closed it.
        drop(pair.slave);
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| failed("the terminal could not be read", &e));
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| failed("the terminal could not be written", &e));
        let (reader, writer) = match (reader, writer) {
            (Ok(reader), Ok(writer)) => (reader, writer),
            (Err(error), _) | (_, Err(error)) => {
                let _ = child.kill();
                return Err(error);
            }
        };
        let (input, inputs) = std::sync::mpsc::sync_channel(INPUT_QUEUE);
        let session = Arc::new(Session {
            info: Mutex::new(info),
            exited: Condvar::new(),
            output: Mutex::new(Scrollback::default()),
            echo: AtomicU8::new(ECHO_UNKNOWN),
            input: Mutex::new(Some(input)),
            master: Mutex::new(Some(pair.master)),
            killer: Mutex::new(child.clone_killer()),
            pid: child.process_id(),
            #[cfg(unix)]
            group: Mutex::new(
                child
                    .process_id()
                    .and_then(|pid| i32::try_from(pid).ok())
                    .and_then(rustix::process::Pid::from_raw),
            ),
            #[cfg(windows)]
            job: Mutex::new(child.process_id().and_then(|pid| {
                deckpilot_apps::native_windows_job::KillOnCloseJob::for_process(pid)
                    .inspect_err(|error| warn!(%error, "a terminal session has no job object"))
                    .ok()
            })),
            terminated: AtomicBool::new(false),
            action_run: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            reader_done: (Mutex::new(false), Condvar::new()),
        });
        let id = lock(&session.info).id;
        std::thread::Builder::new()
            .name(format!("terminal-{id}-writer"))
            .spawn(move || write_inputs(writer, &inputs))
            .map_err(|e| failed("a thread could not be started", &e))?;
        {
            let session = session.clone();
            let changes = self.changes.clone();
            std::thread::Builder::new()
                .name(format!("terminal-{id}-reader"))
                .spawn(move || read_output(&session, reader, &changes))
                .map_err(|e| failed("a thread could not be started", &e))?;
        }
        self.spawn_waiter(&session, id, child)?;
        Ok(session)
    }

    /// The waiter thread: waits for the program's exit and records it.
    fn spawn_waiter(
        self: &Arc<Self>,
        session: &Arc<Session>,
        id: u64,
        mut child: Box<dyn portable_pty::Child + Send + Sync>,
    ) -> Result<(), IpcError> {
        let session = session.clone();
        let terminals = Arc::downgrade(self);
        std::thread::Builder::new()
            .name(format!("terminal-{id}-waiter"))
            .spawn(move || {
                #[cfg(unix)]
                end_group(&session);
                let status = child.wait();
                let exit = finish(&session, status);
                if let Some(terminals) = terminals.upgrade() {
                    terminals.audit_exit(&session, &exit);
                    info!(
                        session = id,
                        code = exit.code,
                        signal = exit.signal.as_deref(),
                        terminated = exit.terminated,
                        "terminal session ended"
                    );
                    let _ = terminals.changes.send(id);
                    terminals.announce();
                }
            })
            .map(|_| ())
            .map_err(|e| {
                refused(
                    ErrorCode::Failed,
                    reason::SPAWN_FAILED,
                    format!("a thread could not be started: {e}"),
                )
            })
    }

    /// The session and the output it keeps, for `attachTerminal`.
    pub(crate) fn attach(&self, id: u64) -> Result<Attached, IpcError> {
        let session = self.session(id)?;
        let output = lock(&session.output);
        Ok(Attached {
            session: session.snapshot(),
            start: output.start(),
            end: output.end(),
        })
    }

    /// At most `max` bytes of `id`'s output from `from`.
    pub(crate) fn read(&self, id: u64, from: u64, max: usize) -> ReadOutcome {
        let Ok(session) = self.session(id) else {
            return ReadOutcome::Gone;
        };
        // The exit is taken before the output: a session that ended after
        // this read still has its last output read first.
        let exit = lock(&session.info).exit.clone();
        let (offset, data) = lock(&session.output).read(from, max);
        if data.is_empty() {
            ReadOutcome::Caught(exit)
        } else {
            ReadOutcome::Output {
                offset,
                data,
                echo: session.echo(),
            }
        }
    }

    /// Waits up to `timeout` for session `id` to end: its exit, or `None`
    /// while it still runs. For a caller that follows a program to its end
    /// off the service task (a session's key feedback,
    /// [`crate::effects::follow_session`]); the app learns of exits from
    /// `terminal` messages instead.
    pub(crate) fn wait_exit(
        &self,
        id: u64,
        timeout: Duration,
    ) -> Result<Option<TerminalExit>, IpcError> {
        let session = self.session(id)?;
        let info = lock(&session.info);
        let (info, _) = session
            .exited
            .wait_timeout_while(info, timeout, |info| info.exit.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        Ok(info.exit.clone())
    }

    pub(crate) fn input(&self, id: u64, data: &str) -> Result<(), IpcError> {
        self.session(id)?
            .send(Input::Bytes(data.as_bytes().to_vec()))
    }

    /// Writes a secret, refused while the terminal echoes (Unix).
    pub(crate) fn secure_input(&self, id: u64, data: &SecureText) -> Result<(), IpcError> {
        let session = self.session(id)?;
        if !session.running() {
            return Err(refused(
                ErrorCode::Failed,
                reason::ENDED,
                format!("terminal session {id} has ended"),
            ));
        }
        match session.read_echo() {
            Some(false) => {}
            Some(true) => {
                return Err(refused(
                    ErrorCode::Failed,
                    reason::ECHO_ON,
                    "the program shows what is typed now, so secure input would be displayed; \
                     wait for its password prompt",
                ));
            }
            None => {
                return Err(refused(
                    ErrorCode::Failed,
                    reason::ECHO_UNKNOWN,
                    "this system cannot tell whether the program would show what is typed, so \
                     secure input is not available; type into the terminal instead",
                ));
            }
        }
        session.send(Input::Secret(zeroize::Zeroizing::new(
            data.expose().as_bytes().to_vec(),
        )))
    }

    pub(crate) fn resize(&self, id: u64, size: TerminalSize) -> Result<(), IpcError> {
        let session = self.session(id)?;
        if !session.running() {
            return Ok(());
        }
        if let Some(master) = lock(&session.master).as_ref() {
            master
                .resize(pty_size(size))
                .map_err(|e| IpcError::new(ErrorCode::Failed, format!("resizing failed: {e}")))?;
        }
        lock(&session.info).size = size;
        Ok(())
    }

    pub(crate) fn interrupt(&self, id: u64) -> Result<(), IpcError> {
        let session = self.session(id)?;
        session.send(Input::Bytes(vec![ETX]))?;
        self.audit_session(Event::Interrupted, &session);
        Ok(())
    }

    fn audit_exit(&self, session: &Session, exit: &TerminalExit) {
        let info = session.snapshot();
        self.audit.record(
            Event::Exited,
            &Record {
                session: Some(info.id),
                origin: Some(info.origin),
                executable: Some(&info.program),
                cwd: Some(&info.cwd),
                started_at: Some(info.started_at),
                exit: Some(exit),
                ..Record::default()
            },
        );
    }

    fn audit_session(&self, event: Event, session: &Session) {
        let info = session.snapshot();
        self.audit.record(
            event,
            &Record {
                session: Some(info.id),
                origin: Some(info.origin),
                executable: Some(&info.program),
                cwd: Some(&info.cwd),
                started_at: Some(info.started_at),
                ..Record::default()
            },
        );
    }

    /// Whether a `terminal.run` action started session `id`.
    pub(crate) fn is_action_run(&self, id: u64) -> bool {
        self.session(id)
            .is_ok_and(|session| session.action_run.load(Ordering::SeqCst))
    }

    /// The user stops session `id` (Terminals › Stop).
    pub(crate) fn terminate(&self, id: u64) -> Result<(), IpcError> {
        self.stop(id, StoppedBy::User)
    }

    /// DeckPilot stops session `id`: the run that waited for it was
    /// cancelled, expired or could not be kept, so nobody waits for it.
    pub(crate) fn stop_for_run(&self, id: u64) -> Result<(), IpcError> {
        self.stop(id, StoppedBy::DeckPilot)
    }

    fn stop(&self, id: u64, by: StoppedBy) -> Result<(), IpcError> {
        let session = self.session(id)?;
        if session.running() {
            match by {
                StoppedBy::User => info!(session = id, "terminal session stopped by the user"),
                StoppedBy::DeckPilot => info!(
                    session = id,
                    "terminal session stopped by DeckPilot: nobody waits for it any more"
                ),
            }
            self.audit_session(Event::Terminated, &session);
            session.terminate();
        }
        Ok(())
    }

    /// Forgets an ended session and its output.
    pub(crate) fn close(&self, id: u64) -> Result<(), IpcError> {
        {
            let mut sessions = lock(&self.sessions);
            let session = sessions.get(&id).ok_or_else(|| not_found(id))?;
            if session.running() {
                return Err(refused(
                    ErrorCode::Failed,
                    reason::RUNNING,
                    format!("terminal session {id} is still running; stop it first"),
                ));
            }
            sessions.remove(&id);
        }
        let _ = self.changes.send(id);
        self.announce();
        Ok(())
    }

    /// Ends every session (the agent stops) and waits a little for them.
    pub(crate) fn shutdown(&self, wait: Duration) {
        self.stopping.store(true, Ordering::SeqCst);
        let running: Vec<Arc<Session>> = lock(&self.sessions)
            .values()
            .filter(|s| s.running())
            .cloned()
            .collect();
        if running.is_empty() {
            return;
        }
        info!(sessions = running.len(), "ending terminal sessions");
        for session in &running {
            session.terminate();
        }
        let deadline = Instant::now() + wait;
        while running.iter().any(|s| s.running()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Starts the sessions of `terminal.run` actions (keys, workflows), and
/// shows a session's state on the key that started it when the action asks
/// (`keyFeedback`, [`crate::effects::follow_session`]).
#[derive(Debug)]
pub(crate) struct ActionLauncher {
    pub(crate) terminals: Arc<Terminals>,
    pub(crate) effects: crate::effects::KeyEffectsHandle,
}

impl deckpilot_core::terminal::TerminalLauncher for ActionLauncher {
    fn start(
        &self,
        run: &deckpilot_core::terminal::TerminalRun,
    ) -> Result<u64, (&'static str, String)> {
        let start = TerminalStart {
            program: run.program.to_string_lossy().into_owned(),
            args: run.args.clone(),
            cwd: run.cwd.as_ref().map(|c| c.to_string_lossy().into_owned()),
            env: BTreeMap::new(),
            size: TerminalSize::default(),
            title: run.title.clone(),
        };
        let session = self
            .terminals
            .start(&start, TerminalOrigin::Action)
            .map(|session| session.id)
            .map_err(|error| (deckpilot_core::terminal::codes::START_FAILED, error.message))?;
        if let Ok(started) = self.terminals.session(session) {
            started.action_run.store(true, Ordering::SeqCst);
        }
        if let Some(feedback) = &run.feedback {
            crate::effects::follow_session(
                &self.effects,
                Arc::downgrade(&self.terminals),
                session,
                feedback,
            );
        }
        Ok(session)
    }
}

/// The program, its arguments and folder, and the session's environment:
/// the agent's minimal one, the terminal's type, then the start's entries.
fn session_command(program: &Path, cwd: &Path, start: &TerminalStart) -> CommandBuilder {
    let mut command = CommandBuilder::new(program.as_os_str());
    command.args(&start.args);
    command.cwd(cwd.as_os_str());
    command.env_clear();
    for name in deckpilot_core::process::BASE_ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // Windows PowerShell finds its own modules through `PSModulePath`:
    // without it the first cmdlet a session runs waits 10 to 40 s for
    // the module search, and Ctrl+C does nothing until that ends.
    if cfg!(windows)
        && let Some(value) = std::env::var_os(POWERSHELL_MODULE_PATH)
    {
        command.env(POWERSHELL_MODULE_PATH, value);
    }
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    for (name, value) in &start.env {
        command.env(name, value);
    }
    command
}

fn pty_size(size: TerminalSize) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// `cwd`, an existing absolute folder, or the user's home folder.
pub(crate) fn working_folder(cwd: Option<&str>) -> Result<PathBuf, IpcError> {
    let Some(cwd) = cwd.filter(|c| !c.trim().is_empty()) else {
        return Ok(std::env::home_dir().unwrap_or_else(std::env::temp_dir));
    };
    let path = Path::new(cwd);
    if path.is_absolute() && path.is_dir() {
        Ok(path.to_path_buf())
    } else {
        Err(refused(
            ErrorCode::InvalidRequest,
            reason::INVALID_CWD,
            format!("the working folder {cwd} is not an existing absolute folder"),
        ))
    }
}

fn write_inputs(mut writer: Box<dyn Write + Send>, inputs: &std::sync::mpsc::Receiver<Input>) {
    // Ends when the session drops its sender (the program ended).
    while let Ok(input) = inputs.recv() {
        let written = match &input {
            Input::Bytes(bytes) => writer.write_all(bytes),
            Input::Secret(secret) => writer.write_all(secret),
        };
        // A secret is zeroized here, when `input` is dropped.
        drop(input);
        if written.and_then(|()| writer.flush()).is_err() {
            break;
        }
    }
}

fn read_output(
    session: &Session,
    mut reader: Box<dyn Read + Send>,
    changes: &broadcast::Sender<u64>,
) {
    let id = lock(&session.info).id;
    let mut filter = EscapeFilter::new();
    let mut buffer = vec![0u8; READ_CHUNK];
    let mut filtered = Vec::with_capacity(READ_CHUNK);
    // ConPTY asks where the cursor is before it shows anything, and waits
    // for the answer (portable-pty creates it with
    // `PSEUDOCONSOLE_INHERIT_CURSOR`); nothing else may answer for it.
    let mut cursor_query = CursorQuery::new(cfg!(windows));
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if session.ended.load(Ordering::SeqCst) {
                    break;
                }
                let (raw, asked) = cursor_query.take(&buffer[..read]);
                if asked {
                    // The top left corner: a new console starts there.
                    let _ = session.send(Input::Bytes(CURSOR_AT_ORIGIN.to_vec()));
                }
                let raw = raw.as_ref();
                filtered.clear();
                filter.filter(raw, &mut filtered);
                session.read_echo();
                if !filtered.is_empty() {
                    lock(&session.output).append(&filtered);
                    let _ = changes.send(id);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            // EIO when the program's side closed (Linux), or the terminal
            // was closed.
            Err(error) => {
                debug!(session = id, %error, "terminal output ended");
                break;
            }
        }
    }
    // What was held back as the possible start of the query, unless the
    // session has ended (nothing is kept after that).
    let rest = std::mem::take(&mut cursor_query.held);
    if !rest.is_empty() && !session.ended.load(Ordering::SeqCst) {
        filtered.clear();
        filter.filter(&rest, &mut filtered);
        lock(&session.output).append(&filtered);
        let _ = changes.send(id);
    }
    session.mark_reader_done();
}

/// Closing a pseudo console that takes longer than this is logged.
const CLOSE_SLOW: Duration = Duration::from_secs(5);

/// The cursor position report ConPTY waits for: row 1, column 1.
const CURSOR_AT_ORIGIN: &[u8] = b"\x1b[1;1R";
/// The cursor position query (`CSI 6 n`, DSR).
const CURSOR_QUERY: &[u8] = b"\x1b[6n";

/// The console host's query is looked for only in this much output:
/// ConPTY sends it before anything else, so a query a program prints later
/// is never answered by the agent.
const CURSOR_QUERY_WITHIN: usize = 256;

/// Takes the console host's first cursor position query out of a session's
/// output, also when it arrives split across reads. Answered by the agent,
/// the query is not passed on: a terminal widget that later replays the
/// output would answer it again, into the program.
struct CursorQuery {
    armed: bool,
    /// The end of the last read that may begin the query (at most three
    /// bytes), held back until the next read says whether it does.
    held: Vec<u8>,
    seen: usize,
}

impl CursorQuery {
    fn new(armed: bool) -> Self {
        Self {
            armed,
            held: Vec::new(),
            seen: 0,
        }
    }

    /// The output to pass on, and whether the query was in it (to be
    /// answered once).
    fn take<'a>(&mut self, read: &'a [u8]) -> (std::borrow::Cow<'a, [u8]>, bool) {
        use std::borrow::Cow;
        if !self.armed {
            return (Cow::Borrowed(read), false);
        }
        let mut data = std::mem::take(&mut self.held);
        data.extend_from_slice(read);
        self.seen += read.len();
        if let Some(at) = data
            .windows(CURSOR_QUERY.len())
            .position(|window| window == CURSOR_QUERY)
        {
            self.armed = false;
            data.drain(at..at + CURSOR_QUERY.len());
            return (Cow::Owned(data), true);
        }
        if self.seen > CURSOR_QUERY_WITHIN {
            self.armed = false;
            return (Cow::Owned(data), false);
        }
        // Hold back the longest end that begins the query.
        let keep = (1..CURSOR_QUERY.len())
            .rev()
            .find(|&n| n <= data.len() && data.ends_with(&CURSOR_QUERY[..n]))
            .unwrap_or(0);
        self.held = data.split_off(data.len() - keep);
        (Cow::Owned(data), false)
    }
}

/// Closes the pseudo terminal without holding the session's lock while it
/// closes: `ClosePseudoConsole` may wait for the console host, and on
/// Windows it runs on a thread of its own, so a slow close never keeps the
/// exit from being recorded.
fn close_terminal(session: &Session) {
    // Closed once: `finish` may come here twice.
    let Some(master) = lock(&session.master).take() else {
        return;
    };
    if cfg!(windows) {
        let _ = std::thread::Builder::new()
            .name("terminal-close".into())
            .spawn(move || {
                let started = Instant::now();
                drop(master);
                // Older Windows versions may keep this thread waiting for
                // the console host: one thread per session that was closed.
                if started.elapsed() > CLOSE_SLOW {
                    warn!(
                        seconds = started.elapsed().as_secs(),
                        "closing a pseudo console took long"
                    );
                }
            });
    } else {
        drop(master);
    }
}

/// Once the program exited and before it is reaped (Unix): lets the reader
/// take the last output, then kills what the program left in its process
/// group, also what ignores `SIGHUP` or no longer holds the terminal, so
/// nothing it started outlives the session. The unreaped program keeps the
/// group's id from being reused, so the signal never reaches another
/// group.
#[cfg(unix)]
fn end_group(session: &Session) {
    use rustix::process::{Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
    let Some(pid) = *lock(&session.group) else {
        return;
    };
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(status)) if status.exited() || status.killed() || status.dumped() => break,
            // macOS also reports a stop (and a continue) here, without
            // `WSTOPPED`: the program still runs. The report is taken
            // (never the exit: no `WEXITED`), so the next wait blocks
            // until the next change.
            Ok(_) => {
                let taken = waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::STOPPED | WaitIdOptions::CONTINUED | WaitIdOptions::NOHANG,
                );
                if !matches!(taken, Ok(Some(_))) {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => {
                // Not signalled: the group may no longer be the program's.
                warn!(%error, "waiting for a terminal session's program failed");
                lock(&session.group).take();
                return;
            }
        }
    }
    // A program that holds the terminal may still print; `finish` waits
    // for the rest after the group ended. When a process outside the group
    // holds the terminal, the session ends after at most 3 × `DRAIN`: here,
    // then in `finish` before and after it closes the terminal.
    session.wait_reader(DRAIN);
    // Taken before the kills: Stop's signals are not held up by the
    // pauses below, and find the group gone.
    let group = lock(&session.group).take();
    if let Some(group) = group {
        // Repeated, as `deckpilot_core::process` does: on macOS one group
        // kill can miss a child a member forks while the group is walked.
        // Safe, since the program is not reaped yet: only this thread
        // reaps it, after this.
        for attempt in 0..GROUP_KILLS {
            if attempt > 0 {
                std::thread::sleep(GROUP_KILL_INTERVAL);
            }
            // Fails once the group is empty (on macOS also when only the
            // program's zombie is left in it).
            if kill_process_group(group, Signal::KILL).is_err() {
                break;
            }
        }
    }
}

/// After the program exited: lets the reader take the last output, closes
/// the terminal and records the exit.
fn finish(session: &Session, status: std::io::Result<portable_pty::ExitStatus>) -> TerminalExit {
    // ConPTY sends the end of the output only once the pseudo console is
    // closed; a PTY does once every process closed its side.
    let drained = !cfg!(windows) && session.wait_reader(DRAIN);
    if !drained {
        // What still holds the terminal is outside the program's group
        // (`end_group` ended the group): closing it hangs them up.
        close_terminal(session);
        if !session.wait_reader(DRAIN) {
            warn!("a terminal session's output did not end after its program exited");
        }
    }
    let terminated = session.terminated.load(Ordering::SeqCst);
    let exit = match status {
        Ok(status) => {
            let signal = status.signal().map(str::to_owned);
            TerminalExit {
                code: signal.is_none().then(|| i64::from(status.exit_code())),
                signal,
                terminated,
                ended_at: now_ms(),
            }
        }
        Err(error) => {
            warn!(%error, "waiting for a terminal session's program failed");
            TerminalExit {
                code: None,
                signal: None,
                terminated,
                ended_at: now_ms(),
            }
        }
    };
    lock(&session.info).exit = Some(exit.clone());
    session.ended.store(true, Ordering::SeqCst);
    session.exited.notify_all();
    // No more input; the writer thread ends.
    drop(lock(&session.input).take());
    close_terminal(session);
    // What the program left running ends with its job.
    #[cfg(windows)]
    drop(lock(&session.job).take());
    exit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_powershell_keeps_its_module_path() {
        let start = TerminalStart {
            program: "powershell.exe".into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            size: TerminalSize::default(),
            title: None,
        };
        let command = session_command(Path::new("powershell.exe"), Path::new("."), &start);
        let expected = std::env::var_os(POWERSHELL_MODULE_PATH).filter(|_| cfg!(windows));
        assert_eq!(command.get_env(POWERSHELL_MODULE_PATH), expected.as_deref());
        assert_eq!(
            command.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
    }

    #[test]
    fn the_console_hosts_cursor_query_is_taken_out_once() {
        let mut query = CursorQuery::new(true);
        let (out, asked) = query.take(b"\x1b[?25l\x1b[6nhello");
        assert_eq!((out.as_ref(), asked), (&b"\x1b[?25lhello"[..], true));
        // Answered once: a later query is the program's own.
        let (out, asked) = query.take(b"\x1b[6n");
        assert_eq!((out.as_ref(), asked), (&b"\x1b[6n"[..], false));
        let mut query = CursorQuery::new(true);
        assert_eq!(query.take(b"plain output").0.as_ref(), b"plain output");
        // Off (Unix): passed on as it is.
        let mut query = CursorQuery::new(false);
        assert_eq!(query.take(b"\x1b[6n"), (b"\x1b[6n"[..].into(), false));
    }

    #[test]
    fn a_cursor_query_split_across_reads_is_answered() {
        for split in 1..CURSOR_QUERY.len() {
            let mut query = CursorQuery::new(true);
            let mut first = b"\x1b[?25l".to_vec();
            first.extend_from_slice(&CURSOR_QUERY[..split]);
            let (out, asked) = query.take(&first);
            assert_eq!((out.as_ref(), asked), (&b"\x1b[?25l"[..], false), "{split}");
            let mut second = CURSOR_QUERY[split..].to_vec();
            second.extend_from_slice(b"hello");
            let (out, asked) = query.take(&second);
            assert_eq!((out.as_ref(), asked), (&b"hello"[..], true), "{split}");
        }
        // What only looked like the start of it is passed on.
        let mut query = CursorQuery::new(true);
        assert_eq!(query.take(b"a\x1b[").0.as_ref(), b"a");
        assert_eq!(query.take(b"1mb").0.as_ref(), b"\x1b[1mb");
    }

    #[test]
    fn no_cursor_query_is_answered_after_the_first_output() {
        let mut query = CursorQuery::new(true);
        let early = vec![b'x'; CURSOR_QUERY_WITHIN + 1];
        let (out, asked) = query.take(&early);
        assert_eq!((out.len(), asked), (early.len(), false));
        let (out, asked) = query.take(CURSOR_QUERY);
        assert_eq!((out.as_ref(), asked), (CURSOR_QUERY, false));
    }

    #[test]
    fn loaders_and_deckpilot_names_are_refused() {
        for name in [
            "LD_PRELOAD",
            "ld_library_path",
            "DYLD_INSERT_LIBRARIES",
            "DECKPILOT_DATA_DIR",
            "COR_ENABLE_PROFILING",
            "COR_PROFILER",
            "COR_PROFILER_PATH_64",
            "CORECLR_PROFILER",
            "COMPlus_ETWEnabled",
            "DOTNET_STARTUP_HOOKS",
            "DOTNET_ADDITIONAL_DEPS",
            "DOTNET_AltJit",
            "DOTNET_AltJitName",
            "dotnet_jitpath",
            "DOTNET_gcServer",
            "DOTNET_ROOTX",
        ] {
            assert!(env_refused(name), "{name}");
        }
        for name in [
            "BONPRIX_ENV",
            "PATH_EXTRA",
            "LANG",
            "DOTNET_ROOT",
            "DOTNET_ROOT_X64",
            "DOTNET_CLI_TELEMETRY_OPTOUT",
            "dotnet_nologo",
            "DOTNET_ENVIRONMENT",
        ] {
            assert!(!env_refused(name), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_caller_can_wait_for_a_session_to_end() {
        let terminals = Arc::new(Terminals::new(broadcast::channel(16).0, None));
        terminals.set_allowed(vec![PathBuf::from("/bin/sh")]);
        let start = |script: &str| TerminalStart {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: None,
            env: BTreeMap::new(),
            size: TerminalSize::default(),
            title: None,
        };
        let quick = terminals
            .start(&start("exit 5"), TerminalOrigin::App)
            .unwrap();
        let exit = terminals
            .wait_exit(quick.id, Duration::from_secs(20))
            .unwrap()
            .expect("it ended");
        assert_eq!(exit.code, Some(5));
        let slow = terminals
            .start(&start("sleep 30"), TerminalOrigin::App)
            .unwrap();
        assert_eq!(
            terminals
                .wait_exit(slow.id, Duration::from_millis(50))
                .unwrap(),
            None
        );
        terminals.terminate(slow.id).unwrap();
        let ended = terminals
            .wait_exit(slow.id, Duration::from_secs(20))
            .unwrap()
            .expect("it was stopped");
        assert!(ended.terminated);
        assert!(terminals.wait_exit(999, Duration::ZERO).is_err());
    }

    /// Only a session a `terminal.run` action started is marked as one:
    /// a run that waited for it stops it even without its graph; the app's
    /// own (and an Interactive Terminal step's) are not.
    #[cfg(unix)]
    #[test]
    fn sessions_of_terminal_run_actions_are_marked() {
        use deckpilot_core::terminal::{TerminalLauncher, TerminalRun};
        let terminals = Arc::new(Terminals::new(broadcast::channel(16).0, None));
        terminals.set_allowed(vec![PathBuf::from("/bin/sh")]);
        let (commands, _) = tokio::sync::mpsc::unbounded_channel();
        let launcher = ActionLauncher {
            terminals: terminals.clone(),
            effects: crate::effects::KeyEffectsHandle::new(
                crate::effects::SharedEffects::new(crate::marquee::monotonic_clock()),
                commands,
            ),
        };
        let by_action = launcher
            .start(&TerminalRun {
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), "exit 0".into()],
                cwd: None,
                title: None,
                feedback: None,
            })
            .unwrap();
        let by_app = terminals
            .start(
                &TerminalStart {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), "exit 0".into()],
                    cwd: None,
                    env: BTreeMap::new(),
                    size: TerminalSize::default(),
                    title: None,
                },
                TerminalOrigin::App,
            )
            .unwrap();
        assert!(terminals.is_action_run(by_action));
        assert!(!terminals.is_action_run(by_app.id));
        assert!(!terminals.is_action_run(999));
    }

    #[test]
    fn working_folders_are_absolute_and_exist() {
        assert!(working_folder(None).is_ok());
        assert!(working_folder(Some("relative/dir")).is_err());
        let here = std::env::temp_dir();
        assert_eq!(working_folder(Some(here.to_str().unwrap())).unwrap(), here);
        let missing = here.join("deckpilot-no-such-folder-for-terminals");
        let error = working_folder(Some(missing.to_str().unwrap())).unwrap_err();
        assert_eq!(error.reason.as_deref(), Some(reason::INVALID_CWD));
    }
}
