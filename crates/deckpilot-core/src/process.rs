//! Running external processes from an action, cancellably.
//!
//! [`run`] is what an action uses to run a program as part of a workflow:
//!
//! - The program runs in **its own process tree** ([`ProcessTree`]): on
//!   Unix its own process group, so stopping it reaches everything it
//!   started and nothing else; on Windows, by default, its process tree as
//!   `taskkill /T /F` finds it, or a job object when the caller gives one
//!   ([`run_in`]).
//! - When the action's token is cancelled — the run was cancelled or the
//!   attempt's timeout passed — the group gets `SIGTERM`, and after a grace
//!   period `SIGKILL`. On Windows the process tree is ended at once.
//! - When the program exits on its own, processes it left behind in its
//!   tree are ended too: an action never leaves orphans.
//! - The program is reaped only after its tree was ended for the last
//!   time, and a tree ignores every request after that ([`ProcessTree::release`]):
//!   while it is not reaped, its id (and so its group's) cannot belong to
//!   another process, so a stop never reaches a process outside the tree.
//! - Output is captured up to a limit; the rest is read and discarded so the
//!   program never blocks on a full pipe.
//!
//! Actions normally go through [`crate::ExecutionContext::run_process`],
//! which checks the module's capability and bounds the run's time.

use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::{CancelReason, CancellationToken};

/// How often the process is checked for exit and cancellation.
const POLL: Duration = Duration::from_millis(10);
/// How often a forced end signals the group, and how far apart (Unix).
#[cfg(unix)]
const FORCE_KILLS: usize = 3;
#[cfg(unix)]
const FORCE_KILL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy)]
pub struct ProcessLimits {
    /// Time between the polite and the forced stop.
    pub grace: Duration,
    /// Bytes of output kept per stream.
    pub max_output: usize,
}

impl Default for ProcessLimits {
    fn default() -> Self {
        Self {
            grace: Duration::from_secs(2),
            max_output: 64 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    /// Exit code; `None` when ended by a signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// More output was produced than kept.
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

impl ProcessOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    #[error("the program could not be started: {0}")]
    Spawn(#[source] io::Error),
    #[error("cancelled; the program was stopped")]
    Cancelled,
    #[error("did not finish in time; the program was stopped")]
    TimedOut,
    #[error("waiting for the program failed: {0}")]
    Wait(#[source] io::Error),
    #[error(transparent)]
    NotPermitted(crate::CapabilityDenied),
}

impl ProcessError {
    /// Stable error code for [`crate::ActionResult::code`].
    pub fn code(&self) -> &'static str {
        match self {
            Self::Spawn(error) if error.kind() == io::ErrorKind::NotFound => "program-not-found",
            Self::Spawn(_) => "spawn-failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed-out",
            Self::Wait(_) => "wait-failed",
            Self::NotPermitted(_) => "not-permitted",
        }
    }
}

/// Variables a program started by an action keeps from the agent's
/// environment; everything else (tokens, keys, passwords that happen to be
/// set for the agent) is removed. Modules add what their tool needs, such
/// as `DOCKER_HOST` or `SSH_AUTH_SOCK`.
pub const BASE_ENVIRONMENT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TMPDIR",
    "TEMP",
    "TMP",
    "TZ",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    // Windows
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATHEXT",
    "USERPROFILE",
    "USERNAME",
    "USERDOMAIN",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
];

/// Clears `command`'s environment except [`BASE_ENVIRONMENT`] and `extra`.
pub fn minimal_environment(command: &mut Command, extra: &[&str]) {
    command.env_clear();
    for name in BASE_ENVIRONMENT.iter().chain(extra) {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
}

/// Runs `command` to completion, or stops it when `token` is cancelled.
/// Stdin is closed; stdout and stderr are captured.
pub fn run(
    command: Command,
    token: Option<&CancellationToken>,
    limits: ProcessLimits,
) -> Result<ProcessOutput, ProcessError> {
    run_with_input(command, token, limits, None)
}

/// [`run`] with `input` written to the program's stdin (then closed), on a
/// thread of its own so a program that does not read never blocks the
/// run; `None` closes stdin at once.
pub fn run_with_input(
    command: Command,
    token: Option<&CancellationToken>,
    limits: ProcessLimits,
    input: Option<Vec<u8>>,
) -> Result<ProcessOutput, ProcessError> {
    run_in(command, token, limits, input, &DefaultTree::default())
}

/// Where a program and everything it starts run, so that all of it can be
/// ended — by the run, and from outside it while it runs (an agent that
/// stops ends what outlived its wait). An implementation never reaches a
/// process outside the tree:
///
/// - Before [`adopt`](Self::adopt) and after [`release`](Self::release),
///   [`end`](Self::end) does nothing.
/// - A tree forcibly ended before it adopted a program refuses it: a
///   program that was to start in it does not start, or, when the end
///   came between [`prepare`](Self::prepare) and [`adopt`](Self::adopt), is
///   ended at once (on Windows before it ran: it starts suspended).
pub trait ProcessTree: Send + Sync {
    /// Prepares `command` before it starts (for example to start it
    /// suspended until it is in the tree). It may replace settings the
    /// caller made (on Windows a job tree sets the creation flags), so a
    /// caller of [`run_in`] leaves those to the tree.
    ///
    /// # Errors
    ///
    /// The tree was ended: the program must not start.
    fn prepare(&self, command: &mut Command) -> io::Result<()>;
    /// Takes in the program just started, before it runs anything it did
    /// not start with. An error ends the program at once: it never runs
    /// outside the tree.
    ///
    /// # Errors
    ///
    /// The program could not be put in the tree, or the tree was ended.
    fn adopt(&self, child: &Child) -> io::Result<()>;
    /// Asks every process in the tree to stop (`SIGTERM`), or, when
    /// `force`, ends them (`SIGKILL`; on Windows always at once).
    fn end(&self, force: bool);
    /// The program is about to be reaped: from now on the tree reaches
    /// nothing.
    fn release(&self);
}

/// The tree [`run`] uses: on Unix the program's own process group (its id
/// is the program's); on Windows `taskkill /T /F` on the program's id,
/// which does not find a process whose parent already exited (a job object
/// does: give [`run_in`] one).
#[derive(Debug, Default)]
pub struct DefaultTree(Mutex<TreeState<u32>>);

/// What a tree holds: nothing yet, the program's id, or nothing any more
/// (released, or ended before it held a program).
#[derive(Debug, Default)]
pub enum TreeState<T> {
    #[default]
    Empty,
    Holding(T),
    Closed,
}

impl<T> TreeState<T> {
    /// An error when the tree was closed (ended or released).
    ///
    /// # Errors
    ///
    /// The tree was closed.
    pub fn open(&self) -> io::Result<()> {
        match self {
            Self::Closed => Err(io::Error::other("the program's tree was ended")),
            _ => Ok(()),
        }
    }

    /// Takes `value` in; an error when the tree was closed.
    ///
    /// # Errors
    ///
    /// The tree was ended or released before it held a program.
    pub fn adopt(&mut self, value: T) -> io::Result<()> {
        match self {
            Self::Empty => {
                *self = Self::Holding(value);
                Ok(())
            }
            Self::Holding(_) => Err(io::Error::other("the tree already holds a program")),
            Self::Closed => Err(io::Error::other("the program's tree was ended")),
        }
    }

    /// What the tree holds now; a forced end of an empty tree closes it.
    pub fn held(&mut self, force: bool) -> Option<&T> {
        if force && matches!(self, Self::Empty) {
            *self = Self::Closed;
        }
        match self {
            Self::Holding(value) => Some(value),
            _ => None,
        }
    }

    /// Closes the tree; what it held.
    pub fn release(&mut self) -> Option<T> {
        match std::mem::replace(self, Self::Closed) {
            Self::Holding(value) => Some(value),
            _ => None,
        }
    }
}

impl DefaultTree {
    fn state(&self) -> std::sync::MutexGuard<'_, TreeState<u32>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ProcessTree for DefaultTree {
    fn prepare(&self, command: &mut Command) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(not(unix))]
        let _ = command;
        self.state().open()
    }

    fn adopt(&self, child: &Child) -> io::Result<()> {
        self.state().adopt(child.id())
    }

    /// Signals the program's process group: `SIGTERM`, or `SIGKILL` when
    /// `force`. Only the group the program was started in is signalled,
    /// and only while the program is not reaped (the lock is held while
    /// signalling, and [`release`](ProcessTree::release) takes it before the
    /// program is reaped).
    #[cfg(unix)]
    fn end(&self, force: bool) {
        use rustix::process::{Pid, Signal, kill_process_group};
        let mut state = self.state();
        let Some(group) = state
            .held(force)
            .and_then(|id| i32::try_from(*id).ok())
            .and_then(Pid::from_raw)
        else {
            return;
        };
        if force {
            // Repeated: on macOS a single group kill can miss a child a
            // member forks while the group is walked. Safe, since the
            // program is not reaped while the lock is held.
            for attempt in 0..FORCE_KILLS {
                if attempt > 0 {
                    std::thread::sleep(FORCE_KILL_INTERVAL);
                }
                // Fails harmlessly when the group no longer exists.
                if kill_process_group(group, Signal::KILL).is_err() {
                    break;
                }
            }
        } else {
            let _ = kill_process_group(group, Signal::TERM);
        }
    }

    /// Ends the program's process tree. Windows has no polite stop for
    /// console programs; the tree is ended at once.
    #[cfg(windows)]
    fn end(&self, force: bool) {
        let mut state = self.state();
        let Some(id) = state.held(force) else {
            return;
        };
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &id.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    fn release(&self) {
        self.state().release();
    }
}

/// [`run_with_input`] with the program in `tree`. The program never runs
/// outside it: when the tree does not take it in, it is ended at once
/// ([`ProcessError::Spawn`]).
pub fn run_in(
    mut command: Command,
    token: Option<&CancellationToken>,
    limits: ProcessLimits,
    input: Option<Vec<u8>>,
    tree: &dyn ProcessTree,
) -> Result<ProcessOutput, ProcessError> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tree.prepare(&mut command).map_err(ProcessError::Spawn)?;
    let mut child = spawn(&mut command).map_err(ProcessError::Spawn)?;
    if let Err(error) = tree.adopt(&child) {
        // Not reaped yet: its id, and its group's when it leads one, are
        // still its own.
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, getpgid, kill_process_group};
            let pid = Pid::from_child(&child);
            if getpgid(Some(pid)).is_ok_and(|group| group == pid) {
                let _ = kill_process_group(pid, Signal::KILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        tree.release();
        return Err(ProcessError::Spawn(error));
    }
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        std::thread::spawn(move || {
            use std::io::Write as _;
            // A program that exits first closes the pipe: nothing to do.
            let _ = stdin.write_all(&input);
        });
    }
    let stdout = child.stdout.take().map(|s| reader(s, limits.max_output));
    let stderr = child.stderr.take().map(|s| reader(s, limits.max_output));
    let outcome = supervise(&mut child, tree, token, limits.grace);
    // The program is gone but not reaped; end whatever it left in its
    // tree, so the pipes close and nothing is orphaned. Then the tree lets
    // go of it, and only then is it reaped. When its exit could not be
    // read (it may have been reaped elsewhere, its id free for another
    // process), the tree is let go without a signal.
    if !matches!(outcome, Err(ProcessError::Wait(_))) {
        tree.end(true);
    }
    tree.release();
    let status = child.wait().map_err(ProcessError::Wait);
    // A process that left the group (`setsid`) may still hold the pipes
    // open: the output is waited for at most `grace` more, then taken as it
    // is and marked truncated. The readers end when the pipes close.
    let until = Instant::now() + limits.grace;
    let collect = |stream: Option<Captured>| stream.map(|s| s.take(until)).unwrap_or_default();
    let ((stdout, stdout_truncated), (stderr, stderr_truncated)) =
        (collect(stdout), collect(stderr));
    outcome?;
    let status = status?;
    Ok(ProcessOutput {
        code: status.code(),
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
    })
}

/// Starts `command`, retrying briefly while its program is still open for
/// writing elsewhere. On Linux a program that was just written (an
/// installer's or a test's script) cannot start while another thread's
/// child still holds the file open between fork and exec.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

/// Waits until the program exited (it is not reaped), stopping it when the
/// token is cancelled.
fn supervise(
    child: &mut Child,
    tree: &dyn ProcessTree,
    token: Option<&CancellationToken>,
    grace: Duration,
) -> Result<(), ProcessError> {
    loop {
        if exited(child, false).map_err(ProcessError::Wait)? {
            return Ok(());
        }
        if let Some(reason) = token.and_then(CancellationToken::reason) {
            stop(child, tree, grace).map_err(ProcessError::Wait)?;
            return Err(match reason {
                CancelReason::Cancelled => ProcessError::Cancelled,
                CancelReason::DeadlineExceeded => ProcessError::TimedOut,
            });
        }
        std::thread::sleep(POLL);
    }
}

/// Asks the program to stop, then forces it after `grace`; returns once
/// it exited (not reaped). An error when its exit could not be read: no
/// further signal is sent then.
fn stop(child: &mut Child, tree: &dyn ProcessTree, grace: Duration) -> io::Result<()> {
    tree.end(false);
    let until = Instant::now() + grace;
    while Instant::now() < until {
        if exited(child, false)? {
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
    tree.end(true);
    // The program itself, also when it left its group; it is not reaped,
    // so its id is still its own.
    let _ = child.kill();
    exited(child, true).map(|_| ())
}

/// Whether the program exited, without reaping it: until it is reaped its
/// id (and its process group's) stays its own. `block` waits for the exit.
///
/// A stopped program has not exited: macOS reports a stop (and a
/// continue) to `WEXITED` too, without `WSTOPPED`. Such a report is taken
/// with a wait that has no `WEXITED`, so it never reaps; the next wait
/// then sees the next change. Linux never reports them here.
#[cfg(unix)]
fn exited(child: &Child, block: bool) -> io::Result<bool> {
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    let pid = Pid::from_child(child);
    let mut options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    if !block {
        options |= WaitIdOptions::NOHANG;
    }
    loop {
        match waitid(WaitId::Pid(pid), options) {
            Ok(Some(status)) if status.exited() || status.killed() || status.dumped() => {
                return Ok(true);
            }
            Ok(None) if !block => return Ok(false),
            // A stop or continue (or, blocking, nothing: not expected).
            Ok(_) => {
                let taken = waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::STOPPED | WaitIdOptions::CONTINUED | WaitIdOptions::NOHANG,
                );
                if !block {
                    return Ok(false);
                }
                // Waits again; never spins when nothing was taken.
                if !matches!(taken, Ok(Some(_))) {
                    std::thread::sleep(POLL);
                }
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Whether the program exited. The `Child` holds the process's handle,
/// so its id is not reused until it is dropped.
#[cfg(windows)]
fn exited(child: &mut Child, block: bool) -> io::Result<bool> {
    if block {
        child.wait().map(|_| true)
    } else {
        child.try_wait().map(|status| status.is_some())
    }
}

/// What a reader kept so far: the bytes, whether more was discarded, and
/// whether the stream ended.
#[derive(Default)]
struct Kept {
    bytes: Vec<u8>,
    truncated: bool,
    ended: bool,
}

/// The output of one stream, read on its own thread.
struct Captured(std::sync::Arc<(std::sync::Mutex<Kept>, std::sync::Condvar)>);

impl Captured {
    /// The output once the stream ended, or what there is at `until`
    /// (then marked truncated, since more may follow).
    fn take(&self, until: Instant) -> (String, bool) {
        let (lock, ended) = &*self.0;
        let mut kept = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !kept.ended {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                kept.truncated = true;
                break;
            }
            kept = ended
                .wait_timeout(kept, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        (
            String::from_utf8_lossy(&kept.bytes).into_owned(),
            kept.truncated,
        )
    }
}

/// Reads a stream to its end, keeping at most `limit` bytes; truncated
/// when more was discarded.
fn reader<R: Read + Send + 'static>(mut stream: R, limit: usize) -> Captured {
    let shared = std::sync::Arc::new((
        std::sync::Mutex::new(Kept::default()),
        std::sync::Condvar::new(),
    ));
    let writer = shared.clone();
    std::thread::spawn(move || {
        let (lock, ended) = &*writer;
        let mut buffer = [0u8; 8192];
        loop {
            let read = stream.read(&mut buffer);
            let mut kept = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match read {
                Ok(0) | Err(_) => {
                    kept.ended = true;
                    ended.notify_all();
                    break;
                }
                Ok(n) => {
                    let room = limit.saturating_sub(kept.bytes.len());
                    kept.truncated |= n > room;
                    kept.bytes.extend_from_slice(&buffer[..n.min(room)]);
                }
            }
        }
    });
    Captured(shared)
}

#[cfg(test)]
mod tree_tests {
    use super::TreeState;

    #[test]
    fn a_tree_reaches_its_program_only_between_adopt_and_release() {
        let mut tree = TreeState::default();
        assert!(tree.open().is_ok());
        assert_eq!(tree.held(false), None);
        tree.adopt(7).unwrap();
        assert!(tree.adopt(8).is_err(), "one program per tree");
        assert_eq!(tree.held(true), Some(&7));
        assert_eq!(tree.release(), Some(7));
        assert_eq!(tree.held(true), None);
        assert!(tree.open().is_err() && tree.adopt(9).is_err());
    }

    #[test]
    fn a_tree_ended_while_empty_takes_no_program() {
        let mut tree = TreeState::<u32>::default();
        // A polite stop of an empty tree leaves it open...
        assert_eq!(tree.held(false), None);
        assert!(tree.open().is_ok());
        // ...a forced one closes it.
        assert_eq!(tree.held(true), None);
        assert!(tree.open().is_err() && tree.adopt(1).is_err());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::Path;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    fn alive(pid: i32) -> bool {
        rustix::process::Pid::from_raw(pid)
            .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
    }

    #[test]
    fn programs_run_to_completion_with_their_output() {
        let output = run(
            sh("echo out; echo err >&2; exit 3"),
            None,
            ProcessLimits::default(),
        )
        .unwrap();
        assert_eq!(output.code, Some(3));
        assert_eq!(output.stdout, "out\n");
        assert_eq!(output.stderr, "err\n");
        assert!(!output.success());
    }

    #[test]
    fn input_reaches_the_program_and_a_program_that_never_reads_finishes() {
        let output = run_with_input(
            sh("cat"),
            None,
            ProcessLimits::default(),
            Some(b"hello\n".to_vec()),
        )
        .unwrap();
        assert_eq!(output.stdout, "hello\n");
        // More input than a pipe holds, to a program that exits at once.
        let output = run_with_input(
            sh("exit 0"),
            None,
            ProcessLimits::default(),
            Some(vec![b'x'; 1 << 20]),
        )
        .unwrap();
        assert!(output.success());
    }

    #[test]
    fn output_is_limited() {
        let limits = ProcessLimits {
            max_output: 10,
            ..ProcessLimits::default()
        };
        let output = run(sh("yes | head -c 100000"), None, limits).unwrap();
        assert_eq!(output.stdout.len(), 10);
        assert!(output.stdout_truncated && !output.stderr_truncated);
        assert!(output.success());
    }

    #[test]
    fn cancelling_stops_the_program_and_everything_it_started() {
        let dir = std::env::temp_dir().join(format!("deckpilot-process-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("background.pid");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        let token = CancellationToken::new();
        let canceller = {
            let token = token.clone();
            let pid_file = pid_file.clone();
            std::thread::spawn(move || {
                while !pid_file.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::thread::sleep(Duration::from_millis(50));
                token.cancel();
            })
        };
        let begun = Instant::now();
        let result = run(sh(&script), Some(&token), ProcessLimits::default());
        canceller.join().unwrap();
        assert!(matches!(result, Err(ProcessError::Cancelled)), "{result:?}");
        assert!(begun.elapsed() < Duration::from_secs(5));
        let background: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // The program's own child is gone too.
        let deadline = Instant::now() + Duration::from_secs(2);
        while alive(background) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive(background), "process {background} was orphaned");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deadlines_stop_programs_as_timeouts_even_when_they_ignore_sigterm() {
        let token = CancellationToken::new()
            .child_with_deadline(Instant::now() + Duration::from_millis(100));
        let limits = ProcessLimits {
            grace: Duration::from_millis(200),
            ..ProcessLimits::default()
        };
        let begun = Instant::now();
        let result = run(sh("trap '' TERM; sleep 30"), Some(&token), limits);
        assert!(matches!(result, Err(ProcessError::TimedOut)), "{result:?}");
        assert!(begun.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn programs_get_a_minimal_environment() {
        // SAFETY of the test: the variable is unique to this test.
        let name = "DECKPILOT_TEST_SECRET_FOR_ENV";
        assert!(std::env::var_os(name).is_none());
        let mut command = sh("echo \"[${DECKPILOT_TEST_SECRET_FOR_ENV:-}]$PATH\"");
        command.env(name, "s3cret");
        minimal_environment(&mut command, &[]);
        let output = run(command, None, ProcessLimits::default()).unwrap();
        assert!(output.stdout.starts_with("[]"), "{}", output.stdout);
        assert!(output.stdout.len() > 3, "PATH is kept");
    }

    /// A process that left the program's group (`setsid`) and still holds
    /// its output open does not keep the run waiting past the grace period.
    #[test]
    fn a_detached_grandchild_holding_the_pipes_does_not_outlast_the_run() {
        let dir = std::env::temp_dir().join(format!("deckpilot-setsid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("detached.pid");
        // The detached process writes its pid once it left the group; the
        // program exits only then, so the group's end cannot reach it.
        let script = format!(
            "echo started; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); \
             print F $$; close F; sleep 30' '{pid}' & \
             while [ ! -s '{pid}' ]; do sleep 0.02; done; exit 0",
            pid = pid_file.display()
        );
        let limits = ProcessLimits {
            grace: Duration::from_millis(300),
            ..ProcessLimits::default()
        };
        let begun = Instant::now();
        let output = run(sh(&script), None, limits).unwrap();
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "{:?}",
            begun.elapsed()
        );
        assert!(output.success());
        assert!(output.stdout.starts_with("started"), "{output:?}");
        assert!(output.stdout_truncated);
        // The detached process is the test's to end.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !pid_file.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|p| p.trim().parse::<i32>().ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Whether `pid` is gone: not there, or a zombie waiting to be reaped
    /// by its new parent (it runs nothing any more).
    fn gone(pid: i32) -> bool {
        if !alive(pid) {
            return true;
        }
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        state.is_empty() || state.starts_with('Z')
    }

    /// A program that ignores `SIGTERM` and starts descendants that do
    /// too: a child, and a grandchild whose parent already exited. Their
    /// pids go to `pids`, one per line (3 in all).
    fn stubborn(pids: &Path) -> Command {
        sh(&format!(
            "trap '' TERM; sleep 300 & echo $! >> '{pids}'; \
             sh -c 'sleep 300 & echo $! >> \"$1\"' sh '{pids}'; \
             echo $$ >> '{pids}'; wait",
            pids = pids.display()
        ))
    }

    fn read_pids(file: &Path, count: usize) -> Vec<i32> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let pids: Vec<i32> = std::fs::read_to_string(file)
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
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn assert_all_gone(pids: &[i32]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while pids.iter().any(|&p| !gone(p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let left: Vec<i32> = pids.iter().copied().filter(|&p| !gone(p)).collect();
        for &pid in &left {
            if let Some(pid) = rustix::process::Pid::from_raw(pid) {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            }
        }
        assert!(left.is_empty(), "processes {left:?} outlived the program");
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("deckpilot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_cancelled_program_ends_with_descendants_that_ignore_sigterm() {
        let dir = scratch("stubborn-cancel");
        let pids = dir.join("pids");
        let token = CancellationToken::new();
        let canceller = {
            let token = token.clone();
            let pids = pids.clone();
            std::thread::spawn(move || {
                let all = read_pids(&pids, 3);
                token.cancel();
                all
            })
        };
        let limits = ProcessLimits {
            grace: Duration::from_millis(300),
            ..ProcessLimits::default()
        };
        let result = run(stubborn(&pids), Some(&token), limits);
        let all = canceller.join().unwrap();
        assert!(matches!(result, Err(ProcessError::Cancelled)), "{result:?}");
        assert_all_gone(&all);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What an agent does when a program outlived its stop wait: the tree,
    /// ended from outside the run, takes the program and every descendant
    /// with it, also those that ignore `SIGTERM`.
    #[test]
    fn a_tree_ended_from_outside_ends_the_program_and_its_descendants() {
        let dir = scratch("stubborn-tree");
        let pids = dir.join("pids");
        let tree = std::sync::Arc::new(DefaultTree::default());
        let ender = {
            let tree = tree.clone();
            let pids = pids.clone();
            std::thread::spawn(move || {
                let all = read_pids(&pids, 3);
                tree.end(true);
                all
            })
        };
        let begun = Instant::now();
        let output = run_in(
            stubborn(&pids),
            None,
            ProcessLimits::default(),
            None,
            &*tree,
        )
        .unwrap();
        let all = ender.join().unwrap();
        assert_eq!(output.code, None, "ended by a signal: {output:?}");
        assert!(begun.elapsed() < Duration::from_secs(10));
        assert_all_gone(&all);
        // Released with the run: the tree reaches nothing any more.
        assert!(matches!(*tree.state(), TreeState::Closed));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_tree_ended_before_the_program_started_never_starts_it() {
        let dir = scratch("tree-closed");
        let marker = dir.join("ran");
        let tree = DefaultTree::default();
        tree.end(true);
        let result = run_in(
            sh(&format!("touch '{}'", marker.display())),
            None,
            ProcessLimits::default(),
            None,
            &tree,
        );
        assert!(matches!(result, Err(ProcessError::Spawn(_))), "{result:?}");
        std::thread::sleep(Duration::from_millis(100));
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Whether `pid` is stopped (`ps` state `T`).
    fn stopped(pid: i32) -> bool {
        Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim().starts_with('T'))
    }

    fn signal(pid: i32, signal: rustix::process::Signal) {
        if let Some(pid) = rustix::process::Pid::from_raw(pid) {
            let _ = rustix::process::kill_process(pid, signal);
        }
    }

    /// Waits until the program whose pid is the last line of `pids` (of
    /// `count`) is stopped; all pids.
    fn until_stopped(pids: &Path, count: usize) -> Vec<i32> {
        let all = read_pids(pids, count);
        let leader = all[count - 1];
        let deadline = Instant::now() + Duration::from_secs(10);
        while !stopped(leader) {
            assert!(!gone(leader), "{leader} ended instead of staying stopped");
            assert!(Instant::now() < deadline, "{leader} never stopped");
            std::thread::sleep(Duration::from_millis(10));
        }
        all
    }

    /// A token that ends a run that would otherwise hang (a stopped
    /// program nobody continues) as a timeout, so a broken test fails
    /// instead of blocking.
    fn backstop() -> CancellationToken {
        CancellationToken::new().child_with_deadline(Instant::now() + Duration::from_secs(30))
    }

    /// Cancels its token when dropped, also when its thread panics: a
    /// stopped program is never left waiting.
    struct CancelOnDrop(CancellationToken);

    impl Drop for CancelOnDrop {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }

    /// How a stopped and continued run went.
    struct StopRun {
        result: Result<ProcessOutput, ProcessError>,
        /// The program was seen stopped before it was continued.
        was_stopped: bool,
        elapsed: Duration,
    }

    /// How long a program is kept stopped.
    const STOPPED_FOR: Duration = Duration::from_secs(1);

    /// Runs `script` (it writes its pid to the file `$1`). With `stop`, it
    /// is stopped from outside, and it waits for the file `$1.go` before
    /// it ends, which is written only while it is stopped. Without, it
    /// stops itself. Once seen stopped, it is continued after
    /// [`STOPPED_FOR`]. Nothing is signalled once the run ended (the pid
    /// may then be another process's).
    fn stopped_and_continued(script: &str, stop: bool) -> StopRun {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let dir = scratch(if stop { "stop-outside" } else { "stop-self" });
        let pid_file = dir.join("pid");
        let go = dir.join("pid.go");
        let mut command = sh(script);
        command.args(["sh", &pid_file.display().to_string()]);
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let continuer = {
            let done = done.clone();
            let pid_file = pid_file.clone();
            std::thread::spawn(move || {
                let pid = read_pids(&pid_file, 1)[0];
                if stop && !done.load(SeqCst) {
                    signal(pid, rustix::process::Signal::STOP);
                }
                let deadline = Instant::now() + Duration::from_secs(10);
                while !stopped(pid) {
                    if done.load(SeqCst) || Instant::now() >= deadline {
                        // Not seen stopped: let the program end.
                        let _ = std::fs::write(&go, "");
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                if stop {
                    std::fs::write(&go, "").unwrap();
                }
                std::thread::sleep(STOPPED_FOR);
                if !done.load(SeqCst) {
                    signal(pid, rustix::process::Signal::CONT);
                }
                true
            })
        };
        let begun = Instant::now();
        let result = run(command, Some(&backstop()), ProcessLimits::default());
        let elapsed = begun.elapsed();
        done.store(true, SeqCst);
        let was_stopped = continuer.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        StopRun {
            result,
            was_stopped,
            elapsed,
        }
    }

    /// A program that stops itself (as under job control) is not taken
    /// for ended: once continued it finishes with its output.
    #[test]
    fn a_program_that_stops_itself_continues_and_finishes() {
        let run = stopped_and_continued("echo $$ > \"$1\"; kill -STOP $$; echo after", false);
        assert!(
            run.was_stopped,
            "the program was not seen stopped: it ended, or never stopped"
        );
        let output = run.result.unwrap();
        assert_eq!(output.code, Some(0), "{output:?}");
        assert_eq!(output.stdout, "after\n");
        assert!(run.elapsed >= STOPPED_FOR, "{:?}", run.elapsed);
    }

    /// A program stopped from outside (as by a debugger or `kill -STOP`)
    /// is not taken for ended either.
    #[test]
    fn a_program_stopped_from_outside_continues_and_finishes() {
        let run = stopped_and_continued(
            "echo $$ > \"$1\"; while [ ! -e \"$1.go\" ]; do sleep 0.02; done; echo after; exit 4",
            true,
        );
        assert!(
            run.was_stopped,
            "the program was not seen stopped: it ended, or never stopped"
        );
        let output = run.result.unwrap();
        assert_eq!(output.code, Some(4), "{output:?}");
        assert_eq!(output.stdout, "after\n");
        assert!(run.elapsed >= STOPPED_FOR, "{:?}", run.elapsed);
    }

    /// A stopped program and what it started, cancelled: the whole group
    /// ends (a stopped process takes `SIGTERM` only once continued, so
    /// this is the forced end) and the run reports the cancel.
    #[test]
    fn a_stopped_program_is_cancelled_with_its_descendants() {
        let dir = scratch("stopped-cancel");
        let pids = dir.join("pids");
        let script = format!(
            "trap '' TERM; sleep 300 & echo $! >> '{pids}'; echo $$ >> '{pids}'; \
             kill -STOP $$; echo after",
            pids = pids.display()
        );
        let token = CancellationToken::new();
        let canceller = {
            // Cancels also when the program is not seen stopped.
            let cancel = CancelOnDrop(token.clone());
            let pids = pids.clone();
            std::thread::spawn(move || {
                let all = until_stopped(&pids, 2);
                std::thread::sleep(Duration::from_millis(300));
                drop(cancel);
                all
            })
        };
        let limits = ProcessLimits {
            grace: Duration::from_millis(300),
            ..ProcessLimits::default()
        };
        let begun = Instant::now();
        let result = run(sh(&script), Some(&token), limits);
        let all = canceller.join().unwrap();
        assert!(matches!(result, Err(ProcessError::Cancelled)), "{result:?}");
        assert!(begun.elapsed() < Duration::from_secs(10));
        assert_all_gone(&all);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stopped_program_times_out() {
        let token = CancellationToken::new()
            .child_with_deadline(Instant::now() + Duration::from_millis(500));
        let limits = ProcessLimits {
            grace: Duration::from_millis(200),
            ..ProcessLimits::default()
        };
        let begun = Instant::now();
        let result = run(sh("kill -STOP $$; echo after"), Some(&token), limits);
        assert!(matches!(result, Err(ProcessError::TimedOut)), "{result:?}");
        let elapsed = begun.elapsed();
        assert!(
            elapsed >= Duration::from_millis(500) && elapsed < Duration::from_secs(5),
            "{elapsed:?}"
        );
    }

    /// Exits, also by a signal and also of a stopped program, are seen at
    /// once.
    #[test]
    fn exits_and_kills_are_seen_promptly() {
        let begun = Instant::now();
        let output = run(sh("exit 3"), None, ProcessLimits::default()).unwrap();
        assert_eq!(output.code, Some(3));
        let output = run(sh("kill -KILL $$"), None, ProcessLimits::default()).unwrap();
        assert_eq!(output.code, None, "{output:?}");
        assert!(
            begun.elapsed() < Duration::from_secs(2),
            "{:?}",
            begun.elapsed()
        );

        let dir = scratch("stopped-killed");
        let pids = dir.join("pids");
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let killer = {
            let pids = pids.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                let pid = until_stopped(&pids, 1)[0];
                let killed = Instant::now();
                // While the run goes on, the program is not reaped: the
                // pid is still its own.
                if !done.load(std::sync::atomic::Ordering::SeqCst) {
                    signal(pid, rustix::process::Signal::KILL);
                }
                killed
            })
        };
        let script = format!("echo $$ >> '{}'; kill -STOP $$; echo after", pids.display());
        let output = run(sh(&script), Some(&backstop()), ProcessLimits::default());
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        let output = output.unwrap();
        let kill_sent = killer.join().unwrap();
        assert_eq!(output.code, None, "{output:?}");
        assert_eq!(output.stdout, "");
        assert!(
            kill_sent.elapsed() < Duration::from_secs(2),
            "{:?}",
            kill_sent.elapsed()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_programs_fail_to_start() {
        let result = run(
            Command::new("/nonexistent/deckpilot-test"),
            None,
            ProcessLimits::default(),
        );
        assert!(matches!(result, Err(ProcessError::Spawn(_))));
    }
}
