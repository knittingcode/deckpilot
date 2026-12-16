//! The agent's core: owns the runtime, devices and runtime state, and
//! processes commands from IPC clients, the tray and device threads on a
//! single task, so no state is shared between threads.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deckpilot_core::{
    ActionInstanceId, ActionResult, CycleDirection, Engine, EngineError, ExecutionTrigger, KeyFace,
    MachineConfig, ModuleRegistry, Os, ProfileId, ProjectId, Runtime,
};
use deckpilot_device::{
    Capability, CombinedBackend, ConnectionState, ControlId, DeviceAvailability, DeviceBackend,
    DeviceDescriptor, DeviceEvent, DeviceId, DeviceModel, ModelCatalog, mock::MockBackend,
};
use deckpilot_ipc::{
    AgentEvent, AgentPaths, AgentStatus, DeviceInfo, DistributionRecord, ErrorCode, IpcError,
    LockReason, PROTOCOL_VERSION, ProfileInfo, ProtectionMode, Request, Response, SecurityState,
    ShutdownReason, TrayState, token,
};
use deckpilot_keystore::KeyStore;
use deckpilot_storage::policy::AutoLock;
use deckpilot_storage::vault::{DatabaseState, Vault};
use deckpilot_storage::{ConfigStore, DatabaseKey, SqliteStore, StorageError};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{debug, info, warn};

use crate::autostart::Autostart;
use crate::devices::{CLOSE_TIMEOUT, DeviceIo, DeviceSignal};
use crate::instance::{InstanceLock, LockError};
use crate::render;

pub mod calls;
mod commands;
mod deck;
mod device_retry;
mod display;
mod display_redraws;
mod effect_profiles;
mod executions;
mod folders;
mod gestures;
mod interactions;
mod live_preview;
mod meetings;
#[cfg(feature = "plugins")]
pub(crate) mod plugin_calls;
#[cfg(feature = "plugins")]
pub(crate) mod plugin_projects;
#[cfg(feature = "plugins")]
pub(crate) mod plugin_scripts;
mod revisions;
mod security;
mod simulate;
mod stateful;
mod states;
mod switch;
mod triggers;
pub mod variables;
pub mod work_session;
mod work_session_faces;
mod workflow_keys;

pub use device_retry::RetryPolicy;
pub use gestures::GestureHooks;
pub use security::{AUTO_LOCK_CHECK, Clock, system_clock};
pub use stateful::{NEW_SESSION_GUARD, REPEAT_GUARD};
pub use work_session::{
    Ignored, PressContext, WorkSessionOperation, WorkSessionOutcome, WorkSessionRequest,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_BRIGHTNESS: u8 = 60;
/// How long stopping waits for the IPC server to close its connections.
const SERVER_STOP: Duration = Duration::from_secs(2);
/// How long a stopping agent waits for its terminal sessions to end.
const TERMINALS_STOP: Duration = Duration::from_secs(3);
/// How long a stopping agent waits for the programs of workflow commands
/// it stopped (a polite stop, then a forced one after 2 s).
const COMMANDS_STOP: Duration = Duration::from_secs(5);
/// How long it then waits for those it killed (their process group or job)
/// to be gone: longer than a run waits for output after its program ended
/// (`ProcessLimits::grace`, 2 s).
const COMMANDS_KILL_WAIT: Duration = Duration::from_secs(3);
/// Detached actions (plugin actions from keys and `runAction`) that may run
/// at the same time; more are refused at once. Each plugin also queues at
/// most a few invocations for its host.
const MAX_DETACHED: usize = 16;

/// Rendered key images kept for reuse (about 15 KB each at 72 x 72).
const FRAME_CACHE: usize = 256;

/// Opens the configuration application.
pub type DesktopOpener = Box<dyn Fn() -> Result<(), String> + Send>;
/// Starts the configuration application for one window (by identifier)
/// when no configuration app is connected.
pub type WindowOpener = Box<dyn Fn(&str) -> Result<(), String> + Send>;

/// Window shown when a key is pressed while the configuration is locked.
pub const UNLOCK_WINDOW: &str = "security.unlock";
/// Window with the result of the last workflow.
pub const WORKFLOW_SUMMARY_WINDOW: &str = "workflows.execution-summary";
/// Repeated key presses while locked open the prompt at most this often.
const UNLOCK_PROMPT_INTERVAL: Duration = Duration::from_secs(10);

pub struct AgentOptions {
    pub paths: AgentPaths,
    pub backend: Box<dyn DeviceBackend>,
    /// Present when running with simulated devices; enables `SimulateInput`.
    pub mock: Option<MockBackend>,
    /// How often to look for newly attached or removed devices.
    pub rescan_interval: Duration,
    pub autostart: Option<Autostart>,
    pub open_desktop: Option<DesktopOpener>,
    pub open_window: Option<WindowOpener>,
    /// The operating system's credential store for system-managed keys.
    /// `None`: not available; such databases stay locked.
    pub key_store: Option<Arc<dyn KeyStore>>,
    /// How often auto-lock conditions are checked.
    pub auto_lock_check: Duration,
    /// How long a cancelled workflow may take to stop before it is recorded
    /// as cancelled anyway (an action that cannot be interrupted is still
    /// finishing; its result is discarded).
    pub cancel_grace: Duration,
    pub clock: Clock,
    /// Detects the screen lock, where the platform allows it.
    pub screen_lock: Option<Arc<dyn deckpilot_presence::ScreenLockMonitor>>,
    /// Shows native desktop notifications. `None`: only the app's status
    /// bar shows them.
    pub notifier: Option<Arc<dyn deckpilot_core::notify::Notifier>>,
}

impl std::fmt::Debug for AgentOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentOptions")
            .field("paths", &self.paths)
            .field("backend", &self.backend.name())
            .field("rescan_interval", &self.rescan_interval)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("cannot write the client token: {0}")]
    Token(#[source] std::io::Error),
    #[error("cannot listen for clients: {0}")]
    Endpoint(#[source] std::io::Error),
}

/// Commands issued by the tray menu, and what the tray learnt about
/// itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    OpenWindow,
    SelectProfile(ProfileId),
    RefreshDevices,
    Quit,
    /// Whether the tray icon exists and is shown (`AgentStatus.tray`).
    Presence(TrayState),
}

/// The first-party plugin that provides the project context once the
/// built-in `projects` module is extracted (plugin API 1.9).
pub(crate) const PROJECTS_PLUGIN: &str = "deckpilot.projects";

/// The reason ([`IpcError::reason`]) of a project request refused while no
/// project context provider is active.
pub(crate) const PROJECTS_OFF: &str = "projectsOff";
/// `listRepositoryRemotes`: the repository's folder is not set on this
/// computer.
pub(crate) const NO_FOLDER: &str = "no-folder";

#[derive(Debug)]
pub(crate) enum Command {
    Request {
        request: Request,
        reply: oneshot::Sender<Result<Response, IpcError>>,
    },
    Tray(TrayCommand),
    /// The system key was read (or a configuration set up) on a blocking
    /// thread.
    SystemKey(security::KeyOutcome),
    /// Try to read the system key again after the store was unreachable.
    RetrySystemKey,
    /// Progress or the end of a workflow running in the background.
    Execution(executions::ExecutionUpdate),
    /// A module's answer for a key's live state.
    ButtonState(states::StateUpdate),
    /// Read the shared variables again and announce the changed ones, as
    /// a reload does for them alone (tests: values that change in a storm).
    #[cfg(feature = "test-hooks")]
    ReloadVariables,
    /// A part of DeckPilot observed an occurrence of a named event
    /// ([`Agent::host_event`]).
    HostEvent {
        source: String,
        id: String,
        /// What the source says about the occurrence (a Wait for Event's
        /// `match`); never secrets.
        fields: std::collections::BTreeMap<String, String>,
    },
    /// A run's snapshot before or after a node that acts
    /// ([`commands::Journal`]); `stored` is answered with whether it is
    /// stored.
    Checkpoint {
        execution: deckpilot_core::ExecutionId,
        snapshot: Box<deckpilot_core::graph::RunSnapshot>,
        stored: std::sync::mpsc::Sender<bool>,
    },
    /// The user allowed this executable for a workflow's Run Command: it
    /// joins the terminal allow-list in the database.
    AllowExecutable(std::path::PathBuf),
    /// Panic in the main loop (tests: a fatal agent failure ends the
    /// process, `crash.rs`).
    #[cfg(feature = "test-hooks")]
    Panic,
    /// A connection watches the live states of these actions' keys
    /// (`watchKeyStates`); none: it stopped or closed.
    WatchKeyStates {
        viewer: u64,
        profile: Option<ProfileId>,
        actions: Vec<ActionInstanceId>,
        reply: Option<oneshot::Sender<Response>>,
    },
    /// A live preview request of the connection `viewer` (protocol 16).
    LivePreview {
        viewer: u64,
        request: Request,
        reply: oneshot::Sender<Result<Response, IpcError>>,
    },
    /// A Calls page preview request of connection `viewer` (`server.rs`).
    CallsPreview {
        viewer: u64,
        request: Request,
        reply: oneshot::Sender<Result<Response, IpcError>>,
    },
    /// The connection `viewer` closed: its Calls previews end.
    CallsPreviewClosed {
        viewer: u64,
    },
    /// The connection `viewer` closed: its live preview sessions end.
    LivePreviewClosed {
        viewer: u64,
    },
    /// The installed plugins or their availability changed: their modules
    /// are registered again.
    PluginsChanged,
    /// A detached action (a plugin's, from a key or `runAction`) finished
    /// on its own thread.
    DetachedFinished {
        action: ActionInstanceId,
        name: String,
        result: Result<ActionResult, deckpilot_core::EngineError>,
        reply: Option<oneshot::Sender<Result<Response, IpcError>>>,
        /// The folder the key that started it is in (`folders.rs`).
        hold: Option<deckpilot_core::FolderHold>,
        /// The return session of a suspended device it counts for
        /// (`calls.rs`).
        calls: Option<calls::CallsRun>,
    },
    /// A plugin's project operation or profile read (plugin API 1.9, X6
    /// and X9), which the broker allowed, from its lane thread.
    #[cfg(feature = "plugins")]
    PluginProject {
        plugin: String,
        call: plugin_projects::ProjectCall,
        reply: std::sync::mpsc::SyncSender<plugin_projects::ProjectReply>,
    },
    /// The Calls plugin's `call.state` or `call.control` (plugin API
    /// 1.16), which the broker allowed, from its lane thread. A control is
    /// answered once confirmed.
    #[cfg(feature = "plugins")]
    PluginCall {
        plugin: String,
        call: plugin_calls::CallsCall,
        reply: std::sync::mpsc::SyncSender<plugin_calls::CallsReply>,
        /// Whether the lane still waits, and until when.
        pending: plugin_calls::Pending,
    },
    /// A script run's question to the script store (plugin API 1.14),
    /// from its lane thread.
    #[cfg(feature = "plugins")]
    PluginScript {
        query: plugin_scripts::ScriptQuery,
        reply: std::sync::mpsc::SyncSender<plugin_scripts::ScriptAnswer>,
    },
    /// A work session operation from a test (the keys call the service
    /// directly). `press: None` is a press now, in the current state.
    #[cfg(feature = "test-hooks")]
    WorkSession {
        operation: WorkSessionOperation,
        gesture: deckpilot_core::gesture::Gesture,
        press: Option<PressContext>,
        reply: oneshot::Sender<WorkSessionOutcome>,
    },
    /// A tagged run "ended" with `canFinish` (`None`: it failed), e.g. a
    /// late result of an older verification.
    /// When the elapsed time on work session keys is redrawn next.
    /// Installs Calls with the mock provider (tests).
    #[cfg(feature = "test-hooks")]
    CallsInstallMock {
        mock: Box<dyn calls::Provider>,
        /// The parameters of "Back to work" in the templates.
        back: deckpilot_core::ActionParameters,
        /// The consent the test grants.
        consent: deckpilot_calls::provider::ConsentState,
        reply: oneshot::Sender<()>,
    },
    /// Edits the installed mock provider (tests).
    #[cfg(feature = "test-hooks")]
    CallsMock {
        edit: calls::CallsMockEdit,
        reply: oneshot::Sender<()>,
    },
    /// The next seeds of a managed layout fail as if busy (tests).
    #[cfg(feature = "test-hooks")]
    CallsFailSeeds {
        count: u32,
        reply: oneshot::Sender<()>,
    },
    /// What Calls shows (tests).
    #[cfg(feature = "test-hooks")]
    CallsView {
        reply: oneshot::Sender<calls::CallsView>,
    },
    /// Key effects of these devices were set, cleared or ended
    /// (`effects.rs`): their keys are drawn again.
    KeyEffectsChanged(deckpilot_core::key_effects::Changed),
    /// Key effects of these devices ended by themselves (`effects.rs`):
    /// watchers are told; nothing is drawn (the animators already did).
    KeyEffectsEnded(deckpilot_core::key_effects::Changed),
    #[cfg(feature = "test-hooks")]
    WorkSessionFaceDue {
        reply: oneshot::Sender<Option<i64>>,
    },
    #[cfg(feature = "test-hooks")]
    WorkSessionRunEnded {
        purpose: work_session::RunPurpose,
        can_finish: Option<bool>,
        reply: oneshot::Sender<()>,
    },
}

/// A redraw that takes longer is logged with its key count.
const SLOW_REDRAW: Duration = Duration::from_millis(8);

/// Cloneable access to a running agent.
#[derive(Debug, Clone)]
pub struct AgentHandle {
    commands: mpsc::UnboundedSender<Command>,
    events: broadcast::Sender<AgentEvent>,
    /// Plugin progress and state (protocol 10, `subscribePluginEvents`).
    plugin_events: broadcast::Sender<deckpilot_ipc::plugins::PluginEvent>,
    /// Watched key states that changed (protocol 11, `watchKeyStates`).
    key_states: broadcast::Sender<Vec<deckpilot_ipc::KeyStateEntry>>,
    /// Live preview messages, with the connection they are for (protocol
    /// 16).
    pub(crate) live_preview:
        broadcast::Sender<(u64, deckpilot_ipc::live_preview::LivePreviewEvent)>,
    /// Open plugin dialogs and the app connections that show them
    /// (protocol 12).
    pub(crate) plugin_dialogs: Arc<crate::plugin_dialogs::PluginDialogs>,
    pub(crate) desktop_clients: Arc<AtomicUsize>,
    /// Interactive terminal sessions (protocol 23), owned by the agent and
    /// served by the connections themselves (`server.rs`).
    pub(crate) terminals: Arc<crate::terminal::Terminals>,
    work_session: watch::Receiver<deckpilot_core::work_session::WorkSessionSnapshot>,
    /// How many redraws variable changes caused (`display_redraws.rs`).
    variable_redraws: Arc<AtomicUsize>,
    /// Every key effect (`effects.rs`).
    key_effects: crate::effects::SharedEffects,
    /// Devices whose key effects changed (protocol 28, `watchKeyEffects`).
    key_effects_changed: broadcast::Sender<deckpilot_core::key_effects::Changed>,
    /// The user's key appearance profiles as stored, for actions that name
    /// one (`effects.rs`, `StoredProfiles`).
    stored_profiles: crate::effects::StoredProfiles,
}

impl AgentHandle {
    /// The user's key appearance profile `id` as actions see it now (the
    /// agent's copy of its store; diagnostics and tests).
    pub fn stored_effect_profile(
        &self,
        id: &deckpilot_core::key_effects::EffectProfileId,
    ) -> Option<deckpilot_core::key_effects::EffectProfile> {
        deckpilot_core::key_effects::EffectProfiles::profile(&self.stored_profiles, id)
    }

    /// Starts and stops key effects (`docs/key-effects.md`); bind it to a
    /// run's trigger key with [`crate::effects::KeyEffectsHandle::with_trigger`].
    pub fn key_effects(&self) -> crate::effects::KeyEffectsHandle {
        crate::effects::KeyEffectsHandle::new(self.key_effects.clone(), self.commands.clone())
    }

    pub async fn request(&self, request: Request) -> Result<Response, IpcError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::Request { request, reply })
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))?;
        response
            .await
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))?
    }

    pub fn tray(&self, command: TrayCommand) {
        let _ = self.commands.send(Command::Tray(command));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.events.subscribe()
    }

    /// Announces `keys` as changed variables, as a plugin publishing values
    /// does (tests).
    #[cfg(feature = "test-hooks")]
    pub fn publish_variables_changed(&self, keys: Vec<String>) {
        let _ = self
            .events
            .send(AgentEvent::SharedVariablesChanged { keys });
    }

    /// Reports an occurrence `id` of the event `source` (e.g.
    /// `calls.callEnded`): workflows with an event trigger for it start,
    /// once per occurrence (`docs/workflow-graphs.md`, "Event triggers").
    /// Only for occurrences that really happened.
    pub fn host_event(&self, source: impl Into<String>, id: impl Into<String>) {
        self.host_event_with(source, id, std::collections::BTreeMap::new());
    }

    /// [`AgentHandle::host_event`] with what the source says about the
    /// occurrence (fields a Wait for Event's `match` compares).
    pub fn host_event_with(
        &self,
        source: impl Into<String>,
        id: impl Into<String>,
        fields: std::collections::BTreeMap<String, String>,
    ) {
        let _ = self.commands.send(Command::HostEvent {
            source: source.into(),
            id: id.into(),
            fields,
        });
    }

    /// Reads the shared variables again and announces the changed ones
    /// (tests: a value that changes, as a plugin's would).
    #[cfg(feature = "test-hooks")]
    pub fn reload_variables(&self) {
        let _ = self.commands.send(Command::ReloadVariables);
    }

    /// Makes the main loop panic (tests:
    /// `crash::testing::PANIC_AFTER_START_ENV`).
    #[cfg(feature = "test-hooks")]
    pub fn panic_main_loop(&self) {
        let _ = self.commands.send(Command::Panic);
    }

    /// How many redraws variable changes caused so far (tests).
    #[cfg(feature = "test-hooks")]
    pub fn variable_redraws(&self) -> usize {
        self.variable_redraws
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Watches the key states of `actions` of `profile` for the connection
    /// `viewer` (replacing what it watched); answers with what the keys
    /// show now.
    pub async fn watch_key_states(
        &self,
        viewer: u64,
        profile: ProfileId,
        actions: Vec<ActionInstanceId>,
    ) -> Result<Response, IpcError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::WatchKeyStates {
                viewer,
                profile: Some(profile),
                actions,
                reply: Some(reply),
            })
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))?;
        response
            .await
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))
    }

    /// The connection `viewer` closed: its watch ends.
    pub fn unwatch_key_states(&self, viewer: u64) {
        let _ = self.commands.send(Command::WatchKeyStates {
            viewer,
            profile: None,
            actions: Vec::new(),
            reply: None,
        });
    }

    /// A live preview request (protocol 16) of the connection `viewer`,
    /// which owns the sessions it begins.
    pub async fn live_preview(&self, viewer: u64, request: Request) -> Result<Response, IpcError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::LivePreview {
                viewer,
                request,
                reply,
            })
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))?;
        response
            .await
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))?
    }

    /// A Calls page preview request of connection `viewer`.
    pub async fn calls_preview(&self, viewer: u64, request: Request) -> Result<Response, IpcError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::CallsPreview {
                viewer,
                request,
                reply,
            })
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))?;
        response
            .await
            .map_err(|_| IpcError::new(ErrorCode::Failed, "agent is shutting down"))?
    }

    /// The connection `viewer` closed: its Calls previews end.
    pub fn calls_preview_closed(&self, viewer: u64) {
        let _ = self.commands.send(Command::CallsPreviewClosed { viewer });
    }

    /// The connection `viewer` closed: its live preview sessions end and
    /// their devices show the saved configuration again.
    pub fn live_preview_closed(&self, viewer: u64) {
        let _ = self.commands.send(Command::LivePreviewClosed { viewer });
    }

    pub fn subscribe_live_preview(
        &self,
    ) -> broadcast::Receiver<(u64, deckpilot_ipc::live_preview::LivePreviewEvent)> {
        self.live_preview.subscribe()
    }

    pub fn subscribe_key_states(&self) -> broadcast::Receiver<Vec<deckpilot_ipc::KeyStateEntry>> {
        self.key_states.subscribe()
    }

    /// Devices whose key effects were set, cleared or ended (protocol 28).
    pub fn subscribe_key_effects(
        &self,
    ) -> broadcast::Receiver<deckpilot_core::key_effects::Changed> {
        self.key_effects_changed.subscribe()
    }

    /// The effect drawn on each key of `page` of `layout` on `device` now
    /// (`watchKeyEffects`): one short lock, no device is touched. Hidden
    /// effects (another page shown) are listed too: the app's mirror
    /// shows the page the editor shows.
    pub fn key_effects_on(
        &self,
        device: &deckpilot_device::DeviceId,
        layout: deckpilot_core::LayoutId,
        page: deckpilot_core::PageId,
    ) -> Vec<deckpilot_ipc::key_effects::KeyEffectEntry> {
        let state = self.key_effects.lock();
        let now = state.now();
        state
            .registry
            .visible(device, Some((layout, page)), now)
            .into_iter()
            .filter_map(|(control, effects)| {
                deckpilot_core::key_effects::top(&effects, now).map(|effect| {
                    deckpilot_ipc::key_effects::KeyEffectEntry::of(control, effect, now)
                })
            })
            .collect()
    }

    pub fn subscribe_plugins(&self) -> broadcast::Receiver<deckpilot_ipc::plugins::PluginEvent> {
        self.plugin_events.subscribe()
    }

    /// Opens plugin dialog `id` for `plugin` as an executor would, with
    /// an answer check that accepts a plain confirmation only; `false` when
    /// no app shows plugin dialogs or the plugin has one open. The answer
    /// arrives on the returned receiver as the plugin's result JSON
    /// (`None` for a cancellation). Tests only.
    #[cfg(feature = "test-hooks")]
    pub fn open_plugin_dialog(
        &self,
        id: &str,
        plugin: &str,
        spec: deckpilot_ipc::plugin_dialogs::DialogSpec,
    ) -> Option<std::sync::mpsc::Receiver<Option<serde_json::Value>>> {
        use crate::plugin_dialogs::Outcome;
        let check: crate::plugin_dialogs::AnswerCheck =
            Box::new(|values, selected| match (values, selected) {
                (None, None) => Ok(serde_json::json!({"outcome": "confirmed"})),
                _ => Err("the answer does not fit the dialog".into()),
            });
        let outcome = self
            .plugin_dialogs
            .open(id.to_owned(), plugin, "Test plugin", spec, check)
            .ok()?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(match outcome.recv() {
                Ok(Outcome::Confirmed(value)) => Some(value),
                _ => None,
            });
        });
        Some(rx)
    }

    /// A plugin's project operation as its executor asks the agent
    /// (plugin API 1.9, after the broker and the executor allowed it):
    /// `op` is `current`, `list`, `select` (`arg`: the project id), `cycle`
    /// (`arg`: `next` or `previous`, wrapping) or `profile`. The answer's
    /// project id (`None` for `list`, `profile` and no current project), or
    /// the refusal's reason code. Tests only.
    #[cfg(all(feature = "test-hooks", feature = "plugins"))]
    pub async fn plugin_project(
        &self,
        plugin: &str,
        op: &str,
        arg: Option<&str>,
    ) -> Result<Option<String>, String> {
        use plugin_projects::{ProjectAnswer, ProjectCall, ProjectHost};
        let call = match op {
            "current" => ProjectCall::Current,
            "list" => ProjectCall::List,
            "select" => ProjectCall::Select {
                id: arg.unwrap_or_default().to_owned(),
            },
            "cycle" => ProjectCall::Cycle {
                direction: if arg == Some("previous") {
                    CycleDirection::Previous
                } else {
                    CycleDirection::Next
                },
                wrap: true,
            },
            _ => ProjectCall::Profile,
        };
        let host = plugin_projects::AgentProjects::new(self.commands.clone());
        let plugin = plugin.to_owned();
        let answer = tokio::task::spawn_blocking(move || host.call(&plugin, call))
            .await
            .map_err(|e| e.to_string())?;
        match answer {
            Ok(ProjectAnswer::Current(project)) => Ok(project.map(|p| p.id)),
            Ok(ProjectAnswer::Switched { to, .. }) => Ok(Some(to.id)),
            Ok(
                ProjectAnswer::List(_)
                | ProjectAnswer::Profile { .. }
                | ProjectAnswer::Repository(_),
            ) => Ok(None),
            Err(refusal) => Err(refusal.code.to_owned()),
        }
    }

    /// The Calls plugin's operation as its executor asks the agent (plugin
    /// API 1.16, after the broker and the executor allowed it): `None` is
    /// `call.state`, `Some(action)` is `call.control`. The state's JSON, or
    /// the control's outcome as `"confirmed"` / `"alreadyThere"`, or the
    /// refusal's code and message. Tests only.
    #[cfg(all(feature = "test-hooks", feature = "plugins"))]
    pub async fn plugin_call(
        &self,
        plugin: &str,
        action: Option<deckpilot_plugin_abi::calls::CallAction>,
    ) -> Result<serde_json::Value, (String, String)> {
        use plugin_calls::{AgentCallsHost, CallsAnswer, CallsCall, CallsHost};
        let call = action.map_or(CallsCall::State, CallsCall::Control);
        let host = AgentCallsHost::new(self.commands.clone());
        let plugin = plugin.to_owned();
        let far = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        let answer = tokio::task::spawn_blocking(move || host.call(&plugin, call, far, &|| false))
            .await
            .map_err(|e| ("join".to_owned(), e.to_string()))?;
        match answer {
            Ok(CallsAnswer::State(state)) => Ok(serde_json::to_value(*state).unwrap_or_default()),
            Ok(CallsAnswer::Control(outcome)) => {
                Ok(serde_json::to_value(outcome).unwrap_or_default())
            }
            Err(refusal) => Err((refusal.code.to_owned(), refusal.message)),
        }
    }

    /// A `call.control` the lane already gave up on (cancelled, or told it
    /// failed) when the agent gets to it: the refusal's code and message.
    /// Tests only.
    #[cfg(all(feature = "test-hooks", feature = "plugins"))]
    pub async fn plugin_call_given_up(
        &self,
        plugin: &str,
        action: deckpilot_plugin_abi::calls::CallAction,
    ) -> Option<(String, String)> {
        use plugin_calls::{CallsCall, Pending};
        let pending = Pending::new(std::time::Instant::now() + std::time::Duration::from_secs(60));
        pending.give_up();
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.commands
            .send(Command::PluginCall {
                plugin: plugin.to_owned(),
                call: CallsCall::Control(action),
                reply,
                pending,
            })
            .ok()?;
        let answer = tokio::task::spawn_blocking(move || answer.recv().ok())
            .await
            .ok()??;
        answer.err().map(|r| (r.code.to_owned(), r.message))
    }

    /// The work session as last published; changes on every transition.
    pub fn work_session(
        &self,
    ) -> watch::Receiver<deckpilot_core::work_session::WorkSessionSnapshot> {
        self.work_session.clone()
    }

    /// Applies a work session operation as a key gesture would, pressed
    /// now in the current state (`press: None`) or as described. Tests
    /// only: no client can start, verify or finish a session (D11).
    #[cfg(feature = "test-hooks")]
    pub async fn work_session_operation(
        &self,
        operation: WorkSessionOperation,
        gesture: deckpilot_core::gesture::Gesture,
        press: Option<PressContext>,
    ) -> Option<WorkSessionOutcome> {
        let (reply, outcome) = oneshot::channel();
        self.commands
            .send(Command::WorkSession {
                operation,
                gesture,
                press,
                reply,
            })
            .ok()?;
        outcome.await.ok()
    }

    /// Installs Calls with the mock provider (tests): the only way Calls
    /// runs in this build.
    #[cfg(feature = "test-hooks")]
    pub async fn install_calls_mock(
        &self,
        mock: deckpilot_calls::testing::MockProvider,
        back: deckpilot_core::ActionParameters,
    ) {
        let full = deckpilot_calls::provider::ConsentState {
            observe: true,
            control: true,
            titles: false,
        };
        self.install_calls_mock_with(mock, back, full).await;
    }

    /// [`AgentHandle::install_calls_mock`] with the consent `consent`
    /// (tests: observe only, say).
    #[cfg(feature = "test-hooks")]
    pub async fn install_calls_mock_with(
        &self,
        mock: deckpilot_calls::testing::MockProvider,
        back: deckpilot_core::ActionParameters,
        consent: deckpilot_calls::provider::ConsentState,
    ) {
        self.install_calls_provider(mock, back, consent).await;
    }

    /// Installs Calls with `provider` (tests: the operating-system signals
    /// provider on a fixture source, say) and the consent `consent`.
    #[cfg(feature = "test-hooks")]
    pub async fn install_calls_provider(
        &self,
        provider: impl deckpilot_calls::provider::CallProvider + 'static,
        back: deckpilot_core::ActionParameters,
        consent: deckpilot_calls::provider::ConsentState,
    ) {
        let mock: Box<dyn calls::Provider> = Box::new(provider);
        let (reply, done) = oneshot::channel();
        if self
            .commands
            .send(Command::CallsInstallMock {
                mock,
                back,
                consent,
                reply,
            })
            .is_ok()
        {
            let _ = done.await;
        }
    }

    /// Edits the installed mock provider (tests), with the engine clock's
    /// now.
    #[cfg(feature = "test-hooks")]
    pub async fn calls_mock(
        &self,
        edit: impl FnOnce(&mut deckpilot_calls::testing::MockProvider, deckpilot_calls::clock::Instant)
        + Send
        + 'static,
    ) {
        let (reply, done) = oneshot::channel();
        if self
            .commands
            .send(Command::CallsMock {
                edit: calls::CallsMockEdit(Box::new(edit)),
                reply,
            })
            .is_ok()
        {
            let _ = done.await;
        }
    }

    /// The next `count` seeds of a managed Calls layout fail as if another
    /// connection held the database (tests).
    #[cfg(feature = "test-hooks")]
    pub async fn calls_fail_seeds(&self, count: u32) {
        let (reply, done) = oneshot::channel();
        if self
            .commands
            .send(Command::CallsFailSeeds { count, reply })
            .is_ok()
        {
            let _ = done.await;
        }
    }

    /// What Calls shows (tests).
    #[cfg(feature = "test-hooks")]
    pub async fn calls_view(&self) -> Option<calls::CallsView> {
        let (reply, view) = oneshot::channel();
        self.commands.send(Command::CallsView { reply }).ok()?;
        view.await.ok()
    }

    /// When the elapsed time on work session keys is redrawn next
    /// (wall-clock ms of the agent's clock); `None`: never, as no such key
    /// is shown or its timer stands. Tests only.
    #[cfg(feature = "test-hooks")]
    pub async fn work_session_face_due(&self) -> Option<i64> {
        let (reply, due) = oneshot::channel();
        self.commands
            .send(Command::WorkSessionFaceDue { reply })
            .ok()?;
        due.await.ok().flatten()
    }

    /// Hands the work session the end of a tagged run as the execution
    /// service would: succeeded with `canFinish`, or failed (`None`).
    /// Tests only, for results that arrive late.
    #[cfg(feature = "test-hooks")]
    pub async fn work_session_run_ended(
        &self,
        purpose: work_session::RunPurpose,
        can_finish: Option<bool>,
    ) {
        let (reply, done) = oneshot::channel();
        if self
            .commands
            .send(Command::WorkSessionRunEnded {
                purpose,
                can_finish,
                reply,
            })
            .is_ok()
        {
            let _ = done.await;
        }
    }
}

struct DeviceSession {
    id: u64,
    io: DeviceIo,
    rendered: BTreeMap<ControlId, KeyFace>,
    /// Draws the keys whose title scrolls or that show a key effect
    /// (`animation.rs`); dropped, and so stopped, with the session.
    animator: Option<crate::animation::Animator>,
    /// The keys it animates, and the icons they were drawn with (see
    /// `Agent::icons_version`).
    animated: Vec<crate::animation::AnimatedKey>,
    scrolling_icons: u64,
    /// The model has adjustable brightness ([`Capability::Brightness`]);
    /// brightness is only sent to such devices.
    brightness: bool,
    /// The device is flapping (`device_retry.rs`): nothing is sent to it
    /// until this time, when its brightness and keys are restored.
    restore_at: Option<std::time::Instant>,
}

impl DeviceSession {
    fn set_brightness(&self, percent: u8) {
        if self.brightness && self.restore_at.is_none() {
            self.io.set_brightness(percent);
        }
    }
}

pub struct Agent {
    options: AgentOptions,
    /// Shared with the IPC server task, which lets go of it only after its
    /// listener: whichever goes last (a panic drops the agent first, and
    /// the server with the runtime) releases the lock after the endpoint is
    /// closed, so a next agent never has its socket reclaimed by this one.
    _lock: Arc<InstanceLock>,
    /// Open while unlocked.
    store: Option<SqliteStore>,
    /// When expired paused workflow runs were last looked for (ms).
    interactions_checked_at: u64,
    /// Key of the open database, handed to the configuration app on request.
    key: Option<DatabaseKey>,
    security: SecurityState,
    /// How the key is protected, once a database exists.
    protection: Option<ProtectionMode>,
    lock_reason: Option<LockReason>,
    /// Why the database could not be opened automatically.
    security_problem: Option<String>,
    auto_lock: AutoLock,
    /// Seconds since the Unix epoch of the last device input or request
    /// that changed something; wall-clock time, so sleep counts as idle.
    last_activity: u64,
    /// Wall-clock time of the last auto-lock check, to notice sleep.
    last_check: SystemTime,
    /// Whether the screen was locked at the last check.
    screen_was_locked: bool,
    /// A read of the system key is running on a blocking thread.
    key_pending: bool,
    /// Requests waiting for that read.
    key_waiters: Vec<oneshot::Sender<Result<Response, IpcError>>>,
    /// Automatic retries after the credential store was unreachable.
    key_retries: u32,
    /// Counts locks. A key read opens the configuration only if no lock
    /// happened after it was asked for (`key_read_for`): a lock is never
    /// undone by a read that was started, or scheduled, before it.
    locks: u64,
    /// The value of `locks` when the current key read was asked for.
    key_read_for: u64,
    runtime: Runtime,
    /// Feature modules with their stored state; the runtime's engine
    /// executes the action types of the enabled ones.
    modules: ModuleRegistry,
    brightness: u8,
    started_at: u64,
    endpoint: String,
    sessions: BTreeMap<DeviceId, DeviceSession>,
    next_session: u64,
    /// Last open error per device, to avoid repeating the same warning.
    open_failures: BTreeMap<DeviceId, String>,
    /// When each device may be opened again, and the flap guard
    /// (`device_retry.rs`).
    device_retry: device_retry::DeviceRetry,
    /// The devices the last successful discovery listed.
    listed_devices: BTreeSet<DeviceId>,
    /// Why listed devices without a session are not open: the last open
    /// error, or a lost connection (DP-USB-01). Cleared when the device
    /// connects or is no longer listed.
    device_problems: BTreeMap<DeviceId, DeviceAvailability>,
    /// Devices the backend sees but cannot open (no driver; USB without
    /// HID), as of the last discovery.
    unavailable_devices: BTreeMap<DeviceId, DeviceAvailability>,
    /// The last discovery failed: devices not open are of unknown state,
    /// not "not connected".
    discovery_failed: bool,
    /// The monotonic clock of device retries; tests move it.
    device_clock: Arc<dyn Fn() -> std::time::Instant + Send + Sync>,
    /// The monotonic clock of key gestures: inputs are stamped with it
    /// and gesture deadlines measured on it; tests move it.
    gesture_clock: crate::devices::InputClock,
    persisted_project: Option<ProjectId>,
    /// The pages devices show per profile, as last saved (see `deck.rs`).
    saved_pages: Option<String>,
    /// The states of the Multi Action Switches (see `switch.rs`).
    switches: switch::Switches,
    last_input_at: Option<u64>,
    /// Report of the last workflow, for the summary window.
    last_workflow: Option<deckpilot_core::WorkflowReport>,
    last_unlock_prompt: Option<std::time::Instant>,
    /// Workflows running in the background, and unsaved history.
    executions: executions::Executions,
    /// Schedules and lifecycle events that start workflows.
    triggers: triggers::Triggers,
    /// *Meeting ended (manual)* presses (`meetings.rs`).
    manual_ends: meetings::ManualEnds,
    /// Live key states from module providers.
    states: states::ButtonStates,
    /// What each connection watches with `watchKeyStates`: a profile and
    /// its actions.
    key_watches: BTreeMap<u64, (ProfileId, Vec<ActionInstanceId>)>,
    /// Pending key gestures.
    gestures: gestures::Gestures,
    /// Keys whose workflow did not start, told once each.
    refused_keys: workflow_keys::RefusedKeys,
    /// Press-time states and hints of stateful keys.
    stateful: stateful::StatefulKeys,
    /// Rendered key images by face and size.
    frames: render::FrameCache,
    /// What the titles each device shows depend on (`display.rs`).
    titles: display::TitleDependencies,
    /// Variable-driven redraws, coalesced per device (`display_redraws.rs`).
    display_redraws: display_redraws::DisplayRedraws,

    /// Decoded icons of the active profile.
    icons: render::Icons,
    /// Counts icon reloads, so scrolling keys are drawn again with new
    /// icons.
    icons_version: u64,
    /// The clock animated keys (scrolling titles, key effects) are timed
    /// by.
    marquee_clock: crate::marquee::MarqueeClock,
    /// Every key effect, on that clock (`effects.rs`).
    key_effects: crate::effects::SharedEffects,
    /// Until when (that clock) watchers were told of the effects that end
    /// by themselves (`on_key_effects_due`).
    key_effects_reported: Duration,
    /// Shared variables, read by runs and previews.
    variables: Arc<variables::VariableStore>,
    /// The active project of each profile, for actions that ask.
    active_projects: Arc<variables::ActiveProjects>,
    /// The profile and project last announced to clients.
    context_watch: variables::ContextWatch,
    /// The work session (one per database).
    work: work_session::WorkSessions,
    /// Work session keys shown, and when their elapsed time changes.
    session_faces: work_session_faces::WorkSessionFaces,
    /// Plugins (answered only with the `plugins` feature, and not after
    /// `--disable-plugins`).
    plugins: crate::plugins::PluginRuntime,
    /// The app's language as it last said (`setLocale`, protocol 13): the
    /// texts the agent draws on keys and in the tray, and plugin texts,
    /// are in it. `None`: English.
    locale: Option<String>,
    /// Whether the tray icon exists and is shown: [`TrayState::Disabled`]
    /// without a tray (`--headless`, an agent used as a library), else
    /// what the tray reports ([`TrayCommand::Presence`]).
    tray: TrayState,
    /// Detached actions (plugin actions from keys and `runAction`) running
    /// on their own threads.
    detached: Arc<AtomicUsize>,
    /// The runs keys of folders started and their folders (`folders.rs`).
    folder_runs: folders::FolderRuns,
    /// Calls (`calls.rs`): off unless a provider is installed.
    calls: Box<calls::AgentCalls>,
    /// The editor's live preview sessions (protocol 16).
    live_previews: live_preview::LivePreviews,
    handle: AgentHandle,
    commands: mpsc::UnboundedReceiver<Command>,
    signals_tx: mpsc::UnboundedSender<DeviceSignal>,
    signals: mpsc::UnboundedReceiver<DeviceSignal>,
    shutdown_tx: watch::Sender<bool>,
    server: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Agent")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

enum Flow {
    Continue,
    Stop(ShutdownReason),
}

impl Agent {
    /// Opens storage, loads the active profile, writes a fresh client token
    /// and starts listening for IPC clients. Must be called from within a
    /// Tokio runtime.
    #[expect(
        clippy::too_many_lines,
        reason = "one field per part of the agent's state"
    )]
    pub fn start(options: AgentOptions, lock: InstanceLock) -> Result<Self, AgentError> {
        let paths = &options.paths;
        // The agent starts locked. `run` then opens a database with a
        // system-managed key by itself; a password-protected one waits for
        // the key from the configuration app. Nothing is read before that.
        let security = security_state(&paths.database)?;
        let modules = deckpilot_modules::builtin(Os::current());
        // Built-in models, plus models contributed by registered drivers.
        let mut catalog = ModelCatalog::builtin();
        for model in options.backend.models() {
            let id = model.id.clone();
            if catalog.register_missing(model) {
                info!(model = %id, driver = options.backend.name(), "driver model registered");
            }
        }
        let mut runtime = Runtime::new(
            Engine::new(modules.action_registry()),
            catalog,
            MachineConfig::new(Os::current()),
        );
        runtime.set_placeholder(Some("Locked"));

        let endpoint = paths.endpoint();
        let token = token::create(&paths.token_file).map_err(AgentError::Token)?;
        let listener = endpoint.listen().map_err(AgentError::Endpoint)?;

        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (signals_tx, signals) = mpsc::unbounded_channel();
        // Room for the node events of several running workflows.
        let (events, _) = broadcast::channel(512);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (work, work_session) = work_session::WorkSessions::new((options.clock)());
        let variables = Arc::new(variables::VariableStore::with_work_session(
            variables::WorkSessionSource::new(work_session.clone(), options.clock.clone()),
        ));
        let terminals = Arc::new(crate::terminal::Terminals::new(
            events.clone(),
            Some(options.paths.log_dir.clone()),
        ));
        let marquee_clock = crate::marquee::monotonic_clock();
        let key_effects = crate::effects::SharedEffects::new(marquee_clock.clone());
        let handle = AgentHandle {
            commands: commands_tx,
            events,
            terminals,
            key_effects: key_effects.clone(),
            key_effects_changed: broadcast::channel(64).0,
            stored_profiles: crate::effects::StoredProfiles::default(),
            plugin_events: broadcast::channel(256).0,
            key_states: broadcast::channel(64).0,
            live_preview: broadcast::channel(256).0,
            plugin_dialogs: Arc::default(),
            desktop_clients: Arc::new(AtomicUsize::new(0)),
            work_session,
            variable_redraws: Arc::new(AtomicUsize::new(0)),
        };
        let lock = Arc::new(lock);
        let server =
            crate::server::spawn(listener, lock.clone(), handle.clone(), token, shutdown_rx);
        info!(endpoint = %endpoint.display(), backend = options.backend.name(), ?security, "agent started");

        let persisted_project = runtime.active_project_id();
        let protection = security::protection_mode(&paths.database);
        let last_check = (options.clock)();
        let device_retry = device_retry::DeviceRetry::new(RetryPolicy::for_rescan_interval(
            options.rescan_interval,
        ));
        Ok(Self {
            endpoint: endpoint.display(),
            options,
            _lock: lock,
            store: None,
            interactions_checked_at: 0,
            key: None,
            lock_reason: (security == SecurityState::Locked).then_some(LockReason::Startup),
            protection,
            security,
            security_problem: None,
            auto_lock: AutoLock::Never,
            last_activity: 0,
            last_check,
            screen_was_locked: false,
            key_pending: false,
            key_waiters: Vec::new(),
            key_retries: 0,
            locks: 0,
            key_read_for: 0,
            runtime,
            modules,
            brightness: DEFAULT_BRIGHTNESS,
            started_at: unix_now(),
            sessions: BTreeMap::new(),
            next_session: 0,
            open_failures: BTreeMap::new(),
            device_retry,
            listed_devices: BTreeSet::new(),
            device_problems: BTreeMap::new(),
            unavailable_devices: BTreeMap::new(),
            discovery_failed: false,
            device_clock: Arc::new(std::time::Instant::now),
            gesture_clock: Arc::new(std::time::Instant::now),
            persisted_project,
            saved_pages: None,
            switches: switch::Switches::default(),
            last_input_at: None,
            last_workflow: None,
            last_unlock_prompt: None,
            executions: executions::Executions::default(),
            triggers: triggers::Triggers::default(),
            manual_ends: meetings::ManualEnds::default(),
            states: states::ButtonStates::default(),
            key_watches: BTreeMap::new(),
            gestures: gestures::Gestures::default(),
            refused_keys: workflow_keys::RefusedKeys::default(),
            stateful: stateful::StatefulKeys::default(),
            frames: render::FrameCache::new(FRAME_CACHE),
            titles: display::TitleDependencies::default(),
            display_redraws: display_redraws::DisplayRedraws::default(),
            icons: render::Icons::default(),
            icons_version: 0,
            marquee_clock,
            key_effects,
            key_effects_reported: Duration::ZERO,
            variables,
            active_projects: Arc::default(),
            context_watch: variables::ContextWatch::default(),
            work,
            session_faces: work_session_faces::WorkSessionFaces::default(),
            plugins: crate::plugins::PluginRuntime::default(),
            locale: None,
            tray: TrayState::Disabled,
            detached: Arc::default(),
            folder_runs: folders::FolderRuns::default(),
            calls: Box::default(),
            live_previews: live_preview::LivePreviews::default(),
            handle,
            commands,
            signals_tx,
            signals,
            shutdown_tx,
            server,
        })
    }

    pub fn handle(&self) -> AgentHandle {
        self.handle.clone()
    }

    /// Times scrolling keys by `clock` instead of the system's monotonic
    /// clock (before [`Agent::run`]; tests).
    #[must_use]
    pub fn with_marquee_clock(mut self, clock: crate::marquee::MarqueeClock) -> Self {
        self.key_effects.set_clock(clock.clone());
        self.marquee_clock = clock;
        self
    }

    /// Retries devices by `policy`, timed by `clock`, instead of the
    /// policy for the rescan interval and the system's monotonic clock
    /// (before [`Agent::run`]; tests move the clock).
    #[must_use]
    pub fn with_device_retry(
        mut self,
        policy: RetryPolicy,
        clock: impl Fn() -> std::time::Instant + Send + Sync + 'static,
    ) -> Self {
        self.device_retry = device_retry::DeviceRetry::new(policy);
        self.device_clock = Arc::new(clock);
        self
    }

    /// Times key gestures (the instants inputs are read at, and long-press
    /// and double-click deadlines) by `clock` instead of the system's
    /// monotonic clock (before [`Agent::run`]; tests move it, so a hold
    /// lasts exactly as long as the test says).
    #[must_use]
    pub fn with_gesture_clock(
        mut self,
        clock: impl Fn() -> std::time::Instant + Send + Sync + 'static,
    ) -> Self {
        self.gesture_clock = Arc::new(clock);
        self
    }

    /// Measures the work session's confirmation window, sleep detection and
    /// heartbeat with `clock` instead of the system's monotonic clock
    /// (before [`Agent::run`]; tests move it). Key presses a test sends
    /// through `work_session_operation` without a press are stamped on it.
    #[must_use]
    pub fn with_work_session_clock(
        mut self,
        clock: impl Fn() -> std::time::Instant + Send + Sync + 'static,
    ) -> Self {
        self.work.set_clock(Arc::new(clock));
        self
    }

    /// Measures folders' Auto Exit countdowns with `clock` instead of the
    /// system's monotonic clock (before [`Agent::run`]; tests move it).
    #[must_use]
    pub fn with_folder_clock(
        mut self,
        clock: impl Fn() -> std::time::Instant + Send + Sync + 'static,
    ) -> Self {
        self.runtime.set_clock(clock);
        self
    }

    /// What the status says about the tray icon until the tray reports
    /// ([`TrayCommand::Presence`]); for an agent that runs with a tray.
    #[must_use]
    pub fn with_tray(mut self, state: TrayState) -> Self {
        self.tray = state;
        self
    }

    /// Sets up plugins (before [`Agent::run`]). Without the `plugins`
    /// feature, or with `settings.enabled` off, plugin requests are
    /// answered with "plugins not available".
    #[must_use]
    pub fn with_plugins(mut self, settings: crate::plugins::PluginSettings) -> Self {
        self.plugins.stop();
        let commands = self.handle.commands.clone();
        self.plugins = crate::plugins::PluginRuntime::new(
            settings,
            &self.options.paths.data_dir,
            &self.handle.events,
            &self.handle.plugin_events,
            &self.handle.plugin_dialogs,
            Arc::new(crate::notifications::AgentNotifier {
                events: self.handle.events.clone(),
                desktop_clients: self.handle.desktop_clients.clone(),
                native: self.options.notifier.clone(),
            }),
            Arc::new({
                let commands = commands.clone();
                move || {
                    let _ = commands.send(Command::PluginsChanged);
                }
            }),
            commands,
            Some(self.handle.key_effects()),
        );
        if let Some(key) = &self.key {
            self.plugins.opened(key);
        }
        self
    }

    /// Runs until `shutdown` completes or a client or the tray requests it.
    #[allow(clippy::too_many_lines)] // One loop: every timer and source has its arm.
    pub async fn run(mut self, shutdown: impl Future<Output = ()>) -> Result<(), AgentError> {
        tokio::pin!(shutdown);
        // A database with a system-managed key opens without the user; a new
        // one is set up the same way. The key is read on a blocking thread,
        // so a credential store prompt does not stop the agent. Failures
        // leave a clear locked state.
        self.open_automatically(None);
        // Initial discovery and state for subscribers (e.g. the tray menu).
        self.rescan();
        self.publish();
        let mut rescan = tokio::time::interval(self.options.rescan_interval);
        rescan.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        rescan.reset();
        // Variable changes (shared values, plugin values, modules enabled
        // or disabled) redraw the titles that use them (`display.rs`).
        let mut variable_events = self.handle.events.subscribe();
        let mut auto_lock = tokio::time::interval(self.options.auto_lock_check);
        auto_lock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        auto_lock.reset();
        loop {
            // Sleeps until the next key state is due; nothing polls per
            // frame.
            let state_due = self.next_state_due().map_or_else(
                || tokio::time::Instant::now() + Duration::from_secs(3600),
                tokio::time::Instant::from_std,
            );
            // Sleeps until the next pending gesture is due, if any, as
            // measured on the gesture clock.
            let gesture_due = tokio::time::Instant::now()
                + self
                    .next_gesture_deadline()
                    .map_or(Duration::from_secs(3600), |due| {
                        due.saturating_duration_since((self.gesture_clock)())
                    });
            // Sleeps until the next folder's Auto Exit, or until the
            // seconds its Back key shows change, if a countdown runs.
            let folder_due = tokio::time::Instant::now()
                + self.next_folder_wake().unwrap_or(Duration::from_secs(3600));
            // Calls, while a provider is installed: what is due is handled
            // here, and the loop wakes for the next.
            let calls_due = tokio::time::Instant::now()
                + self.calls_wake().unwrap_or(Duration::from_secs(3600));
            // Sleeps until a coalesced variable redraw is due, if any.
            let display_due = self.display_redraws.next_due().map_or_else(
                || tokio::time::Instant::now() + Duration::from_secs(3600),
                tokio::time::Instant::from_std,
            );
            // Sleeps until the elapsed time on a shown work session key
            // changes, if any.
            let face_due = self.next_work_session_face_due().map_or_else(
                || tokio::time::Instant::now() + Duration::from_secs(3600),
                tokio::time::Instant::from_std,
            );
            // The confirmation window's own timer: its deadline exactly, and
            // its countdown once a second while a key shows it. A deadline
            // already passed is applied here.
            let confirm_due = tokio::time::Instant::now()
                + self
                    .next_confirmation_wake()
                    .unwrap_or(Duration::from_secs(3600));
            // Sleeps until the next key effect ends by itself (a
            // completion flash, a persistent effect's timeout): watchers
            // get the list without it. No effect ends: no wake.
            let effects_due = self
                .next_key_effect_end()
                .map(|wait| tokio::time::Instant::now() + wait);
            let flow = tokio::select! {
                () = &mut shutdown => Flow::Stop(ShutdownReason::Signal),
                Some(command) = self.commands.recv() => self.handle_command(command),
                Some(signal) = self.signals.recv() => {
                    self.handle_signal(signal);
                    Flow::Continue
                }
                event = variable_events.recv() => {
                    match event {
                        Ok(AgentEvent::SharedVariablesChanged { keys }) => {
                            self.display_variables_changed(&keys);
                        }
                        // A session ended or was closed: a run waiting
                        // for it continues now, not at the next check.
                        Ok(AgentEvent::TerminalsChanged { .. }) => {
                            self.continue_ended_sessions();
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            self.display_events_lagged();
                        }
                        Ok(_) | Err(broadcast::error::RecvError::Closed) => {}
                    }
                    Flow::Continue
                }
                _ = rescan.tick() => {
                    self.rescan();
                    Flow::Continue
                }
                _ = auto_lock.tick() => {
                    // Before auto-lock: a sleep is recorded while the
                    // database is still open.
                    self.check_work_session();
                    self.check_auto_lock();
                    self.expire_cancelled_executions();
                    self.continue_due_waits();
                    self.continue_ended_sessions();
                    self.tick_schedules();
                    Flow::Continue
                }
                () = tokio::time::sleep_until(state_due) => {
                    self.refresh_states();
                    Flow::Continue
                }
                () = tokio::time::sleep_until(gesture_due) => {
                    self.on_gesture_deadline();
                    Flow::Continue
                }
                () = tokio::time::sleep_until(folder_due) => {
                    self.on_folder_wake();
                    Flow::Continue
                }
                () = tokio::time::sleep_until(calls_due) => Flow::Continue,
                () = tokio::time::sleep_until(face_due) => {
                    self.on_work_session_face_due();
                    Flow::Continue
                }
                () = tokio::time::sleep_until(confirm_due) => {
                    self.on_confirmation_wake();
                    Flow::Continue
                }
                () = tokio::time::sleep_until(display_due) => {
                    self.on_display_redraws_due();
                    Flow::Continue
                }
                () = sleep_until_some(effects_due), if effects_due.is_some() => {
                    self.on_key_effects_due();
                    Flow::Continue
                }
            };
            if let Flow::Stop(reason) = flow {
                self.stop(reason).await;
                return Ok(());
            }
            self.observe_lifecycle();
            self.sync_live_previews();
        }
    }

    async fn stop(mut self, reason: ShutdownReason) {
        info!(?reason, "agent shutting down");
        self.plugins.stop();
        self.work_session_shutdown();
        self.states.reset();
        self.interrupt_executions();
        // Terminal sessions end with the agent that owns them, and so do
        // the programs of workflow commands: their runs were cancelled
        // above, which stops each program (and what it started); the agent
        // waits until they are gone, and ends at once what is left of them
        // after the wait (each program's process group or job), so none
        // outlives it.
        let terminals = self.handle.terminals.clone();
        let _ = tokio::task::spawn_blocking(move || {
            terminals.shutdown(TERMINALS_STOP);
            if !terminals.wait_for_commands(COMMANDS_STOP) {
                let ended = terminals.end_commands();
                warn!(
                    commands = ended,
                    "workflow commands did not stop in time; they were killed"
                );
                if !terminals.wait_for_commands(COMMANDS_KILL_WAIT) {
                    warn!("a workflow command did not end after it was killed");
                }
            }
        })
        .await;
        let _ = self.handle.events.send(AgentEvent::ShuttingDown {
            reason: Some(reason),
        });
        let _ = self.shutdown_tx.send(true);
        // Effects are never stored; none outlives the agent.
        self.key_effects.lock().registry.clear_all();
        // Every device thread blanks its keys at the same time; together
        // they may take at most CLOSE_TIMEOUT.
        let sessions = std::mem::take(&mut self.sessions);
        for session in sessions.values() {
            session
                .io
                .request_close(session.rendered.keys().copied().collect());
        }
        let deadline = std::time::Instant::now() + CLOSE_TIMEOUT;
        for session in sessions.into_values() {
            session.io.finish(deadline);
        }
        // Wait until the listener and every connection are closed, so that
        // an agent started right after (an update, a restart) can create
        // the endpoint again. The server closes them on the shutdown signal.
        if tokio::time::timeout(SERVER_STOP, &mut self.server)
            .await
            .is_err()
        {
            self.server.abort();
            let _ = (&mut self.server).await;
        }
        let _ = std::fs::remove_file(&self.options.paths.token_file);
    }

    #[allow(clippy::too_many_lines)] // One arm per command.
    fn handle_command(&mut self, command: Command) -> Flow {
        match command {
            Command::Request {
                request: Request::SystemUnlock,
                reply,
            } => {
                // Answered once the system key was read.
                self.open_automatically(Some(reply));
                Flow::Continue
            }
            Command::SystemKey(outcome) => {
                self.finish_system_key(outcome);
                Flow::Continue
            }
            Command::RetrySystemKey => {
                self.retry_system_key();
                Flow::Continue
            }
            Command::Execution(update) => {
                self.handle_execution(update);
                Flow::Continue
            }
            Command::ButtonState(update) => {
                self.handle_button_state(update);
                Flow::Continue
            }
            Command::HostEvent { source, id, fields } => {
                self.host_event_with(&source, &id, &fields);
                Flow::Continue
            }
            Command::Checkpoint {
                execution,
                snapshot,
                stored,
            } => {
                let _ = stored.send(self.store_checkpoint(execution, *snapshot));
                Flow::Continue
            }
            Command::AllowExecutable(executable) => {
                self.store_allowed_executable(&executable);
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::ReloadVariables => {
                if let Err(error) = self.reload_variables() {
                    warn!(%error, "cannot read the shared variables");
                }
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::Panic => panic!("test hook: the agent's main loop panics"),
            Command::WatchKeyStates {
                viewer,
                profile,
                actions,
                reply,
            } => {
                let response = self.watch_key_states(viewer, profile, actions);
                if let Some(reply) = reply {
                    let _ = reply.send(response);
                }
                Flow::Continue
            }
            Command::LivePreview {
                viewer,
                request,
                reply,
            } => {
                let _ = reply.send(self.live_preview(viewer, request));
                Flow::Continue
            }
            Command::CallsPreview {
                viewer,
                request,
                reply,
            } => {
                let _ = reply.send(self.calls_preview(viewer, &request));
                Flow::Continue
            }
            Command::CallsPreviewClosed { viewer } => {
                self.calls_preview_closed(viewer);
                Flow::Continue
            }
            Command::LivePreviewClosed { viewer } => {
                self.live_preview_closed(viewer);
                Flow::Continue
            }
            Command::PluginsChanged => {
                self.plugins_changed();
                Flow::Continue
            }
            Command::DetachedFinished {
                action,
                name,
                result,
                reply,
                hold,
                calls,
            } => {
                let calls_end = calls::detached_end(&result);
                self.calls_run_ended(calls, calls_end);
                // Over: a result (success or a handled failure) ran; an
                // engine error means it could not run at all.
                let end = if result.is_ok() {
                    deckpilot_core::HoldEnd::Ran
                } else {
                    deckpilot_core::HoldEnd::NotRun
                };
                self.release_folder_run(hold, end);
                self.detached_finished(action, &name, result, reply);
                Flow::Continue
            }
            #[cfg(feature = "plugins")]
            Command::PluginProject {
                plugin,
                call,
                reply,
            } => {
                let _ = reply.try_send(self.plugin_project(&plugin, call));
                Flow::Continue
            }
            #[cfg(feature = "plugins")]
            Command::PluginCall {
                plugin,
                call,
                reply,
                pending,
            } => {
                self.plugin_call(&plugin, call, reply, &pending);
                Flow::Continue
            }
            #[cfg(feature = "plugins")]
            Command::PluginScript { query, reply } => {
                let _ = reply.try_send(self.plugin_script(query));
                Flow::Continue
            }
            Command::Request {
                request: Request::RunAction { action },
                reply,
            } if self.security == SecurityState::Unlocked && self.runtime.runs_detached(action) => {
                // Answered when the action finished on its own thread.
                self.last_activity = self.now_seconds();
                // From the app: no context, never checked.
                self.run_detached(
                    action,
                    None,
                    None,
                    deckpilot_core::RunOrigin::App,
                    None,
                    None,
                    Some(reply),
                );
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::WorkSession {
                operation,
                gesture,
                press,
                reply,
            } => {
                let press = press.unwrap_or_else(|| {
                    PressContext::of(&self.work_session_snapshot(), self.work.mono_now())
                });
                let outcome = self.work_session_operation(&WorkSessionRequest {
                    operation,
                    gesture,
                    press,
                });
                let _ = reply.send(outcome);
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::CallsInstallMock {
                mock,
                back,
                consent,
                reply,
            } => {
                // Tests only: the consent a test grants.
                self.install_calls(mock, consent, calls::templates_with_back(&back));
                let _ = reply.send(());
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::CallsMock { edit, reply } => {
                self.calls_edit_mock(edit);
                let _ = reply.send(());
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::CallsFailSeeds { count, reply } => {
                self.calls_fail_seeds(count);
                let _ = reply.send(());
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::CallsView { reply } => {
                let _ = reply.send(self.calls_view());
                Flow::Continue
            }
            Command::KeyEffectsChanged(devices) => {
                self.key_effects_changed(devices);
                Flow::Continue
            }
            Command::KeyEffectsEnded(devices) => {
                self.key_effects_ended(devices);
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::WorkSessionFaceDue { reply } => {
                let _ = reply.send(self.work_session_face_due());
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            Command::WorkSessionRunEnded {
                purpose,
                can_finish,
                reply,
            } => {
                let end = work_session::RunEnd::with_can_finish(can_finish);
                self.work_session_run_ended(purpose, &end);
                let _ = reply.send(());
                Flow::Continue
            }
            Command::Request {
                request:
                    Request::ListRepositoryRemotes {
                        profile,
                        project,
                        repository,
                    },
                reply,
            } => {
                // Answered once `git remote -v` finished on its own thread.
                match self
                    .repository_folder(profile, project, repository)
                    .and_then(|folder| self.plugins.repository_remotes(folder))
                {
                    Ok(detect) => {
                        let spawned = std::thread::Builder::new()
                            .name("repository-remotes".into())
                            .spawn(move || {
                                let _ = reply.send(detect());
                            });
                        if let Err(error) = spawned {
                            warn!(%error, "cannot read a repository's remotes");
                        }
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
                Flow::Continue
            }
            Command::Request { request, reply } if crate::plugins::is_plugin_request(&request) => {
                self.plugins
                    .handle(request, reply, self.security == SecurityState::Unlocked);
                Flow::Continue
            }
            Command::Request {
                request: Request::RunWorkflow { workflow },
                reply,
            } => {
                // Answered when the run ends; the agent keeps working.
                self.last_activity = self.now_seconds();
                self.run_execution(workflow, reply);
                Flow::Continue
            }
            Command::Request { request, reply } => {
                let stop = match request {
                    Request::Shutdown => Some(ShutdownReason::Requested),
                    Request::PrepareForUpdate => Some(ShutdownReason::Update),
                    _ => None,
                };
                if matches!(request, Request::PrepareForUpdate) {
                    info!("stopping so that an update can be installed");
                }
                let _ = reply.send(self.handle_request(request));
                stop.map_or(Flow::Continue, Flow::Stop)
            }
            // "Quit DeckPilot": the agent and every open configuration app.
            Command::Tray(TrayCommand::Quit) => Flow::Stop(ShutdownReason::Quit),
            Command::Tray(TrayCommand::OpenWindow) => {
                let opened = if self.security == SecurityState::Locked {
                    self.request_window(UNLOCK_WINDOW)
                } else {
                    self.show_window()
                };
                if let Err(error) = opened {
                    warn!(%error, "cannot open the configuration app");
                }
                Flow::Continue
            }
            Command::Tray(TrayCommand::SelectProfile(profile)) => {
                if let Err(error) = self.set_active_profile(profile) {
                    warn!(%error, "cannot switch profile");
                }
                Flow::Continue
            }
            Command::Tray(TrayCommand::RefreshDevices) => {
                self.refresh_devices();
                Flow::Continue
            }
            Command::Tray(TrayCommand::Presence(state)) => {
                if self.tray != state {
                    info!(?state, "tray icon");
                    self.tray = state;
                    self.publish();
                }
                Flow::Continue
            }
        }
    }

    fn handle_request(&mut self, request: Request) -> Result<Response, IpcError> {
        // Status queries are frequent; log them only at trace level.
        if matches!(
            request,
            Request::GetStatus
                | Request::ListDevices
                | Request::ListProfiles
                | Request::GetAutostart
        ) {
            tracing::trace!(?request, "request");
        } else {
            // Only which request it was is logged: what it carries (an
            // answer, a test run's inputs, a plugin setting, a connection's
            // or an action's URL, a workflow's values) may be sensitive.
            debug!(request = request.name(), "request");
            self.last_activity = self.now_seconds();
        }
        if self.security != SecurityState::Unlocked
            && matches!(
                request,
                Request::ListProfiles | Request::GetActiveProfile | Request::GetActiveProject
            )
        {
            return Err(locked());
        }
        if let Some(result) = self.handle_work_session_request(&request) {
            return result;
        }
        match request {
            Request::GetStatus => Ok(Response::Status {
                status: Box::new(self.status()),
            }),
            Request::ListDevices => Ok(Response::Devices {
                devices: self.device_infos(),
            }),
            Request::ListProfiles => Ok(Response::Profiles {
                profiles: self.profiles(),
                active: self.runtime.profile().map(|p| p.id),
            }),
            Request::GetActiveProfile => Ok(Response::ActiveProfile {
                profile: self.active_profile_info(),
            }),
            Request::GetActiveProject => {
                self.require_projects()?;
                Ok(self.active_project_response())
            }
            Request::ListVariables { context, filter } => self.list_variables(&context, &filter),
            Request::PreviewReferences { context, items } => {
                self.preview_references(&context, &items)
            }
            Request::ListDisplayVariables { context, filter } => {
                self.list_display_variables(&context, &filter)
            }
            Request::ResolveDisplayTemplates { context, templates } => {
                self.resolve_display_templates(&context, templates)
            }
            Request::GetCallsStatus => Ok(Response::CallsStatus {
                status: Box::new(self.calls_status()),
            }),
            Request::SetCallsOverlay { device, on } => self.set_calls_overlay(&device, on),
            Request::SetCallsBackToWork { model, back } => {
                self.set_calls_back_to_work(&model, &back)
            }
            Request::RestoreCallsLayout { model, copy_name } => {
                self.restore_calls_layout(&model, &copy_name)
            }
            Request::GetAutostart => {
                let enabled = self.autostart()?.is_enabled().map_err(failed)?;
                Ok(Response::Autostart { enabled })
            }
            // Subscriptions are handled per connection by the server; the
            // run loop stops after replying to a shutdown request.
            Request::Subscribe
            | Request::SubscribePluginEvents { .. }
            | Request::Shutdown
            | Request::PrepareForUpdate => Ok(Response::Ok),
            // Per connection too, through `AgentHandle::watch_key_states`.
            Request::WatchKeyStates { .. } => Err(IpcError::new(
                ErrorCode::InvalidRequest,
                "key states are watched per connection",
            )),
            Request::WatchKeyEffects { .. } => Err(IpcError::new(
                ErrorCode::InvalidRequest,
                "key effects are watched per connection",
            )),
            Request::SetLocale { locale } => {
                self.set_locale(locale);
                Ok(Response::Ok)
            }
            // Per connection too: only one that announced plugin dialogs
            // may answer (`server.rs`).
            Request::AnswerPluginDialog { .. } => Err(IpcError::new(
                ErrorCode::InvalidRequest,
                "plugin dialogs are answered per connection",
            )),
            other => self.handle_change(other),
        }
    }

    /// Requests that change runtime state.
    #[allow(clippy::too_many_lines)] // One arm per request.
    fn handle_change(&mut self, request: Request) -> Result<Response, IpcError> {
        if let Some(result) = self.handle_security(&request) {
            return result;
        }
        match request {
            Request::SetActiveProfile { profile } => {
                self.set_active_profile(profile)?;
                Ok(Response::ActiveProfile {
                    profile: self.active_profile_info(),
                })
            }
            Request::SelectProject { project } => {
                self.require_projects()?;
                self.runtime
                    .select_project(project)
                    .map_err(|e| engine_error(&e))?;
                self.after_change();
                Ok(self.active_project_response())
            }
            Request::CycleProject { direction } => {
                self.cycle_project(direction)?;
                Ok(self.active_project_response())
            }
            Request::RunAction { action } => {
                let mut result = self
                    .runtime
                    .run_action(action)
                    .map_err(|e| engine_error(&e))?;
                let name = self.action_name(action);
                let switch = switch::take_switch(&mut result);
                self.apply_deck_request(&mut result);
                self.report_action_as(action, name, &result);
                if let Some(advance_on_failure) = switch {
                    self.run_switch(None, action, advance_on_failure);
                }
                self.after_change();
                Ok(Response::ActionResult { result })
            }
            Request::StartWorkflow { workflow } => Ok(Response::ExecutionStarted {
                execution: self.start_execution(workflow, ExecutionTrigger::App)?,
            }),
            Request::CancelExecution { execution } => {
                self.cancel_execution(execution)?;
                Ok(Response::Ok)
            }
            Request::ListExecutions { workflow, limit } => Ok(Response::Executions {
                executions: self.list_executions(workflow, limit)?,
            }),
            Request::GetExecution { execution } => Ok(Response::Execution {
                execution: Box::new(self.execution(execution)?),
            }),
            Request::ClearExecutionHistory { workflow } => {
                self.clear_execution_history(workflow)?;
                Ok(Response::Ok)
            }
            Request::ListPendingInteractions => Ok(Response::PendingInteractions {
                runs: self.list_pending_interactions()?,
            }),
            Request::AnswerInteraction {
                execution,
                node,
                answer,
            } => {
                self.answer_interaction(execution, &node, answer)?;
                Ok(Response::PendingRun { run: None })
            }
            Request::SetChecklistItem {
                execution,
                node,
                item,
                checked,
            } => Ok(Response::PendingRun {
                run: self
                    .set_checklist_item(execution, &node, &item, checked)?
                    .map(Box::new),
            }),
            request @ (Request::ListWorkflowRevisions { .. }
            | Request::GetWorkflowRevision { .. }
            | Request::SaveWorkflowDraft { .. }
            | Request::PublishWorkflowDraft { .. }
            | Request::DiscardWorkflowDraft { .. }
            | Request::RestoreWorkflowRevision { .. }
            | Request::SetWorkflowEnabled { .. }
            | Request::StartWorkflowTest { .. }
            | Request::RewindInteraction { .. }
            | Request::GetRunTranscript { .. }
            | Request::ExportWorkflowFile { .. }
            | Request::ImportWorkflowFile { .. }) => self.decision_request(request),
            request @ (Request::ListEffectProfiles
            | Request::SaveEffectProfile { .. }
            | Request::DeleteEffectProfile { .. }) => self.effect_profile_request(request),
            Request::RefreshDevices => {
                self.refresh_devices();
                Ok(Response::Ok)
            }
            Request::ReloadConfiguration => {
                self.reload_configuration().map_err(|e| storage_error(&e))?;
                Ok(Response::Ok)
            }
            Request::SetBrightness { percent } => {
                self.set_brightness(percent)?;
                Ok(Response::Ok)
            }
            Request::SetAutostart { enabled } => self.set_autostart(enabled),
            Request::ShowWindow => {
                self.show_window().map_err(failed)?;
                Ok(Response::Ok)
            }
            Request::RequestWindow { window } => {
                self.request_window(&window).map_err(failed)?;
                Ok(Response::Ok)
            }
            Request::GetLastWorkflowReport => Ok(Response::LastWorkflow {
                report: self.last_workflow.clone(),
            }),
            Request::SimulateInput {
                device,
                control,
                input,
            } => {
                self.simulate_input(&device, control, input)?;
                Ok(Response::Ok)
            }
            Request::InspectMockDevice { device } => self.inspect_mock_device(&device),
            // Per connection: the preview belongs to it (`server.rs`).
            Request::PreviewCallsPage { .. } | Request::EndCallsPreview { .. } => {
                Err(IpcError::new(
                    ErrorCode::InvalidRequest,
                    "Calls previews belong to a connection",
                ))
            }
            // Served by the connection (`server.rs`).
            Request::StartTerminal { .. }
            | Request::ListTerminals
            | Request::AttachTerminal { .. }
            | Request::DetachTerminal { .. }
            | Request::TerminalInput { .. }
            | Request::TerminalSecureInput { .. }
            | Request::ResizeTerminal { .. }
            | Request::InterruptTerminal { .. }
            | Request::TerminateTerminal { .. }
            | Request::CloseTerminal { .. }
            | Request::ResolveTerminalProgram { .. } => Err(IpcError::new(
                ErrorCode::InvalidRequest,
                "terminal sessions are served by the connection",
            )),
            // Per connection: the session belongs to it (`server.rs`).
            Request::BeginLivePreview { .. }
            | Request::ApplyLivePreview { .. }
            | Request::NavigateLivePreview { .. }
            | Request::EndLivePreview { .. } => Err(IpcError::new(
                ErrorCode::InvalidRequest,
                "live previews belong to a connection",
            )),
            Request::SimulatePress {
                device,
                profile,
                layout,
                page,
                control,
                kind,
                confirmed,
            } => {
                let outcome = self.simulate_press(&simulate::PressRequest {
                    device,
                    profile,
                    layout,
                    page,
                    control,
                    kind,
                    confirmed,
                });
                Ok(Response::SimulatedPress { outcome })
            }
            Request::GetStatus
            | Request::ListDevices
            | Request::ListProfiles
            | Request::GetActiveProfile
            | Request::GetActiveProject
            | Request::ListVariables { .. }
            | Request::PreviewReferences { .. }
            | Request::ListDisplayVariables { .. }
            | Request::ResolveDisplayTemplates { .. }
            | Request::GetCallsStatus
            | Request::SetCallsOverlay { .. }
            | Request::RestoreCallsLayout { .. }
            | Request::SetCallsBackToWork { .. }
            | Request::GetAutostart
            | Request::Subscribe
            | Request::SubscribePluginEvents { .. }
            | Request::WatchKeyStates { .. }
            | Request::WatchKeyEffects { .. }
            | Request::AnswerPluginDialog { .. }
            | Request::SetLocale { .. }
            | Request::Shutdown
            | Request::PrepareForUpdate
            | Request::GetWorkSession
            | Request::ListWorkSessions { .. }
            | Request::GetWorkSessionSettings { .. }
            | Request::SaveWorkSessionSettings { .. }
            | Request::ResolveWorkSessionReview { .. }
            | Request::ClearWorkSessionNotices { .. } => self.handle_request(request),
            Request::RunWorkflow { .. } => unreachable!("handled by handle_command"),
            Request::GetPluginRuntime
            | Request::ListPlugins
            | Request::GetPlugin { .. }
            | Request::ListPluginsPaged
            | Request::GetPluginPaged { .. }
            | Request::GetPluginActions { .. }
            | Request::GetPluginIcon { .. }
            | Request::ListAvailablePlugins { .. }
            | Request::GetStorefront
            | Request::GetRegistryListing { .. }
            | Request::GetRegistryMedia { .. }
            | Request::InstallPlugin { .. }
            | Request::EnablePlugin { .. }
            | Request::DisablePlugin { .. }
            | Request::GrantPluginPermissions { .. }
            | Request::RevokePluginPermission { .. }
            | Request::UpdatePlugin { .. }
            | Request::ApprovePluginUpdate { .. }
            | Request::DeclinePluginUpdate { .. }
            | Request::RollbackPlugin { .. }
            | Request::UninstallPlugin { .. }
            | Request::InvokePluginAction { .. }
            | Request::ListKnownPlugins
            | Request::GetPluginSettings { .. }
            | Request::SetPluginSettings { .. }
            | Request::ListPluginCredentials { .. }
            | Request::SetPluginCredential { .. }
            | Request::DeletePluginCredential { .. }
            | Request::ListModuleMigrations
            | Request::DecideModuleMigration { .. }
            | Request::RetryModuleMigration { .. }
            | Request::GrantPluginUserOrigin { .. }
            | Request::RevokePluginUserOrigin { .. }
            | Request::PlanPluginInstall { .. }
            | Request::InstallPluginPlan { .. }
            | Request::PlanPluginRemoval { .. }
            | Request::RemovePlugin { .. }
            | Request::RestoreBundledPlugin { .. }
            | Request::InstallBundledPlugin { .. }
            | Request::ListBundledPlugins
            | Request::ListPluginConnections { .. }
            | Request::CreatePluginConnection { .. }
            | Request::SetPluginConnectionSecret { .. }
            | Request::UpdatePluginConnection { .. }
            | Request::TestPluginConnection { .. }
            | Request::RemovePluginConnection { .. }
            | Request::ImportPluginConnection { .. } => {
                unreachable!("plugin requests are handled by handle_command")
            }
            Request::ListRepositoryRemotes { .. } => {
                unreachable!("listRepositoryRemotes is answered by handle_command")
            }
            Request::Unlock { .. }
            | Request::Lock
            | Request::GetDatabaseKey
            | Request::SystemUnlock
            | Request::UseSystemKey { .. } => {
                unreachable!("handled above")
            }
        }
    }

    fn store(&self) -> Result<&SqliteStore, IpcError> {
        self.store.as_ref().ok_or_else(locked)
    }

    /// Reads machine bindings, brightness, modules and the active profile
    /// after unlocking.
    fn load_configuration(&mut self) -> Result<(), StorageError> {
        let store = self.store.as_ref().ok_or(StorageError::InvalidKey)?;
        let machine = if let Some(machine) = store.load_machine_config()? {
            machine
        } else {
            let machine = MachineConfig::new(Os::current());
            store.save_machine_config(&machine)?;
            machine
        };
        let brightness = store.device_brightness()?.unwrap_or(DEFAULT_BRIGHTNESS);
        self.runtime.set_machine(machine);
        self.recover_executions();
        if brightness != self.brightness {
            self.brightness = brightness;
            for session in self.sessions.values() {
                session.set_brightness(brightness);
            }
        }
        // Before the profile is loaded: devices go to the page they showed.
        self.restore_pages();
        self.restore_switches();
        self.reload_configuration()?;
        self.recover_work_session();
        Ok(())
    }

    fn active_project_response(&self) -> Response {
        Response::ActiveProject {
            project: self.runtime.active_project().cloned(),
        }
    }

    fn set_brightness(&mut self, percent: u8) -> Result<(), IpcError> {
        self.store()?
            .set_device_brightness(percent)
            .map_err(|e| storage_error(&e))?;
        self.brightness = percent;
        for session in self.sessions.values() {
            session.set_brightness(percent);
        }
        self.publish();
        Ok(())
    }

    fn set_autostart(&self, enabled: bool) -> Result<Response, IpcError> {
        let autostart = self.autostart()?;
        autostart.set_enabled(enabled).map_err(failed)?;
        info!(enabled, "autostart changed");
        Ok(Response::Autostart {
            enabled: autostart.is_enabled().map_err(failed)?,
        })
    }

    fn simulate_input(
        &self,
        device: &DeviceId,
        control: ControlId,
        input: deckpilot_device::ControlInput,
    ) -> Result<(), IpcError> {
        let mock = self.options.mock.as_ref().ok_or_else(|| {
            IpcError::new(
                ErrorCode::Unsupported,
                "the agent is not using mock devices",
            )
        })?;
        if !self.sessions.contains_key(device) {
            return Err(IpcError::new(
                ErrorCode::NotFound,
                "device is not connected",
            ));
        }
        mock.send_input(device, control, input);
        Ok(())
    }

    fn autostart(&self) -> Result<&Autostart, IpcError> {
        self.options.autostart.as_ref().ok_or_else(|| {
            IpcError::new(
                ErrorCode::Unsupported,
                "autostart is not available for this agent",
            )
        })
    }

    /// Has the configuration app open the window `id`: through a connected
    /// app, or by starting the app for that window only. The agent never
    /// draws windows itself and sends nothing but the identifier.
    fn request_window(&self, id: &str) -> Result<(), String> {
        if !deckpilot_ipc::is_window_id(id) {
            return Err(format!("invalid window identifier `{id}`"));
        }
        if self.handle.desktop_clients.load(Ordering::SeqCst) > 0 {
            let _ = self.handle.events.send(AgentEvent::OpenWindow {
                window: id.to_owned(),
            });
            return Ok(());
        }
        match &self.options.open_window {
            Some(open) => open(id),
            None => Err("opening windows is not supported".into()),
        }
    }

    /// A key was pressed while locked: ask to unlock, but not on
    /// every press.
    fn prompt_unlock(&mut self) {
        let due = self
            .last_unlock_prompt
            .is_none_or(|last| last.elapsed() >= UNLOCK_PROMPT_INTERVAL);
        if !due {
            return;
        }
        self.last_unlock_prompt = Some(std::time::Instant::now());
        if let Err(error) = self.request_window(UNLOCK_WINDOW) {
            warn!(%error, "cannot show the unlock prompt");
        }
    }

    fn show_window(&self) -> Result<(), String> {
        if self.handle.desktop_clients.load(Ordering::SeqCst) > 0 {
            let _ = self.handle.events.send(AgentEvent::ShowWindow);
            return Ok(());
        }
        match &self.options.open_desktop {
            Some(open) => open(),
            None => Err("opening the configuration app is not supported".into()),
        }
    }

    /// The folder of a project repository on this computer
    /// (`listRepositoryRemotes`): its resource's directory binding. Only
    /// while unlocked, with the Projects feature; a stored id never names
    /// a path, so nothing the app sends reaches another folder.
    fn repository_folder(
        &self,
        profile: ProfileId,
        project: ProjectId,
        repository: deckpilot_core::RepositoryId,
    ) -> Result<std::path::PathBuf, IpcError> {
        if self.security != SecurityState::Unlocked {
            return Err(locked());
        }
        self.require_projects()?;
        let not_found =
            |what: &str| IpcError::new(ErrorCode::NotFound, format!("{what} does not exist"));
        let profile = self
            .store()?
            .load_profile(profile)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| not_found("profile"))?;
        let project = profile
            .projects
            .iter()
            .find(|p| p.id == project)
            .ok_or_else(|| not_found("project"))?
            .with_derived_repositories();
        let repository = project
            .repositories
            .iter()
            .find(|r| r.id == repository)
            .ok_or_else(|| not_found("repository"))?;
        match self.runtime.machine().binding(&repository.resource) {
            Some(binding) if binding.kind == deckpilot_core::ResourceKind::Directory => {
                Ok(std::path::PathBuf::from(&binding.value))
            }
            _ => Err(IpcError::new(
                ErrorCode::Failed,
                "the repository has no folder on this computer",
            )
            .with_reason(NO_FOLDER)),
        }
    }

    fn set_active_profile(&mut self, id: ProfileId) -> Result<(), IpcError> {
        let store = self.store()?;
        let profile = store
            .load_profile_with_project_variables(id)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| IpcError::new(ErrorCode::NotFound, "profile does not exist"))?;
        store
            .set_active_profile(Some(id))
            .map_err(|e| storage_error(&e))?;
        let project = store.active_project(id).map_err(|e| storage_error(&e))?;
        info!(profile = %profile.name, "profile activated");
        self.states.reset();
        self.invalidate_gestures(deckpilot_core::gesture::GestureCancel::ProfileChanged);
        self.runtime.set_profile(Some(profile), project);
        self.refresh_workflow_scope();
        self.log_unavailable_bindings();
        self.reload_icons();
        self.persisted_project = self.runtime.active_project_id();
        self.after_change();
        Ok(())
    }

    /// Whether something provides the project context now: the Projects
    /// plugin (`deckpilot.projects`) is enabled. The built-in `projects`
    /// module is gone (`module-migration.md` §11 D1, WP-C6); the project
    /// data model stays in the core. Plugins' project operations (plugin
    /// API 1.9, `service/plugin_projects.rs`), [`Agent::require_projects`],
    /// the project a workflow leaves behind and the tray ask it. Nothing is
    /// deleted while it is off: the profile's projects and the stored
    /// active project stay as they are.
    pub(crate) fn project_context_active(&self) -> bool {
        deckpilot_core::ModuleId::new(PROJECTS_PLUGIN).is_ok_and(|id| self.modules.is_enabled(&id))
    }

    /// Project switching belongs to the Projects plugin and is refused,
    /// with the reason [`PROJECTS_OFF`], while it is not active
    /// ([`Agent::project_context_active`]).
    fn require_projects(&self) -> Result<(), IpcError> {
        if self.project_context_active() {
            Ok(())
        } else {
            Err(IpcError::new(
                ErrorCode::Failed,
                "the Projects plugin is not active: turn it on in Marketplace › Installed",
            )
            .with_reason(PROJECTS_OFF))
        }
    }

    fn cycle_project(&mut self, direction: CycleDirection) -> Result<(), IpcError> {
        self.require_projects()?;
        let profile = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&EngineError::NoActiveProfile))?;
        // Same order and wrap-around setting as the plugin's `cycle`.
        let wrap = self
            .plugins
            .project_wrap_around(PROJECTS_PLUGIN)
            .unwrap_or(true);
        let target = deckpilot_core::ProjectSwitcher::step(
            &profile.projects,
            self.runtime.active_project_id(),
            direction,
            wrap,
        )
        .map_err(|e| IpcError::new(ErrorCode::Failed, e.to_string()))?;
        self.runtime
            .select_project(target)
            .map_err(|e| engine_error(&e))?;
        self.after_change();
        Ok(())
    }

    fn reload_configuration(&mut self) -> Result<(), StorageError> {
        let Some(store) = self.store.as_ref() else {
            return Ok(());
        };
        let mut stages = ReloadStages::start();
        // Profiles a restored or imported configuration brought apply now.
        self.handle.stored_profiles.load(store);
        if let Some(machine) = store.load_machine_config()?
            && machine != *self.runtime.machine()
        {
            self.runtime.set_machine(machine);
            let _ = self.handle.events.send(AgentEvent::ResourceBindingsChanged);
        }
        stages.done("machine");
        // Module states may have changed in the configuration app.
        let before = self.modules.variables().clone();
        self.modules = load_modules(store)?;
        self.handle
            .terminals
            .set_allowed(self.allowed_executables());
        stages.done("modules");
        self.plugins.migrate(store, &self.modules);
        self.plugins.builtins(&self.modules);
        register_plugin_modules(&mut self.modules, &self.plugins);
        stages.done("plugins");
        self.update_variable_permissions();
        self.publish_module_variables(&before);
        self.reload_variables()?;
        stages.done("variables");
        self.auto_lock = deckpilot_storage::policy::security_policy(store)?.auto_lock;
        self.runtime
            .set_gesture_defaults(deckpilot_storage::gestures::gesture_defaults(store)?);
        let (profile, project) = load_active(store)?;
        // Credentials are loaded with the configuration, so the app asks
        // for a reload after changing one.
        let credentials = store.load_credentials()?;
        stages.done("profile");
        let notifier = crate::notifications::AgentNotifier {
            events: self.handle.events.clone(),
            desktop_clients: self.handle.desktop_clients.clone(),
            native: self.options.notifier.clone(),
        };
        self.runtime.set_engine(
            Engine::new(self.modules.action_registry())
                .with_credentials(std::sync::Arc::new(credentials))
                .with_notifier(std::sync::Arc::new(notifier))
                .with_terminals(Arc::new(crate::terminal::ActionLauncher {
                    terminals: self.handle.terminals.clone(),
                    effects: self.handle.key_effects(),
                }))
                .with_key_effects(Arc::new(self.handle.key_effects()))
                .with_effect_profiles(Arc::new(self.handle.stored_profiles.clone()))
                .with_variables(self.variables.clone())
                .with_live_state(self.variables.clone())
                .with_variable_registry(Arc::new(self.modules.variables().clone()))
                .with_projects(self.active_projects.clone())
                .with_context_warnings(Arc::new(ContextLog))
                .with_commands(Arc::new(commands::WorkflowCommands {
                    allow_commands: self.commands_allowed(),
                    allow_sessions: self.sessions_allowed(),
                    terminals: self.handle.terminals.clone(),
                    commands: self.handle.commands.clone(),
                }))
                .with_effects(Arc::new(commands::Journal {
                    commands: self.handle.commands.clone(),
                })),
        );
        // Actions, their modules or bindings may have changed: running
        // state calls are cancelled and cached states dropped, and pending
        // gestures are dropped.
        self.states.reset();
        self.invalidate_gestures(deckpilot_core::gesture::GestureCancel::ProfileChanged);
        match profile {
            Some(profile) if self.runtime.profile().is_some_and(|p| p.id == profile.id) => {
                self.runtime.reload_profile(profile);
            }
            other => self.runtime.set_profile(other, project),
        }
        // After the modules: whether the Workflows plugin is on.
        self.refresh_workflow_scope();
        // The layouts devices switched to, as saved: the app may have
        // changed a default, removed or deleted a layout meanwhile.
        self.restore_device_layouts();
        stages.done("engine");
        self.log_unavailable_bindings();
        self.reload_icons();
        self.work_session_settings_reloaded();
        stages.done("faces");
        stages.report();
        info!("configuration reloaded");
        // A managed layout may have been edited in the app.
        self.calls_layouts_changed();
        self.after_change();
        Ok(())
    }

    /// Persists the project selection if it changed, redraws devices and
    /// notifies subscribers.
    fn after_change(&mut self) {
        let project = self.runtime.active_project_id();
        if project != self.persisted_project
            && let Some(profile) = self.runtime.profile().map(|p| p.id)
        {
            let saved = match self.store.as_ref() {
                Some(store) => store.set_active_project(profile, project),
                None => Ok(()),
            };
            match saved {
                Ok(()) => self.persisted_project = project,
                Err(error) => warn!(%error, "cannot persist the active project"),
            }
        }
        self.persist_pages();
        self.persist_device_layouts();
        // Something happened: live states may refresh once their
        // interval allows.
        self.states.invalidate();
        self.render_all();
        self.publish();
        self.publish_context();
    }

    /// Decodes the active profile's icons (with limits) after it changed.
    /// Rendered frames are dropped, as an icon may have changed.
    fn reload_icons(&mut self) {
        // The profile's images and the enabled plugins' visual assets: a
        // key whose asset is not here draws its fallback, and draws the
        // asset again once its plugin is back (its reference is kept).
        self.icons = self
            .runtime
            .profile()
            .map(render::Icons::from_profile)
            .unwrap_or_default()
            .with_library(self.plugins.visual_assets());
        self.icons_version += 1;
        self.frames.clear();
    }

    /// Redraws the keys of every device whose face changed and starts the
    /// key state calls that are due.
    fn render_all(&mut self) {
        let devices: Vec<DeviceId> = self.sessions.keys().cloned().collect();
        for device in devices {
            self.render(&device, false);
        }
        self.refresh_states();
    }

    /// The installed plugins changed: the configuration is reloaded so the
    /// engine registers, drops or re-describes their action types.
    fn plugins_changed(&mut self) {
        if self.store.is_none() {
            return;
        }
        if let Err(error) = self.reload_configuration() {
            warn!(%error, "the configuration could not be reloaded after a plugin change");
        }
    }

    /// Runs a detached action (a plugin's) on a thread of its own and
    /// reports it when it finished: never on the service task, which keeps
    /// serving devices and IPC meanwhile. `trigger`: what a key's input
    /// captured (`workflow.trigger.…`).
    #[allow(clippy::too_many_arguments)]
    fn run_detached(
        &mut self,
        action: ActionInstanceId,
        overrides: Option<deckpilot_core::ActionParameters>,
        device: Option<DeviceId>,
        origin: deckpilot_core::RunOrigin,
        context: Option<deckpilot_core::ActionContext>,
        trigger: Option<deckpilot_core::TriggerContext>,
        reply: Option<oneshot::Sender<Result<Response, IpcError>>>,
    ) {
        let run = match self
            .runtime
            .detached_action(action, overrides, device, origin, context, trigger)
        {
            Ok(run) => run,
            Err(error) => {
                warn!(%error, "the action could not start");
                if let Some(reply) = reply {
                    let _ = reply.send(Err(engine_error(&error)));
                }
                return;
            }
        };
        let name = run.name();
        let running = self.detached.clone();
        if running.fetch_add(1, Ordering::SeqCst) >= MAX_DETACHED {
            running.fetch_sub(1, Ordering::SeqCst);
            // Refused before it started: a key's folder is not held.
            let result = Ok(ActionResult::error(
                "busy",
                format!("{MAX_DETACHED} actions of plugins are already running; try again later"),
            ));
            self.detached_finished(action, &name, result, reply);
            return;
        }
        let commands = self.handle.commands.clone();
        // A key of a folder started it: the folder waits for its end.
        let hold = self.hold_folder_for_run();
        let calls = self.calls_hold_for_run(deckpilot_calls::ret::RunKind::DetachedAction);
        let spawned = std::thread::Builder::new()
            .name("detached action".into())
            .spawn({
                let running = running.clone();
                let name = name.clone();
                let hold = hold.clone();
                let calls = calls.clone();
                move || {
                    let started = crate::perf::start();
                    let result =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run.run()))
                            .unwrap_or_else(|_| {
                                Ok(ActionResult::error(
                                    "plugin-host-failed",
                                    "the action failed inside DeckPilot",
                                ))
                            });
                    crate::perf::since(crate::perf::Timing::Detached, started);
                    running.fetch_sub(1, Ordering::SeqCst);
                    let _ = commands.send(Command::DetachedFinished {
                        action,
                        name,
                        result,
                        reply,
                        hold,
                        calls,
                    });
                }
            });
        if let Err(error) = spawned {
            running.fetch_sub(1, Ordering::SeqCst);
            warn!(%error, "no thread for the action");
            self.release_folder_run(hold, deckpilot_core::HoldEnd::NotRun);
            // No thread: it never ran, nothing completed.
            self.calls_run_ended(calls, deckpilot_calls::ret::RunEnd::Interrupted);
        }
    }

    fn detached_finished(
        &mut self,
        action: ActionInstanceId,
        name: &str,
        result: Result<ActionResult, EngineError>,
        reply: Option<oneshot::Sender<Result<Response, IpcError>>>,
    ) {
        let answer = match result {
            Ok(result) => {
                info!(action = %name, status = ?result.status, "action executed");
                let _ = self.handle.events.send(AgentEvent::ActionCompleted {
                    action,
                    name: name.to_owned(),
                    status: result.status,
                });
                Ok(Response::ActionResult { result })
            }
            Err(error) => {
                warn!(%error, "the action could not run");
                Err(engine_error(&error))
            }
        };
        if let Some(reply) = reply {
            let _ = reply.send(answer);
        }
        self.after_change();
    }

    /// Tells the open app windows (status bar only, never a desktop
    /// notification) that a binding was not run because its action cannot
    /// run from its control.
    fn notify_unavailable(
        &self,
        action: &str,
        control: deckpilot_device::ControlId,
        reason: &deckpilot_core::IncompatibilityReason,
    ) {
        let mut notification = deckpilot_core::notify::Notification::new(
            &format!("{action} did not run"),
            &format!("{control}: {reason}. The binding is kept; change it in the layout."),
            deckpilot_core::notify::Severity::Warning,
        );
        notification.desktop = false;
        let notifier = crate::notifications::AgentNotifier {
            events: self.handle.events.clone(),
            desktop_clients: self.handle.desktop_clients.clone(),
            native: None,
        };
        if let Err(problem) = deckpilot_core::notify::Notifier::notify(&notifier, &notification) {
            debug!(%problem, "the unavailable binding was not shown");
        }
    }

    /// Logs the bindings of the active profile that cannot run their
    /// action from their control, after the configuration was loaded.
    /// They are kept and refused when used.
    fn log_unavailable_bindings(&self) {
        let unavailable = self.runtime.unavailable_bindings();
        if unavailable.is_empty() {
            return;
        }
        for (model, found) in &unavailable {
            info!(
                %model,
                page = %found.page_name,
                control = %found.control,
                trigger = ?found.trigger,
                action = %self.action_name(found.action),
                reason = %found.reason,
                "binding unavailable: its action cannot run from this control"
            );
        }
        warn!(
            count = unavailable.len(),
            "some bindings cannot run their action from their control; they are kept and not run"
        );
    }

    /// The name of `action` in the active profile.
    fn action_name(&self, action: ActionInstanceId) -> String {
        self.runtime
            .profile()
            .and_then(|p| p.action(action))
            .map_or_else(|| action.to_string(), |a| a.name.clone())
    }

    fn report_action(&self, action: ActionInstanceId, result: &ActionResult) {
        self.report_action_as(action, self.action_name(action), result);
    }

    /// [`Agent::report_action`] for an action whose `name` was read before
    /// it ran: one that switched the profile is no longer in the active
    /// one.
    fn report_action_as(&self, action: ActionInstanceId, name: String, result: &ActionResult) {
        // The result message may contain paths or other machine details, so
        // only the status is logged.
        info!(action = %name, status = ?result.status, "action executed");
        let _ = self.handle.events.send(AgentEvent::ActionCompleted {
            action,
            name,
            status: result.status,
        });
    }

    fn handle_signal(&mut self, signal: DeviceSignal) {
        match signal {
            DeviceSignal::Input {
                session,
                device,
                control,
                input,
                at,
            } => {
                crate::perf::since_instant(crate::perf::Timing::InputQueue, at);
                self.handle_input(session, &device, control, input, at);
            }
            DeviceSignal::Closed {
                session,
                device,
                error,
            } => {
                if self.sessions.get(&device).map(|s| s.id) == Some(session) {
                    if let Some(error) = &error {
                        warn!(%device, %error, "device connection lost");
                        // Opened again soon if still listed; the next
                        // rescan clears it otherwise.
                        self.device_problems
                            .insert(device.clone(), DeviceAvailability::Reconnecting);
                    }
                    self.disconnect(&device);
                }
            }
        }
    }

    fn refresh_devices(&mut self) {
        // Asked for by the user: a device waiting after failures is tried
        // at once (the next failure waits longer still).
        self.device_retry.bypass_all();
        self.rescan();
        for session in self.sessions.values_mut() {
            session.rendered.clear();
        }
        let devices: Vec<DeviceId> = self.sessions.keys().cloned().collect();
        for device in devices {
            self.render(&device, true);
        }
        self.refresh_states();
        self.publish();
    }

    fn rescan(&mut self) {
        let found = match self.options.backend.discover() {
            Ok(found) => found,
            Err(error) => {
                debug!(%error, "device discovery failed");
                // Devices not open are not known to be gone.
                if !self.discovery_failed {
                    self.discovery_failed = true;
                    self.publish();
                }
                return;
            }
        };
        let before = (
            self.device_problems.clone(),
            std::mem::take(&mut self.unavailable_devices),
            std::mem::take(&mut self.discovery_failed),
            self.listed_devices.clone(),
        );
        // One driver failed while another listed devices: the failing
        // one's devices are not known to be gone.
        self.discovery_failed = !self.options.backend.discovery_complete();
        self.unavailable_devices = self
            .options
            .backend
            .unavailable()
            .into_iter()
            .map(|device| (device.id, device.availability))
            .collect();
        let present: BTreeSet<DeviceId> = found.into_iter().map(|d| d.id).collect();
        let gone: Vec<DeviceId> = self
            .sessions
            .keys()
            .filter(|id| !present.contains(*id))
            .cloned()
            .collect();
        for device in gone {
            self.disconnect(&device);
        }
        self.open_failures.retain(|id, _| present.contains(id));
        self.device_problems.retain(|id, _| present.contains(id));
        let now = (self.device_clock)();
        // Not listed at the last rescan (replugged): one open at once,
        // unless the device is flapping.
        for device in present.difference(&self.listed_devices) {
            self.device_retry.listed_again(device, now);
        }
        self.device_retry.prune(&present, now);
        self.listed_devices.clone_from(&present);
        for device in present {
            if self.sessions.contains_key(&device) {
                if self.device_retry.check_stable(&device, now) {
                    info!(%device, "device connection is stable again");
                }
            } else if self.device_retry.may_open(&device, now) {
                self.connect(device);
            }
        }
        self.restore_settled(now);
        if before
            != (
                self.device_problems.clone(),
                self.unavailable_devices.clone(),
                self.discovery_failed,
                self.listed_devices.clone(),
            )
        {
            self.publish();
        }
    }

    /// Restores the brightness and keys of flapping devices whose session
    /// has lasted the settle time (`device_retry.rs`).
    fn restore_settled(&mut self, now: std::time::Instant) {
        let due: Vec<DeviceId> = self
            .sessions
            .iter()
            .filter(|(_, session)| session.restore_at.is_some_and(|at| now >= at))
            .map(|(device, _)| device.clone())
            .collect();
        for device in due {
            if let Some(session) = self.sessions.get_mut(&device) {
                session.restore_at = None;
                session.rendered.clear();
                session.set_brightness(self.brightness);
            }
            info!(%device, "restoring a flapping device's keys");
            self.render(&device, true);
        }
    }

    fn connect(&mut self, device: DeviceId) {
        let handle = match self.options.backend.open(&device) {
            Ok(handle) => handle,
            Err(error) => {
                let delay = self
                    .device_retry
                    .open_failed(&device, (self.device_clock)());
                self.device_problems
                    .insert(device.clone(), DeviceAvailability::of_open_error(&error));
                let message = error.to_string();
                if self.open_failures.get(&device) == Some(&message) {
                    debug!(%device, retry_in_ms = delay.as_millis(), "cannot open device");
                } else {
                    warn!(%device, error = %message, retry_in_ms = delay.as_millis(), "cannot open device");
                    self.open_failures.insert(device, message);
                }
                return;
            }
        };
        self.next_session += 1;
        let io = match DeviceIo::spawn(
            self.next_session,
            handle,
            self.signals_tx.clone(),
            self.gesture_clock.clone(),
        ) {
            Ok(io) => io,
            Err(error) => {
                self.device_retry
                    .open_failed(&device, (self.device_clock)());
                self.device_problems
                    .insert(device.clone(), DeviceAvailability::CommunicationError);
                warn!(%device, %error, "cannot start device thread");
                return;
            }
        };
        let now = (self.device_clock)();
        let flapping = self.device_retry.opened(&device, now);
        self.open_failures.remove(&device);
        self.device_problems.remove(&device);
        let animator = match crate::animation::Animator::spawn(
            &device.serial,
            io.animation_sink(),
            self.marquee_clock.clone(),
        ) {
            Ok(animator) => Some(animator),
            Err(error) => {
                warn!(%device, %error, "cannot start the thread of animated keys; titles and key effects stand still");
                None
            }
        };
        let session = DeviceSession {
            id: self.next_session,
            io,
            rendered: BTreeMap::new(),
            animator,
            animated: Vec::new(),
            scrolling_icons: 0,
            brightness: self
                .runtime
                .catalog()
                .get(&device.model)
                .is_some_and(|model| model.capabilities.supports(Capability::Brightness)),
            // A flapping device gets its keys once the session lasts:
            // one that fails again soon was sent nothing.
            restore_at: flapping.then(|| now + self.device_retry.policy().settle),
        };
        session.set_brightness(self.brightness);
        self.sessions.insert(device.clone(), session);
        let _ = self.runtime.handle_event(&DeviceEvent::Connected {
            device: device.clone(),
        });
        info!(%device, "device connected");
        self.calls_device_connected();
        self.render(&device, true);
        self.refresh_states();
        self.publish();
        self.publish_device_context(Some(device));
    }

    fn disconnect(&mut self, device: &DeviceId) {
        if let Some(mut session) = self.sessions.remove(device) {
            // Animation stops first, so no frame follows the close. Key
            // effects stay in the registry, their clocks running: they
            // show again if the device comes back while they last.
            session.animator = None;
            session.io.close(Vec::new(), CLOSE_TIMEOUT);
            match self.device_retry.closed(device, (self.device_clock)()) {
                device_retry::SessionEnd::Stable => {}
                device_retry::SessionEnd::Short {
                    delay,
                    flapping_started,
                } => {
                    let now = (self.device_clock)();
                    if self.device_retry.is_flapping(device, now) {
                        // It connects but keeps dropping.
                        self.device_problems
                            .insert(device.clone(), DeviceAvailability::CommunicationError);
                    }
                    if flapping_started {
                        warn!(
                            %device,
                            "device keeps disconnecting soon after it connects; retrying less often and restoring its keys only once it stays connected"
                        );
                    }
                    debug!(%device, retry_in_ms = delay.as_millis(), "device session was short");
                }
            }
        }
        self.forget_gestures(device);
        self.titles.forget(device);
        self.display_redraws.forget(device);
        self.states.forget_device(device);
        self.session_faces.forget_device(device);
        let _ = self.runtime.handle_event(&DeviceEvent::Disconnected {
            device: device.clone(),
        });
        info!(%device, "device disconnected");
        self.calls_device_disconnected(device);
        self.publish();
        self.publish_device_context(Some(device.clone()));
    }

    /// Sends images for every control whose face changed (or all, if
    /// `force`). Faces include live states; images come from the frame
    /// cache, so only new faces are drawn. Keys whose title scrolls
    /// (`marquee.rs`) or that show a key effect (`effects.rs`) are left to
    /// the device's animator (`animation.rs`), which gets the new list
    /// whenever it changes; a key that stops animating gets its still
    /// image.
    fn render(&mut self, device: &DeviceId, force: bool) {
        let started = std::time::Instant::now();
        self.display_redraws.rendered(device);
        if self
            .sessions
            .get(device)
            .is_some_and(|session| session.restore_at.is_some())
        {
            // Flapping: drawn once it settles (`restore_settled`).
            return;
        }
        let (mut faces, texts) = self.runtime.display_faces(device);
        if self.sessions.contains_key(device) {
            self.titles.record(device, texts);
        }
        if self.sessions.contains_key(device) {
            self.decorate_faces(device, &mut faces, std::time::Instant::now());
        }
        self.localize_faces(&mut faces);
        let Some(model) = self.runtime.catalog().get(&device.model) else {
            return;
        };
        let capabilities = model.capabilities.clone();
        let look = model.effective_appearance();
        let shown = self.shown_page(device);
        let Some(session) = self.sessions.get_mut(device) else {
            return;
        };
        let animating = session.animator.is_some();
        let mut effects = if animating {
            let mut state = self.key_effects.lock();
            let now = state.now();
            // An effect that ended by itself is a change for watchers
            // even when a redraw lets go of it first (#703).
            let ended = state.registry.prune(now);
            if !ended.is_empty() {
                let _ = self.handle.key_effects_changed.send(ended);
            }
            state.registry.visible(device, shown, now)
        } else {
            BTreeMap::new()
        };
        let mut animated = Vec::new();
        let mut updates = Vec::new();
        for (control, face) in faces {
            let size = match control {
                ControlId::Key { .. } => capabilities.keys.and_then(|k| k.image),
                ControlId::TouchZone { .. } => capabilities.touch.as_ref().and_then(|t| t.image),
                ControlId::Encoder { .. } => None,
            };
            let Some(spec) = size else { continue };
            let key_effects = effects.remove(&control).unwrap_or_default();
            let scrolling = animating && scrolls(&face, spec.width, spec.height, &self.icons);
            if scrolling || !key_effects.is_empty() {
                let base = animated_base(
                    &mut self.frames,
                    &self.icons,
                    look,
                    (control, &face),
                    (spec.width, spec.height),
                    scrolling,
                );
                animated.push(crate::animation::AnimatedKey {
                    control,
                    base,
                    effects: key_effects,
                });
                states::record_face(device, control, &face);
                session.rendered.insert(control, face);
                continue;
            }
            let was_animated = session.animated.iter().any(|key| key.control == control);
            if !force && !was_animated && session.rendered.get(&control) == Some(&face) {
                continue;
            }
            let frame = (!face.is_empty()).then(|| {
                self.frames
                    .frame(&face, spec.width, spec.height, &self.icons, &look)
            });
            updates.push((control, frame));
            states::record_face(device, control, &face);
            session.rendered.insert(control, face);
        }
        let elapsed = started.elapsed();
        if elapsed > SLOW_REDRAW {
            // Never the texts: only how long and how many keys.
            info!(
                ms = elapsed.as_secs_f64() * 1000.0,
                keys = updates.len(),
                "slow redraw"
            );
        }
        if force || animated != session.animated || session.scrolling_icons != self.icons_version {
            // A new epoch before the still images: a frame of the old list
            // still on its way does not draw over them.
            let epoch = session.io.next_epoch();
            if let Some(animator) = &session.animator {
                animator.set(animated.clone(), self.icons.clone(), epoch);
            }
            session.animated = animated;
            session.scrolling_icons = self.icons_version;
        }
        session.io.set_images(updates);
    }

    /// The layout and page `device` shows its own keys of: `None` while
    /// locked (no profile), while an overlay (Calls) covers it, or without
    /// a layout. Key effects are drawn only there (`effects.rs`).
    fn shown_page(
        &self,
        device: &DeviceId,
    ) -> Option<(deckpilot_core::LayoutId, deckpilot_core::PageId)> {
        if self.runtime.profile().is_none() || self.runtime.shows_overlay(device) {
            return None;
        }
        let layout = self.runtime.layout_of(device)?.id;
        Some((layout, self.runtime.current_page(device)?))
    }

    fn profiles(&self) -> Vec<ProfileInfo> {
        let Some(store) = self.store.as_ref() else {
            return Vec::new();
        };
        store
            .list_profiles()
            .map(|list| {
                list.into_iter()
                    .map(|p| ProfileInfo {
                        id: p.id,
                        name: p.name,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn active_profile_info(&self) -> Option<ProfileInfo> {
        self.runtime.profile().map(|p| ProfileInfo {
            id: p.id,
            name: p.name.clone(),
        })
    }

    /// The vendor-neutral descriptor of a known device: model data from the
    /// catalog, driver from the backend that provides it.
    pub(crate) fn device_descriptor(&self, device: &DeviceId) -> Option<DeviceDescriptor> {
        self.runtime
            .catalog()
            .describe(device, Some(self.options.backend.driver(device)))
    }

    /// Why `device`, known to the registry with `state`, is (not) usable.
    /// A device that is present is never `notConnected`.
    fn availability(&self, device: &DeviceId, state: ConnectionState) -> DeviceAvailability {
        if state == ConnectionState::Connected {
            return DeviceAvailability::Connected;
        }
        if let Some(problem) = self
            .device_problems
            .get(device)
            .or_else(|| self.unavailable_devices.get(device))
        {
            return *problem;
        }
        if self.discovery_failed {
            DeviceAvailability::Unknown
        } else if self.listed_devices.contains(device) {
            // Listed, not open, no error yet: about to be opened.
            DeviceAvailability::Reconnecting
        } else {
            DeviceAvailability::NotConnected
        }
    }

    fn device_infos(&self) -> Vec<DeviceInfo> {
        let registry = self.runtime.devices().statuses();
        // Present but never opened: not in the registry (DP-USB-01).
        let mut unopened: BTreeMap<DeviceId, DeviceAvailability> = self.unavailable_devices.clone();
        unopened.extend(self.device_problems.iter().map(|(id, a)| (id.clone(), *a)));
        unopened.retain(|id, _| !registry.iter().any(|status| status.device == *id));
        let unopened = unopened.into_iter().map(|(id, availability)| {
            let model = self.runtime.catalog().get(&id.model);
            DeviceInfo {
                descriptor: self.device_descriptor(&id),
                model_name: model.map_or_else(|| id.model.to_string(), |m| m.name.clone()),
                layout: self.runtime.device_layout_status(&id),
                state: ConnectionState::Disconnected,
                page: None,
                source: self.options.backend.source(&id).into(),
                previous_layout: None,
                page_id: None,
                availability: Some(availability),
                never_opened: true,
                id,
            }
        });
        registry
            .into_iter()
            .map(|status| {
                let model = self.runtime.catalog().get(&status.device.model);
                let page_id = self.runtime.current_page(&status.device);
                let page = page_id.and_then(|page| {
                    self.runtime
                        .layout_of(&status.device)
                        .and_then(|layout| layout.page(page))
                        .map(|page| page.name.clone())
                });
                DeviceInfo {
                    descriptor: self.device_descriptor(&status.device),
                    model_name: model
                        .map_or_else(|| status.device.model.to_string(), |m| m.name.clone()),
                    // The layout this device shows (it may have switched
                    // to another layout of the profile).
                    layout: self.runtime.device_layout_status(&status.device),
                    state: status.state,
                    page,
                    source: self.options.backend.source(&status.device).into(),
                    previous_layout: self.runtime.layout_history(&status.device).last().copied(),
                    page_id,
                    availability: Some(self.availability(&status.device, status.state)),
                    never_opened: false,
                    id: status.device,
                }
            })
            .chain(unopened)
            .collect()
    }

    fn status(&self) -> AgentStatus {
        AgentStatus {
            version: VERSION.into(),
            protocol: PROTOCOL_VERSION,
            pid: std::process::id(),
            started_at: self.started_at,
            data_dir: self.options.paths.data_dir.display().to_string(),
            log_dir: self.options.paths.log_dir.display().to_string(),
            endpoint: self.endpoint.clone(),
            backend: self.options.backend.name().into(),
            profiles: self.profiles(),
            active_profile: self.active_profile_info(),
            // Not shown (tray, status) while no project context provider
            // is active; the stored active project is kept.
            active_project: self
                .runtime
                .active_project()
                .filter(|_| self.project_context_active())
                .cloned(),
            devices: self.device_infos(),
            brightness: self.brightness,
            last_input_at: self.last_input_at,
            security: self.security,
            protection: self.protection,
            lock_reason: self.lock_reason,
            security_problem: self.security_problem.clone(),
            waiting_for_key_store: self.key_pending,
            screen_lock_detection: self.options.screen_lock.is_some(),
            running_executions: Some(
                u32::try_from(self.executions.running_count()).unwrap_or(u32::MAX),
            ),
            distribution: Some(DistributionRecord::current()),
            locale: self.locale.clone(),
            tray: Some(self.tray),
        }
    }

    /// The app's language (`setLocale`): plugin texts follow it, and only
    /// the keys whose texts DeckPilot or a plugin's translations produce
    /// are drawn again (titles the user wrote stay as they are); the tray
    /// follows with the next status.
    fn set_locale(&mut self, locale: String) {
        if self.locale.as_deref() == Some(locale.as_str()) {
            return;
        }
        info!(%locale, "the app's language changed");
        self.plugins.set_locale(&locale);
        self.locale = Some(locale);
        // Plugin key states are asked again, in the new language.
        self.states.invalidate();
        self.render_all();
        self.publish();
    }

    /// Puts the texts of `faces` that come from a catalog (DeckPilot's own,
    /// or an action's default name, a plugin's in its translations) into
    /// the app's language. Every other text stays.
    fn localize_faces(&self, faces: &mut [(ControlId, KeyFace)]) {
        let language =
            deckpilot_core::i18n::Language::from_tag(self.locale.as_deref().unwrap_or("en"));
        let names =
            |action_type: &str, title: &str| self.plugins.default_action_name(action_type, title);
        for (_, face) in faces.iter_mut().filter(|(_, f)| f.has_translated_text()) {
            face.localize(language, &names);
        }
    }

    fn publish(&self) {
        let _ = self.handle.events.send(AgentEvent::State {
            status: Box::new(self.status()),
        });
    }
}

/// What an animated key shows under its effect: its scrolling title, or
/// its still image from the frame cache (black for an empty face).
fn animated_base(
    frames: &mut render::FrameCache,
    icons: &render::Icons,
    look: deckpilot_core::DefaultAppearance,
    (control, face): (ControlId, &KeyFace),
    (width, height): (u32, u32),
    scrolling: bool,
) -> crate::animation::Base {
    if scrolling {
        crate::animation::Base::Marquee(Box::new(crate::marquee::ScrollingKey {
            control,
            face: face.clone(),
            width,
            height,
            look,
        }))
    } else if face.is_empty() {
        crate::animation::Base::Still(deckpilot_device::Frame::filled(width, height, [0; 3]))
    } else {
        crate::animation::Base::Still(frames.frame(face, width, height, icons, &look))
    }
}

/// Whether the title of `face` scrolls at `width` x `height`: a marquee
/// title wider than the key (cheap for every other face).
fn scrolls(face: &KeyFace, width: u32, height: u32, icons: &render::Icons) -> bool {
    face.appearance
        .as_ref()
        .is_some_and(|look| look.text().mode == deckpilot_core::TextMode::Marquee)
        && deckpilot_render::marquee(face, width, height, icons).is_some()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn locked() -> IpcError {
    IpcError::new(ErrorCode::Locked, "the configuration is locked")
}

/// The agent's state for the database at `path`, without opening it.
fn security_state(path: &std::path::Path) -> Result<SecurityState, StorageError> {
    Ok(match Vault::new(path).state()? {
        DatabaseState::Missing => SecurityState::Uninitialized,
        DatabaseState::Plaintext => SecurityState::LegacyPlaintext,
        DatabaseState::Encrypted => SecurityState::Locked,
    })
}

/// A reload longer than this is reported with the time of each stage: the
/// app waits a few seconds for a reload after a save, and nothing else is
/// answered while one runs.
const SLOW_RELOAD: Duration = Duration::from_millis(500);

/// The agent's log of runs outside their action's contexts
/// (`deckpilot_core::contexts`, decision D1: warn, do not refuse). The
/// engine reports the first run of each context, workflow and action
/// instance since the configuration was loaded; it ran.
struct ContextLog;

impl deckpilot_core::ContextWarnings for ContextLog {
    fn warn(&self, warning: &deckpilot_core::ContextWarning) {
        warn!(
            action = %warning.name,
            action_type = %warning.action_type,
            workflow = ?warning.workflow,
            device = ?warning.device.as_ref().map(ToString::to_string),
            reason = %warning.reason,
            "an action ran where it is not meant to run; it still runs (contexts are advisory)"
        );
    }
}

/// How long each stage of a configuration reload took, so a slow one says
/// where the time went (the database, the plugin worker, rendering).
struct ReloadStages {
    started: std::time::Instant,
    last: std::time::Instant,
    stages: Vec<(&'static str, Duration)>,
}

impl ReloadStages {
    fn start() -> Self {
        let now = std::time::Instant::now();
        Self {
            started: now,
            last: now,
            stages: Vec::new(),
        }
    }

    /// The stage `name` ended now.
    fn done(&mut self, name: &'static str) {
        let now = std::time::Instant::now();
        self.stages.push((name, now.duration_since(self.last)));
        self.last = now;
    }

    /// `machine 1 ms, modules 5210 ms, …`.
    fn describe(&self) -> String {
        self.stages
            .iter()
            .map(|(name, took)| format!("{name} {} ms", took.as_millis()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Logs the stages: a warning for a slow reload, otherwise at debug.
    fn report(&self) {
        let total = self.last.duration_since(self.started);
        let stages = self.describe();
        if total >= SLOW_RELOAD {
            warn!(total_ms = total.as_millis(), %stages, "the configuration reload was slow");
        } else {
            debug!(total_ms = total.as_millis(), %stages, "configuration reload stages");
        }
    }
}

fn load_modules(store: &SqliteStore) -> Result<ModuleRegistry, StorageError> {
    let (modules, problems) = crate::plugins::configured_modules(&store.module_states()?);
    // Schemas of all registered modules, enabled or not.
    store.apply_module_schemas(&modules.schemas())?;
    for problem in problems {
        warn!(%problem, "stored module state was not applied");
    }
    Ok(modules)
}

/// Registers one module per installed plugin, after the built-in ones (a
/// plugin id has a `.`, so it never collides with a built-in id). Their
/// state comes from the plugin store, never from the `modules` table. The
/// legacy action types of migrated modules are routed as the migration
/// engine decided (`plugins/migration.rs`).
fn register_plugin_modules(modules: &mut ModuleRegistry, plugins: &crate::plugins::PluginRuntime) {
    modules.set_legacy_routing(plugins.legacy_routing());
    for module in plugins.modules() {
        let id = module.manifest().id.clone();
        if let Err(error) = modules.register(module) {
            warn!(plugin = %id, %error, "a plugin's actions cannot be registered");
        }
    }
}

fn load_active(
    store: &SqliteStore,
) -> Result<(Option<deckpilot_core::Profile>, Option<ProjectId>), StorageError> {
    let Some(id) = store.active_profile()? else {
        return Ok((None, None));
    };
    // With the project variables' definitions: what runs resolve
    // `projects.current.<key>` with.
    let profile = store.load_profile_with_project_variables(id)?;
    let project = store.active_project(id)?;
    Ok((profile, project))
}

fn engine_error(error: &EngineError) -> IpcError {
    let code = match error {
        EngineError::UnknownAction(_)
        | EngineError::UnknownWorkflow(_)
        | EngineError::UnknownProject(_) => ErrorCode::NotFound,
        EngineError::NoActiveProfile | EngineError::Context(_) => ErrorCode::Failed,
        EngineError::InvalidWorkflow(_) => ErrorCode::InvalidRequest,
    };
    IpcError::new(code, error.to_string())
}

fn storage_error(error: &StorageError) -> IpcError {
    warn!(%error, "storage error");
    IpcError::new(ErrorCode::Failed, error.to_string())
}

fn failed(message: String) -> IpcError {
    IpcError::new(ErrorCode::Failed, message)
}

/// Options used by `main`: USB devices through the HID driver (unless
/// `usb` is false, e.g. in tests that must not touch a plugged-in Stream
/// Deck), plus one simulated device per model in `mock_models`
/// (development without hardware).
pub fn default_options(paths: AgentPaths, mock_models: &[DeviceModel], usb: bool) -> AgentOptions {
    let mut backend = CombinedBackend::default();
    if usb {
        backend = backend.with(Box::new(deckpilot_hid::ElgatoBackend::new()));
    }
    let mock = (!mock_models.is_empty()).then(|| {
        let mock = MockBackend::new();
        for (index, model) in mock_models.iter().enumerate() {
            mock.plug(
                model,
                &format!(
                    "SIM-{}-{:02}",
                    model
                        .id
                        .as_str()
                        .rsplit('.')
                        .next()
                        .unwrap_or("dev")
                        .to_uppercase(),
                    index + 1
                ),
            );
        }
        mock
    });
    if let Some(mock) = &mock {
        backend = backend.with(Box::new(mock.clone()));
    }
    let autostart = match Autostart::for_current_exe(deckpilot_distribution::current()) {
        Ok(autostart) => {
            if let Err(error) = autostart.repair() {
                warn!(%error, "cannot update the autostart entry");
            }
            Some(autostart)
        }
        Err(error) => {
            warn!(%error, "autostart is unavailable");
            None
        }
    };
    AgentOptions {
        paths,
        backend: Box::new(backend),
        mock,
        rescan_interval: Duration::from_secs(2),
        autostart,
        open_desktop: Some(Box::new(crate::launcher::open_desktop)),
        open_window: Some(Box::new(crate::launcher::open_window)),
        key_store: security::system_key_store(),
        auto_lock_check: AUTO_LOCK_CHECK,
        cancel_grace: executions::CANCEL_GRACE,
        clock: options_clock(),
        screen_lock: deckpilot_presence::screen_lock_monitor().map(Arc::from),
        notifier: Some(crate::notifications::native()),
    }
}

/// The agent's clock: the system's. Test only (feature `test-hooks`, never
/// read by a release build): with `DECKPILOT_TEST_CLOCK_OFFSET` naming a
/// file, the clock runs as many seconds ahead as the file says (read at
/// every look at the clock), so an end-to-end test of a separate agent
/// process can make a schedule due without waiting for it.
fn options_clock() -> Clock {
    #[cfg(feature = "test-hooks")]
    if let Some(path) = std::env::var_os("DECKPILOT_TEST_CLOCK_OFFSET") {
        let path = std::path::PathBuf::from(path);
        return Arc::new(move || {
            let ahead = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.trim().parse::<u64>().ok())
                .unwrap_or(0);
            SystemTime::now() + Duration::from_secs(ahead)
        });
    }
    system_clock()
}

/// Completes on Ctrl+C, and on SIGTERM on Unix.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Sleeps until `due`; never resolves without one (its `select!` arm is
/// disabled then).
async fn sleep_until_some(due: Option<tokio::time::Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due).await,
        None => std::future::pending().await,
    }
}

impl Agent {
    /// The key effects of `devices` changed: watching connections
    /// (`watchKeyEffects`) send their list again (nobody listening is
    /// fine), and the devices connected are drawn again.
    fn key_effects_changed(&mut self, devices: deckpilot_core::key_effects::Changed) {
        let _ = self.handle.key_effects_changed.send(devices.clone());
        for device in devices {
            if self.sessions.contains_key(&device) {
                self.render(&device, false);
            }
        }
    }

    /// How long until the next key effect ends by itself, on the clock
    /// the effects are timed by; `None` when none does.
    fn next_key_effect_end(&self) -> Option<Duration> {
        let state = self.key_effects.lock();
        let end = state.registry.next_end_after(self.key_effects_reported)?;
        Some(end.saturating_sub(state.now()))
    }

    /// A key effect ended by itself: watchers get their list again, which
    /// no longer has it (#703). Read only: the registry lets go of it at
    /// its next change, as before, and nothing is drawn (the animator
    /// already shows what is under it, at the effect's end).
    fn on_key_effects_due(&mut self) {
        let ended = {
            let state = self.key_effects.lock();
            let now = state.now();
            let ended = state
                .registry
                .ending_between(self.key_effects_reported, now);
            self.key_effects_reported = now;
            ended
        };
        self.key_effects_ended(ended);
    }

    /// Key effects of `devices` ended by themselves: watching connections
    /// (`watchKeyEffects`) send their list again. The devices are not
    /// drawn again (their animators already did).
    fn key_effects_ended(&self, devices: deckpilot_core::key_effects::Changed) {
        if !devices.is_empty() {
            let _ = self.handle.key_effects_changed.send(devices);
        }
    }

    /// *Allow running commands* (the `system` module's setting, read
    /// whether the module is on or not): Run Command nodes may run.
    fn commands_allowed(&self) -> bool {
        use deckpilot_modules::system;
        self.modules
            .modules()
            .into_iter()
            .find(|m| m.manifest.id.as_str() == system::MODULE_ID)
            .and_then(|m| m.config_values.boolean(system::ALLOW_COMMANDS))
            .unwrap_or(false)
    }

    /// *Allow sessions* (the `terminal` module's setting): Interactive
    /// Terminal nodes may start sessions.
    fn sessions_allowed(&self) -> bool {
        use deckpilot_modules::terminal;
        self.modules
            .modules()
            .into_iter()
            .find(|m| m.manifest.id.as_str() == terminal::MODULE_ID)
            .and_then(|m| m.config_values.boolean(terminal::ALLOW_SESSIONS))
            .unwrap_or(false)
    }

    /// Stores `executable` in the terminal allow-list (the user consented
    /// to it in a workflow run).
    fn store_allowed_executable(&mut self, executable: &std::path::Path) {
        use deckpilot_modules::terminal;
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let Ok(module) = deckpilot_core::ModuleId::new(terminal::MODULE_ID) else {
            return;
        };
        let mut states = match store.module_states() {
            Ok(states) => states,
            Err(error) => {
                warn!(%error, "cannot store the allowed program");
                return;
            }
        };
        let mut settings = states.remove(&module).unwrap_or_default();
        // A shell removed from the allowed executables earlier has lost its
        // permission to receive values of variables: allowing it again here
        // never restores that.
        settings.config = terminal::without_unlisted_shells(&settings.config);
        let mut list = settings
            .config
            .text(terminal::ALLOWED_EXECUTABLES)
            .unwrap_or_default()
            .to_owned();
        let line = executable.to_string_lossy();
        if list.lines().any(|l| l.trim() == line) {
            return;
        }
        if !list.is_empty() && !list.ends_with('\n') {
            list.push('\n');
        }
        list.push_str(&line);
        settings.config = settings.config.with(
            terminal::ALLOWED_EXECUTABLES,
            deckpilot_core::ParameterValue::Text(list),
        );
        if let Err(error) = store.set_module_state(&module, &settings) {
            warn!(%error, "cannot store the allowed program");
        }
    }

    /// The executables the user allowed for terminal sessions (the
    /// `terminal` module's setting, read whether the module is on or not).
    fn allowed_executables(&self) -> Vec<std::path::PathBuf> {
        use deckpilot_modules::terminal;
        self.modules
            .modules()
            .into_iter()
            .find(|m| m.manifest.id.as_str() == terminal::MODULE_ID)
            .and_then(|m| {
                m.config_values
                    .text(terminal::ALLOWED_EXECUTABLES)
                    .map(crate::terminal::policy::allowed_list)
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
impl AgentHandle {
    /// A handle without an agent behind it: the requests sent to it arrive
    /// on the returned receiver, and the test emits its events.
    pub(crate) fn detached() -> (Self, mpsc::UnboundedReceiver<Command>) {
        let (commands, received) = mpsc::unbounded_channel();
        let (_, work_session) = work_session::WorkSessions::new(SystemTime::UNIX_EPOCH);
        let events = broadcast::channel(16).0;
        let handle = Self {
            commands,
            terminals: Arc::new(crate::terminal::Terminals::new(events.clone(), None)),
            events,
            plugin_events: broadcast::channel(16).0,
            key_states: broadcast::channel(16).0,
            live_preview: broadcast::channel(16).0,
            plugin_dialogs: Arc::default(),
            key_effects: crate::effects::SharedEffects::new(crate::marquee::monotonic_clock()),
            key_effects_changed: broadcast::channel(16).0,
            stored_profiles: crate::effects::StoredProfiles::default(),
            desktop_clients: Arc::new(AtomicUsize::new(0)),
            work_session,
            variable_redraws: Arc::new(AtomicUsize::new(0)),
        };
        (handle, received)
    }

    /// Sends `event` to the connections that subscribed.
    pub(crate) fn emit_for_test(&self, event: AgentEvent) {
        let _ = self.events.send(event);
    }
}

#[cfg(test)]
mod reload_stage_tests {
    use super::*;

    #[test]
    fn stages_are_named_in_order_with_their_times() {
        let mut stages = ReloadStages::start();
        stages.done("machine");
        std::thread::sleep(Duration::from_millis(20));
        stages.done("modules");
        let described = stages.describe();
        let (machine, modules) = described.split_once(", ").unwrap();
        assert!(machine.starts_with("machine ") && machine.ends_with(" ms"));
        let took: u64 = modules
            .strip_prefix("modules ")
            .and_then(|m| m.strip_suffix(" ms"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(took >= 20, "{described}");
        assert!(stages.last.duration_since(stages.started) >= Duration::from_millis(20));
    }
}
