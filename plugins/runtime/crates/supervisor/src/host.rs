//! One running plugin host process.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use deckpilot_plugin_abi::describe::PluginDescriptor;
use deckpilot_plugin_abi::frame::{FrameError, read_frame, write_frame};
use deckpilot_plugin_abi::limits::{
    MAX_FATAL_DETAIL, MAX_FRAME_TO_SUPERVISOR, MAX_HOST_CALL_REPLY, MAX_HOST_CALLS_PER_INVOCATION,
    MAX_LOAD_FRAME, MAX_MODULE_BYTES, MAX_SCRIPT_HOST_CALLS, MAX_SCRIPT_POLLS,
    MAX_STATE_HOST_CALLS,
};
use deckpilot_plugin_abi::protocol::{
    Enforcement, FatalReason, GuestLimits, PROTOCOL_VERSION, SandboxReport, ToHost, ToSupervisor,
};
use deckpilot_plugin_abi::state::{STATE_NOT_PERMITTED, StateOutcome};
use deckpilot_plugin_abi::value::{validate_name, validate_params};
use deckpilot_plugin_abi::{ABI_VERSION, ActionOutcome, CallErrorCode, CallResult, Params};
use deckpilot_plugin_broker::{Allowed, Decision, PluginId, RunContext, Session};

use crate::process::{HostProcess, HostStdin};

/// Carries out what the broker allowed (the agent's HTTP client, storage,
/// notifications, log). Called on the supervisor's thread.
pub trait CapabilityExecutor {
    fn execute(&mut self, plugin: &PluginId, allowed: &Allowed) -> CallResult;

    /// [`CapabilityExecutor::execute`] for a call of an invocation that can
    /// be stopped: an executor whose work takes time (an HTTP request)
    /// watches `interrupt` and returns at once when it is raised (the
    /// invocation was aborted or its deadline passed), dropping whatever
    /// the work would still have produced. The default ignores it.
    fn execute_interruptible(
        &mut self,
        plugin: &PluginId,
        allowed: &Allowed,
        interrupt: &CallInterrupt,
    ) -> CallResult {
        let _ = interrupt;
        self.execute(plugin, allowed)
    }

    /// What started the invocation this executor serves (G8): the broker
    /// allows `url.open` only when the user started it, and answers
    /// `run.context` with it. The default, `None`, counts as not started
    /// by the user.
    fn run_context(&self) -> Option<&RunContext> {
        None
    }

    /// The connections the invocation this executor serves is bound to
    /// (plugin API 1.14): those its parameters named, or the one the app
    /// named for its own query. The broker refuses every connection
    /// operation on another id. The default, none, binds nothing.
    fn bound_connections(&self) -> &std::collections::BTreeSet<String> {
        static NONE: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        &NONE
    }
}

/// Why a running capability call should stop: its invocation's
/// [`AbortSignal`] was raised, or the invocation's deadline passed.
#[derive(Debug, Clone)]
pub struct CallInterrupt {
    abort: Option<AbortSignal>,
    deadline: Instant,
    /// Set when the host's channel closed (it exited or crashed).
    exited: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl CallInterrupt {
    pub fn new(abort: Option<AbortSignal>, deadline: Instant) -> Self {
        Self {
            abort,
            deadline,
            exited: None,
        }
    }

    /// The same interrupt, also raised when the host's channel closes
    /// (`exited` is set by the reader of its channel).
    #[must_use]
    pub fn with_host_exit(mut self, exited: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.exited = Some(exited);
        self
    }

    /// Whether the call should stop now.
    pub fn is_raised(&self) -> bool {
        self.is_aborted() || self.host_exited() || Instant::now() >= self.deadline
    }

    /// Whether the plugin's host exited (or crashed) while the call ran: no
    /// answer can reach the guest any more.
    pub fn host_exited(&self) -> bool {
        self.exited
            .as_ref()
            .is_some_and(|e| e.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Whether the invocation was aborted (cancelled), as opposed to past
    /// its deadline.
    pub fn is_aborted(&self) -> bool {
        self.abort.as_ref().is_some_and(AbortSignal::is_aborted)
    }

    /// The invocation's deadline.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

/// The program to run as the host and its arguments.
#[derive(Debug, Clone)]
pub struct HostCommand {
    pub program: PathBuf,
    /// Production: empty. Tests may pass `--no-os-sandbox`.
    pub args: Vec<OsString>,
}

/// The working directory every host gets: the file system root on Unix,
/// the system directory on Windows (readable by every AppContainer).
pub fn fixed_working_dir(program: &Path) -> PathBuf {
    let _ = program;
    #[cfg(windows)]
    {
        crate::windows::system_dir()
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/")
    }
}

impl HostCommand {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
        }
    }

    pub fn arg(mut self, a: impl Into<OsString>) -> Self {
        self.args.push(a.into());
        self
    }

    /// Starts the host: empty environment, fixed working directory, piped
    /// stdin/stdout, no stderr, no other descriptor or handle. On Windows
    /// additionally in a fresh AppContainer without capabilities and a
    /// Job Object held by the returned value (see `windows.rs`); the
    /// environment then holds only `SystemRoot`.
    pub fn spawn(&self) -> io::Result<HostProcess> {
        #[cfg(windows)]
        {
            crate::windows::spawn(&self.program, &self.args, &fixed_working_dir(&self.program))
                .map(HostProcess::from_spawned)
        }
        #[cfg(not(windows))]
        {
            self.command().spawn().map(HostProcess::from_child)
        }
    }

    #[cfg(not(windows))]
    fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args)
            .env_clear()
            .current_dir(fixed_working_dir(&self.program))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::fds::inherit_only_stdio(&mut c);
        c
    }
}

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub command: HostCommand,
    /// The verified wasm module, sent over the channel.
    pub module: Arc<[u8]>,
    pub limits: GuestLimits,
    /// Refuse a host whose `ready` reports no OS sandbox.
    pub require_sandbox: bool,
    /// Refuse a host whose `ready` reports anything but
    /// [`Enforcement::Full`] (a `partial` sandbox included). Checked on
    /// every spawn, so a restarted host is held to it too. Off by default.
    pub require_full_sandbox: bool,
    /// Spawn until `ready`.
    pub handshake_timeout: Duration,
    /// `load` until `loaded` (compilation included).
    pub load_timeout: Duration,
    /// After `shutdown`, how long to wait before killing.
    pub shutdown_grace: Duration,
    /// How long to wait for the exit status after the channel closed.
    pub reap_timeout: Duration,
    /// The manifest's action ids. When set, a module whose descriptor
    /// (`dp_describe`) lists other ids, or that has none, is refused.
    pub expected_actions: Option<BTreeSet<String>>,
    /// After an invocation was aborted ([`AbortSignal`]), how long its
    /// result may still arrive before the host is killed (design §3.7: the
    /// agent waits 2 s, then treats the plugin as non-cooperative).
    pub abort_grace: Duration,
}

/// Asks a running invocation to stop: the caller cancelled it or its
/// deadline passed. Protocol 1 has no `abort` frame and an ABI 1 guest
/// runs to completion, so an aborted invocation gets
/// [`HostConfig::abort_grace`] to deliver its result; then the host is
/// killed and the invocation fails with [`HostError::Aborted`]. The next
/// invocation starts a fresh host. A capability call that is running when
/// the signal is raised is interrupted
/// ([`CapabilityExecutor::execute_interruptible`]; its late result is
/// dropped), and every later call of the invocation is refused without
/// reaching the broker or the executor. Cheap to clone; every clone is the
/// same signal.
#[derive(Debug, Clone, Default)]
pub struct AbortSignal(Arc<std::sync::atomic::AtomicBool>);

impl AbortSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn abort(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_aborted(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// How often a running invocation looks at its [`AbortSignal`].
const ABORT_POLL: Duration = Duration::from_millis(20);

impl HostConfig {
    pub fn new(command: HostCommand, module: Arc<[u8]>) -> Self {
        Self {
            command,
            module,
            limits: GuestLimits::default(),
            require_sandbox: true,
            require_full_sandbox: false,
            handshake_timeout: Duration::from_secs(10),
            load_timeout: Duration::from_secs(10),
            shutdown_grace: Duration::from_secs(5),
            reap_timeout: Duration::from_secs(2),
            expected_actions: None,
            abort_grace: Duration::from_secs(2),
        }
    }

    /// Requires the module to implement exactly these action ids.
    pub fn expect_actions<I: IntoIterator<Item = S>, S: Into<String>>(mut self, ids: I) -> Self {
        self.expected_actions = Some(ids.into_iter().map(Into::into).collect());
        self
    }
}

#[derive(Debug)]
pub enum HostError {
    Spawn(io::Error),
    /// The module is too large to send.
    ModuleTooLarge,
    /// `ready` was missing, late, of another protocol version or malformed.
    Handshake(String),
    /// The host reports no OS sandbox and the config requires one, or a
    /// sandbox weaker than full and the config requires full
    /// (`require_full_sandbox`). The host was killed before `load`.
    SandboxMissing(SandboxReport),
    /// The host rejected the module (or died while loading it).
    LoadFailed {
        detail: String,
        status: Option<ExitStatus>,
    },
    /// The deadline passed; the host was killed.
    Timeout {
        status: Option<ExitStatus>,
    },
    /// The invocation was aborted ([`AbortSignal`]) and gave no result
    /// within [`HostConfig::abort_grace`]; the host was killed. Not a
    /// crash: the restart policy does not count it.
    Aborted {
        status: Option<ExitStatus>,
    },
    /// The host exited (trap, deadline, fuel, crash); `fatal` if it said why.
    Crashed {
        fatal: Option<(FatalReason, String)>,
        status: Option<ExitStatus>,
    },
    /// The host broke the protocol; it was killed.
    Protocol {
        detail: String,
        status: Option<ExitStatus>,
    },
    /// The module's descriptor does not list exactly the manifest's action
    /// ids (`actual` is `None` when the module has no `dp_describe`). The
    /// host was killed.
    ActionMismatch {
        expected: Vec<String>,
        actual: Option<Vec<String>>,
    },
    /// The action or parameters break ABI 1 bounds (nothing was sent).
    InvalidParams,
    /// The host is not running any more.
    NotRunning,
}

impl HostError {
    /// Whether the host process is gone because of this error (counts as a
    /// crash for the restart policy).
    pub fn host_died(&self) -> bool {
        !matches!(self, Self::InvalidParams)
    }

    /// Exit status, when one was collected.
    pub fn status(&self) -> Option<ExitStatus> {
        match self {
            Self::LoadFailed { status, .. }
            | Self::Timeout { status }
            | Self::Aborted { status }
            | Self::Crashed { status, .. }
            | Self::Protocol { status, .. } => *status,
            _ => None,
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for HostError {}

/// What the host is asked for: an action's run or a key's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Action,
    State,
}

enum Answer {
    Action(ActionOutcome),
    State(StateOutcome),
}

enum Recv {
    Msg(ToSupervisor),
    Closed,
    Malformed(String),
    Timeout,
}

/// The capability calls one action invocation may relay: the host's
/// [`MAX_HOST_CALLS_PER_INVOCATION`], or for a guest given a call budget
/// (`deckpilot.scripts`, plugin API 1.14) that budget and its poll budget,
/// clamped as the host clamps them (`EffectiveLimits::clamp`). The host
/// answers a call past a budget itself, so no more ever arrive here; one
/// more is a protocol violation.
fn action_calls(limits: &GuestLimits) -> u32 {
    match limits.host_calls {
        None => MAX_HOST_CALLS_PER_INVOCATION,
        Some(calls) => {
            calls.clamp(1, MAX_SCRIPT_HOST_CALLS)
                + limits.polls.map_or(0, |p| p.clamp(1, MAX_SCRIPT_POLLS))
        }
    }
}

/// A `fatal` message's `detail` as the supervisor keeps it: at most
/// [`MAX_FATAL_DETAIL`] characters (cut on a character boundary, the last
/// one replaced by `…` when cut), line breaks and tabs as spaces, and every
/// other control character (C0, DEL, C1) and every bidirectional or line
/// separator formatting character as U+FFFD. An honest host already sends at
/// most that many characters, but the host is assumed compromised (design
/// §4.4): it could otherwise put a whole frame (256 KiB), including action
/// parameters it was given, or terminal escape sequences into the agent's
/// logs and the user's message (#688).
fn fatal_detail(detail: &str) -> String {
    let mut shown = String::with_capacity(detail.len().min(MAX_FATAL_DETAIL));
    for (n, c) in detail.chars().enumerate() {
        if n == MAX_FATAL_DETAIL {
            shown.pop();
            shown.push('\u{2026}');
            break;
        }
        shown.push(match c {
            '\t' | '\n' | '\r' => ' ',
            c if c.is_control() || is_layout_control(c) => '\u{FFFD}',
            c => c,
        });
    }
    shown
}

/// Formatting characters that reorder or break the text around them where
/// it is shown: the bidirectional marks, embeddings, overrides and isolates
/// (Unicode `Bidi_Control`) and the line and paragraph separators.
fn is_layout_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// A running host. Dropping it kills the process.
pub struct PluginHost {
    child: HostProcess,
    stdin: Option<BufWriter<HostStdin>>,
    rx: Receiver<Result<ToSupervisor, String>>,
    /// Set by the channel's reader when it ends (the host exited).
    exited: Arc<std::sync::atomic::AtomicBool>,
    session: Session,
    sandbox: SandboxReport,
    descriptor: Option<PluginDescriptor>,
    next_invocation: u64,
    /// Calls one action invocation may relay ([`action_calls`]).
    action_calls: u32,
    reap_timeout: Duration,
    abort_grace: Duration,
    dead: bool,
}

impl fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginHost")
            .field("pid", &self.child.id())
            .field("plugin", self.session.plugin())
            .field("sandbox", &self.sandbox)
            .finish_non_exhaustive()
    }
}

impl PluginHost {
    /// Spawns the host, checks `ready`, sends the module and waits for
    /// `loaded`. `session` is the plugin's identity for every capability
    /// request that arrives on this process's channel.
    pub fn spawn(config: &HostConfig, session: Session) -> Result<Self, HostError> {
        if config.module.len() > MAX_MODULE_BYTES {
            return Err(HostError::ModuleTooLarge);
        }
        let mut child = config.command.spawn().map_err(HostError::Spawn)?;
        let stdin = child.stdin.take().map(BufWriter::new);
        let stdout = child.stdout.take();
        let (tx, rx) = mpsc::channel();
        let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Some(stdout) = stdout {
            let exited = exited.clone();
            std::thread::Builder::new()
                .name("plugin-host-reader".into())
                .spawn(move || {
                    // Whatever ends the loop, the channel is gone.
                    struct Gone(Arc<std::sync::atomic::AtomicBool>);
                    impl Drop for Gone {
                        fn drop(&mut self) {
                            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                    let _gone = Gone(exited);
                    let mut r = BufReader::new(stdout);
                    loop {
                        match read_frame::<_, ToSupervisor>(&mut r, MAX_FRAME_TO_SUPERVISOR) {
                            Ok(Some(m)) => {
                                if tx.send(Ok(m)).is_err() {
                                    return;
                                }
                            }
                            Ok(None) | Err(FrameError::Io(_)) => return,
                            Err(e) => {
                                let _ = tx.send(Err(e.to_string()));
                                return;
                            }
                        }
                    }
                })
                .map_err(HostError::Spawn)?;
        }
        let mut host = Self {
            child,
            stdin,
            rx,
            exited,
            session,
            sandbox: SandboxReport {
                mechanism: String::new(),
                enforcement: Enforcement::None,
                notes: vec![],
            },
            descriptor: None,
            next_invocation: 1,
            action_calls: action_calls(&config.limits),
            reap_timeout: config.reap_timeout,
            abort_grace: config.abort_grace,
            dead: false,
        };
        host.handshake(config)?;
        Ok(host)
    }

    fn handshake(&mut self, config: &HostConfig) -> Result<(), HostError> {
        let deadline = Instant::now() + config.handshake_timeout;
        match self.recv(deadline) {
            Recv::Msg(ToSupervisor::Ready {
                protocol, sandbox, ..
            }) => {
                if protocol != PROTOCOL_VERSION {
                    return Err(self.fail_handshake(format!("protocol {protocol}")));
                }
                let refused = match sandbox.enforcement {
                    Enforcement::Full => false,
                    Enforcement::Partial => config.require_full_sandbox,
                    Enforcement::None => config.require_sandbox || config.require_full_sandbox,
                };
                if refused {
                    self.kill();
                    return Err(HostError::SandboxMissing(sandbox));
                }
                self.sandbox = sandbox;
            }
            Recv::Msg(other) => {
                return Err(self.fail_handshake(format!("expected ready, got {}", kind(&other))));
            }
            Recv::Timeout => return Err(self.fail_handshake("no ready before the deadline".into())),
            Recv::Closed => {
                let status = self.reap();
                return Err(HostError::Handshake(format!(
                    "host exited before ready ({status:?})"
                )));
            }
            Recv::Malformed(e) => return Err(self.fail_handshake(e)),
        }

        let load = ToHost::Load {
            abi_version: ABI_VERSION,
            module: config.module.to_vec(),
            limits: config.limits.clone(),
        };
        if let Err(e) = self.send(&load, MAX_LOAD_FRAME) {
            let status = self.reap();
            return Err(HostError::LoadFailed { detail: e, status });
        }
        let deadline = Instant::now() + config.load_timeout;
        match self.recv(deadline) {
            Recv::Msg(ToSupervisor::Loaded {
                abi_version,
                descriptor,
            }) if abi_version == ABI_VERSION => {
                // The host is assumed compromised: re-check, then compare
                // with the manifest's action ids (design §6.1).
                if descriptor.as_ref().is_some_and(|d| d.validate().is_err()) {
                    return Err(self.protocol("invalid descriptor".into()));
                }
                if let Some(expected) = &config.expected_actions {
                    let actual = descriptor.as_ref().map(PluginDescriptor::action_ids);
                    let matches = actual.is_some_and(|ids| {
                        ids.len() == expected.len() && ids.iter().all(|id| expected.contains(*id))
                    });
                    if !matches {
                        self.kill();
                        return Err(HostError::ActionMismatch {
                            expected: expected.iter().cloned().collect(),
                            actual: descriptor
                                .map(|d| d.actions.into_iter().map(|a| a.id).collect()),
                        });
                    }
                }
                self.descriptor = descriptor;
                Ok(())
            }
            Recv::Msg(ToSupervisor::Fatal { reason, detail }) => {
                let status = self.reap();
                Err(HostError::LoadFailed {
                    detail: format!("{reason:?}: {}", fatal_detail(&detail)),
                    status,
                })
            }
            Recv::Closed => {
                let status = self.reap();
                Err(HostError::LoadFailed {
                    detail: "host exited while loading".into(),
                    status,
                })
            }
            Recv::Timeout => {
                self.kill();
                Err(HostError::Timeout {
                    status: self.child.try_wait().ok().flatten(),
                })
            }
            Recv::Msg(other) => {
                Err(self.protocol(format!("expected loaded, got {}", kind(&other))))
            }
            Recv::Malformed(e) => Err(self.protocol(e)),
        }
    }

    fn fail_handshake(&mut self, detail: String) -> HostError {
        self.kill();
        HostError::Handshake(detail)
    }

    pub fn sandbox(&self) -> &SandboxReport {
        &self.sandbox
    }

    /// The module's descriptor from `loaded`, if it has `dp_describe`.
    pub fn descriptor(&self) -> Option<&PluginDescriptor> {
        self.descriptor.as_ref()
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn plugin(&self) -> &PluginId {
        self.session.plugin()
    }

    pub fn is_running(&self) -> bool {
        !self.dead
    }

    /// Runs one action. `timeout` is wall clock for the whole invocation,
    /// capability calls included; on expiry the host is killed.
    pub fn invoke(
        &mut self,
        action: &str,
        params: &Params,
        timeout: Duration,
        executor: &mut dyn CapabilityExecutor,
    ) -> Result<ActionOutcome, HostError> {
        self.invoke_abortable(action, params, timeout, executor, None)
    }

    /// [`PluginHost::invoke`] that also stops when `abort` is raised: the
    /// result may still arrive within [`HostConfig::abort_grace`]; after
    /// that the host is killed ([`HostError::Aborted`]).
    pub fn invoke_abortable(
        &mut self,
        action: &str,
        params: &Params,
        timeout: Duration,
        executor: &mut dyn CapabilityExecutor,
        abort: Option<&AbortSignal>,
    ) -> Result<ActionOutcome, HostError> {
        match self.run(Ask::Action, action, params, timeout, executor, abort)? {
            Answer::Action(outcome) => Ok(outcome),
            Answer::State(_) => Err(self.protocol("a state for an invocation".into())),
        }
    }

    /// Asks the plugin for the state of a key bound to `action` with
    /// `params` (`dp_state`, plugin API 1.2). Refused without reaching
    /// the host unless the plugin may report key state
    /// ([`Session::authorize_key_state`]). Inside the call the broker
    /// answers only reads ([`Session::authorize_state`]), at most
    /// [`MAX_STATE_HOST_CALLS`] of them. `timeout` and `abort` are those
    /// of [`PluginHost::invoke_abortable`]: a state call that outlives its
    /// time is a host that is killed.
    pub fn key_state(
        &mut self,
        action: &str,
        params: &Params,
        timeout: Duration,
        executor: &mut dyn CapabilityExecutor,
        abort: Option<&AbortSignal>,
    ) -> Result<StateOutcome, HostError> {
        if self.dead {
            return Err(HostError::NotRunning);
        }
        if let Err(reason) = self.session.authorize_key_state() {
            return Ok(StateOutcome::failed(
                STATE_NOT_PERMITTED,
                format!("key state: {reason}"),
            ));
        }
        match self.run(Ask::State, action, params, timeout, executor, abort)? {
            Answer::State(outcome) => Ok(outcome),
            Answer::Action(_) => Err(self.protocol("a result for a state call".into())),
        }
    }

    fn run(
        &mut self,
        ask: Ask,
        action: &str,
        params: &Params,
        timeout: Duration,
        executor: &mut dyn CapabilityExecutor,
        abort: Option<&AbortSignal>,
    ) -> Result<Answer, HostError> {
        if self.dead {
            return Err(HostError::NotRunning);
        }
        if validate_name(action).is_err() || validate_params(params).is_err() {
            return Err(HostError::InvalidParams);
        }
        let deadline = Instant::now() + timeout;
        let id = self.next_invocation;
        self.next_invocation += 1;
        let msg = match ask {
            Ask::Action => ToHost::Invoke {
                invocation_id: id,
                action: action.to_owned(),
                params: params.clone(),
            },
            Ask::State => ToHost::State {
                invocation_id: id,
                action: action.to_owned(),
                params: params.clone(),
            },
        };
        let most_calls = match ask {
            Ask::Action => self.action_calls,
            Ask::State => MAX_STATE_HOST_CALLS,
        };
        if let Err(e) = self.send(&msg, deckpilot_plugin_abi::limits::MAX_FRAME_TO_HOST) {
            return Err(self.after_send_failure(e));
        }
        let mut last_call = 0u64;
        // When the invocation was aborted, the end of its grace period.
        let mut abort_at: Option<Instant> = None;
        loop {
            if abort_at.is_none() && abort.is_some_and(AbortSignal::is_aborted) {
                abort_at = Some(Instant::now() + self.abort_grace);
            }
            // Past the deadline (a capability call may have used it up):
            // nothing that is still queued is looked at.
            if Instant::now() >= deadline {
                self.kill();
                return Err(HostError::Timeout {
                    status: self.child.try_wait().ok().flatten(),
                });
            }
            let until = match (abort, abort_at) {
                (_, Some(at)) => deadline.min(at),
                (Some(_), None) => deadline.min(Instant::now() + ABORT_POLL),
                (None, None) => deadline,
            };
            match self.recv(until) {
                Recv::Msg(ToSupervisor::Call {
                    invocation_id,
                    call_id,
                    request,
                }) => {
                    if invocation_id != id || call_id != last_call + 1 {
                        return Err(
                            self.protocol("call for another invocation or out of order".into())
                        );
                    }
                    last_call = call_id;
                    if call_id > u64::from(most_calls) {
                        return Err(self.protocol("too many capability calls".into()));
                    }
                    let interrupt = CallInterrupt::new(abort.cloned(), deadline)
                        .with_host_exit(self.exited.clone());
                    // An aborted invocation gets no more capabilities: no
                    // request, publish or notification after the abort.
                    let result = if interrupt.is_aborted() {
                        CallResult::error(
                            CallErrorCode::Unavailable,
                            "the action was cancelled; no further capability calls are carried out",
                        )
                    } else {
                        // Identity is the session bound to this process;
                        // grants are read now, so a permission revoked
                        // while the invocation runs denies this call. The
                        // run context is the executor's, never the guest's.
                        // A state call only reads, whatever the host
                        // relays.
                        let decision = match ask {
                            Ask::Action => self.session.authorize_bound(
                                &request,
                                executor.run_context(),
                                executor.bound_connections(),
                            ),
                            Ask::State => self.session.authorize_state_bound(
                                &request,
                                executor.run_context(),
                                executor.bound_connections(),
                            ),
                        };
                        match decision {
                            Decision::Allow(allowed) => {
                                let r = executor.execute_interruptible(
                                    self.session.plugin(),
                                    &allowed,
                                    &interrupt,
                                );
                                // What a call returns after the abort (or
                                // the deadline) is dropped, never given to
                                // the guest.
                                if interrupt.is_raised() {
                                    CallResult::error(
                                        CallErrorCode::Unavailable,
                                        "the action was cancelled or ran out of time; the call \
                                         was stopped",
                                    )
                                } else {
                                    bound_reply(r)
                                }
                            }
                            Decision::Deny(reason) => CallResult::error_with_kind(
                                reason.call_error_code(),
                                reason.to_string(),
                                reason.network_kind(),
                            ),
                        }
                    };
                    let reply = ToHost::Reply {
                        invocation_id: id,
                        call_id,
                        result,
                    };
                    if let Err(e) =
                        self.send(&reply, deckpilot_plugin_abi::limits::MAX_FRAME_TO_HOST)
                    {
                        return Err(self.after_send_failure(e));
                    }
                }
                Recv::Msg(ToSupervisor::Result {
                    invocation_id,
                    outcome,
                }) if invocation_id == id && ask == Ask::Action => {
                    // The host is assumed compromised: re-check the bounds.
                    return Ok(Answer::Action(match outcome.validate() {
                        Ok(()) => outcome,
                        Err(_) => ActionOutcome::failed("invalid-result", "result breaks a bound"),
                    }));
                }
                Recv::Msg(ToSupervisor::StateResult {
                    invocation_id,
                    outcome,
                }) if invocation_id == id && ask == Ask::State => {
                    // Checked again here, for the same reason.
                    return Ok(Answer::State(outcome.checked()));
                }
                Recv::Msg(ToSupervisor::Fatal { reason, detail }) => {
                    let status = self.reap();
                    return Err(HostError::Crashed {
                        fatal: Some((reason, fatal_detail(&detail))),
                        status,
                    });
                }
                Recv::Msg(other) => {
                    return Err(self.protocol(format!("unexpected {}", kind(&other))));
                }
                Recv::Closed => {
                    let status = self.reap();
                    return Err(HostError::Crashed {
                        fatal: None,
                        status,
                    });
                }
                Recv::Malformed(e) => return Err(self.protocol(e)),
                Recv::Timeout => {
                    let now = Instant::now();
                    if let Some(at) = abort_at
                        && now >= at
                        && at <= deadline
                    {
                        self.kill();
                        return Err(HostError::Aborted {
                            status: self.child.try_wait().ok().flatten(),
                        });
                    }
                    if now < deadline {
                        // Only a look at the abort signal.
                        continue;
                    }
                    self.kill();
                    return Err(HostError::Timeout {
                        status: self.child.try_wait().ok().flatten(),
                    });
                }
            }
        }
    }

    /// Asks the host to exit; kills it after `grace`. Returns its status.
    pub fn shutdown(mut self, grace: Duration) -> Option<ExitStatus> {
        if !self.dead {
            let _ = self.send(&ToHost::Shutdown {}, 1024);
        }
        self.stdin = None; // EOF also ends the host
        let status = wait_for(&mut self.child, grace);
        if status.is_none() {
            self.kill();
        }
        self.dead = true;
        status.or_else(|| self.child.try_wait().ok().flatten())
    }

    /// Kills the host now.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.stdin = None;
        self.dead = true;
    }

    fn send(&mut self, msg: &ToHost, max: usize) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("channel closed".into());
        };
        write_frame(stdin, msg, max).map_err(|e| e.to_string())
    }

    /// A write to the host failed: it has (almost certainly) exited.
    fn after_send_failure(&mut self, _detail: String) -> HostError {
        let status = self.reap();
        HostError::Crashed {
            fatal: None,
            status,
        }
    }

    fn recv(&mut self, deadline: Instant) -> Recv {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.rx.recv_timeout(left) {
            Ok(Ok(m)) => Recv::Msg(m),
            Ok(Err(e)) => Recv::Malformed(e),
            Err(RecvTimeoutError::Timeout) => Recv::Timeout,
            Err(RecvTimeoutError::Disconnected) => Recv::Closed,
        }
    }

    fn protocol(&mut self, detail: String) -> HostError {
        self.kill();
        HostError::Protocol {
            detail,
            status: self.child.try_wait().ok().flatten(),
        }
    }

    /// The channel closed: collect the exit status, killing the process if
    /// it does not exit on its own.
    fn reap(&mut self) -> Option<ExitStatus> {
        self.stdin = None;
        self.dead = true;
        let status = wait_for(&mut self.child, self.reap_timeout);
        if status.is_some() {
            return status;
        }
        let _ = self.child.kill();
        self.child.wait().ok()
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        if !self.dead {
            self.kill();
        }
    }
}

fn wait_for(child: &mut HostProcess, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => return None,
        }
    }
}

fn bound_reply(r: CallResult) -> CallResult {
    let len = serde_json::to_vec(&r)
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if len > MAX_HOST_CALL_REPLY {
        CallResult::error(CallErrorCode::Failed, "reply too large")
    } else {
        r
    }
}

fn kind(m: &ToSupervisor) -> &'static str {
    match m {
        ToSupervisor::Ready { .. } => "ready",
        ToSupervisor::Loaded { .. } => "loaded",
        ToSupervisor::Call { .. } => "call",
        ToSupervisor::Result { .. } => "result",
        ToSupervisor::StateResult { .. } => "stateResult",
        ToSupervisor::Fatal { .. } => "fatal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fatal_detail_keeps_a_short_clean_detail() {
        assert_eq!(fatal_detail("trap: unreachable"), "trap: unreachable");
        assert_eq!(fatal_detail(""), "");
        let full = "a".repeat(MAX_FATAL_DETAIL);
        assert_eq!(fatal_detail(&full), full);
    }

    #[test]
    fn fatal_detail_is_cut_to_the_cap_on_a_character_boundary() {
        // Two-, three- and four-byte characters, so that a byte cut would
        // split one.
        for c in ['a', 'ż', '€', '🦀'] {
            let long: String = std::iter::repeat_n(c, MAX_FATAL_DETAIL * 3).collect();
            let shown = fatal_detail(&long);
            assert_eq!(shown.chars().count(), MAX_FATAL_DETAIL, "{c}");
            assert!(shown.ends_with('\u{2026}'), "{c}");
            assert!(
                shown
                    .chars()
                    .take(MAX_FATAL_DETAIL - 1)
                    .all(|shown| shown == c),
                "{c}"
            );
        }
        let over = "b".repeat(MAX_FATAL_DETAIL + 1);
        let shown = fatal_detail(&over);
        assert_eq!(shown.chars().count(), MAX_FATAL_DETAIL);
        assert_eq!(
            shown,
            format!("{}\u{2026}", "b".repeat(MAX_FATAL_DETAIL - 1))
        );
    }

    #[test]
    fn fatal_detail_has_no_control_characters() {
        let hostile = "a\nb\r\nc\td\u{1b}[31mred\u{1b}]0;title\u{7}\u{0}\u{7f}\u{85}\u{9b}x\
                       \u{202e}rtl\u{2066}iso\u{2069}\u{200f}\u{2028}\u{2029}\u{61c}";
        let shown = fatal_detail(hostile);
        assert!(
            !shown
                .chars()
                .any(|c| c.is_control() || is_layout_control(c)),
            "{shown:?}"
        );
        assert_eq!(
            shown,
            "a b  c d\u{FFFD}[31mred\u{FFFD}]0;title\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}x\
             \u{FFFD}rtl\u{FFFD}iso\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        // Ordinary non-ASCII text stays.
        assert_eq!(fatal_detail("zażółć € 🦀"), "zażółć € 🦀");
    }
}
