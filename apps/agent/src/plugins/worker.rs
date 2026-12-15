//! The plugin worker thread. It owns the [`PluginService`] while the
//! configuration is unlocked and answers plugin requests one at a time, so
//! installs and verifications never run on the agent's service task.
//! Invocations are prepared here and run on the plugin's lane
//! (`lane.rs`, one thread per host), so a slow plugin blocks neither this
//! thread nor other plugins.
//!
//! After every change the worker publishes the installed plugins
//! ([`CatalogPlugin`]) for the agent's module registry and tells the
//! service task, which registers them as modules (`engine.rs`).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use deckpilot_core::alias::LegacyRouting;
use deckpilot_ipc::plugins::PluginEvent;
use deckpilot_ipc::{AgentEvent, IpcError, Request, Response};
use deckpilot_plugin_abi::capability::RunContext;
use deckpilot_plugin_abi::{ActionOutcome, Params};
use deckpilot_plugin_store::StoreKey;
use deckpilot_plugin_supervisor::AbortSignal;
use tokio::sync::{broadcast, oneshot};
use tracing::{info, warn};

use super::PluginSettings;
use super::engine::CatalogPlugin;
use super::executor::resources::InvocationResources;
use super::lane::LaneEnd;
use super::migration::LegacySnapshot;
use super::service::{PluginService, closed_status, open_problem, store_unavailable};
use super::variables::PublishedVariables;

/// How long stopping waits for the worker (hosts get a grace period each).
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Where the plugin runtime reports: agent events, plugin events
/// (progress, state), and the agent's notifier for plugin notifications
/// (the status bar of open app windows and the desktop).
#[derive(Debug, Clone)]
pub(crate) struct Events {
    pub agent: broadcast::Sender<AgentEvent>,
    pub plugins: broadcast::Sender<PluginEvent>,
    pub notifier: Arc<dyn deckpilot_core::notify::Notifier>,
    /// Plugin dialogs and the app connections that show them.
    pub dialogs: Arc<crate::plugin_dialogs::PluginDialogs>,
    /// The agent's project context (plugin API 1.9); without it the
    /// project operations and `profile.read` are `unavailable`.
    pub projects: Option<Arc<dyn crate::service::plugin_projects::ProjectHost>>,
    /// Calls (plugin API 1.16); without it the `call.*` operations are
    /// `calls-provider-offline`.
    pub calls: Option<Arc<dyn crate::service::plugin_calls::CallsHost>>,
    /// The agent's script store (plugin API 1.14); without it every run of
    /// `deckpilot.scripts` ends with `scriptMissing`.
    pub scripts: Option<Arc<dyn crate::plugins::script_host::ScriptHost>>,
    /// The agent's key effects (plugin API 1.15); without them
    /// `keyEffect.*` is `unavailable`.
    pub key_effects: Option<Arc<super::executor::key_effects::PluginKeyEffects>>,
}

/// Why an engine invocation produced no outcome: a stable code for the
/// action result, and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EngineFailure {
    pub code: String,
    pub message: String,
}

pub(super) type EngineReply = Result<ActionOutcome, EngineFailure>;
/// The answer to a state call for the engine.
pub(super) type StateReply = Result<deckpilot_plugin_abi::StateOutcome, EngineFailure>;

pub(super) enum Message {
    Open(StoreKey),
    Close,
    Rekey(StoreKey, StoreKey),
    Request(Request, oneshot::Sender<Result<Response, IpcError>>),
    /// What `deckpilot.db` says about the modules that can migrate, after
    /// the agent loaded its modules (`migration.rs`).
    Migrate(Box<LegacySnapshot>),
    /// The agent's built-in modules, after every module load (dependencies
    /// on them).
    Builtins(Vec<deckpilot_plugin_store::deps::BuiltinModule>),
    /// A plugin action from the workflow engine.
    Invoke {
        plugin: String,
        action: String,
        params: Params,
        /// The bindings of its `resource` parameters and the run's
        /// project roles (plugin API 1.9).
        resources: Box<InvocationResources>,
        /// What started the run (G8).
        run: RunContext,
        abort: AbortSignal,
        reply: mpsc::SyncSender<EngineReply>,
    },
    /// The state of a key bound to a plugin action (`dp_state`).
    KeyState {
        plugin: String,
        action: String,
        params: Params,
        /// Which key it is ([`RunContext::key_scope`]).
        scope: Option<String>,
        abort: AbortSignal,
        reply: mpsc::SyncSender<StateReply>,
    },
    /// The app's language (protocol 13).
    Locale(String),
    /// The rest of a background registry attempt that verified the
    /// registry, each a turn of its own behind what waits meanwhile.
    RegistryFollowUp(FollowUp),
    /// A lane ended by itself (crash loop, weak sandbox, panic).
    LaneEnded {
        plugin: String,
        lane: u64,
        why: LaneEnd,
    },
    Stop,
}

/// What is left of a background registry attempt (each step bounded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FollowUp {
    Storefront,
    Icons,
}

/// Hands engine invocations to the worker. Cheap to clone; held by every
/// plugin action handler.
#[derive(Debug, Clone)]
pub(crate) struct Invoker(mpsc::Sender<Message>, super::key_state::StateBook);

impl Invoker {
    /// An invoker whose worker is gone: every invocation is `None`.
    #[cfg(test)]
    pub fn detached() -> Self {
        Self(mpsc::channel().0, super::key_state::StateBook::default())
    }

    /// Queues an invocation of a run that `run` describes; `None` when the
    /// worker is gone. The answer arrives on the returned channel;
    /// dropping it discards a late one.
    pub fn invoke(
        &self,
        plugin: String,
        action: String,
        params: Params,
        resources: InvocationResources,
        run: RunContext,
        abort: AbortSignal,
    ) -> Option<Receiver<EngineReply>> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.0
            .send(Message::Invoke {
                plugin,
                action,
                params,
                resources: Box::new(resources),
                run,
                abort,
                reply,
            })
            .ok()?;
        Some(answer)
    }

    /// Queues a state call for a key bound to `action` with `params`;
    /// `None` when the worker is gone. Refused at once (`plugin-busy`)
    /// while the plugin runs or waits for anything else.
    pub fn key_state(
        &self,
        plugin: String,
        action: String,
        params: Params,
        scope: Option<String>,
        abort: AbortSignal,
    ) -> Option<Receiver<StateReply>> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.0
            .send(Message::KeyState {
                plugin,
                action,
                params,
                scope,
                abort,
                reply,
            })
            .ok()?;
        Some(answer)
    }

    /// What the agent remembers about plugin key states between calls.
    pub fn book(&self) -> &super::key_state::StateBook {
        &self.1
    }
}

/// Called after the installed plugins changed (on the worker thread).
pub(crate) type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug)]
pub(super) struct PluginWorker {
    tx: mpsc::Sender<Message>,
    thread: Option<JoinHandle<()>>,
    catalog: Arc<Mutex<Vec<CatalogPlugin>>>,
    routing: Arc<Mutex<LegacyRouting>>,
    values: PublishedVariables,
    /// Plugin key states between calls, shared with every invoker.
    book: super::key_state::StateBook,
}

struct State {
    settings: PluginSettings,
    data_dir: PathBuf,
    events: Events,
    service: Option<PluginService>,
    /// Why the store did not open (wrong key, newer schema…).
    problem: Option<String>,
    unlocked: bool,
    /// For lanes to report their end.
    tx: mpsc::Sender<Message>,
    /// The installed plugins as last published, and whom to tell.
    published: Arc<Mutex<Vec<CatalogPlugin>>>,
    notify: Notify,
    /// The plugins' published variable values, shared with their modules.
    values: PublishedVariables,
    /// The routing of migrated modules as last published.
    routing: Arc<Mutex<LegacyRouting>>,
    /// Whether the migration pass of this opening of the store ran (it
    /// runs once, with the first snapshot after the store opened).
    migrated: bool,
    /// The agent's built-in modules as last sent, for every opening of
    /// the store.
    builtins: Vec<deckpilot_plugin_store::deps::BuiltinModule>,
    /// The app's language as last sent, for every opening of the store.
    locale: Option<String>,
}

impl State {
    fn open(&mut self, key: &StoreKey) {
        self.close();
        self.unlocked = true;
        self.migrated = false;
        let tx = Mutex::new(self.tx.clone());
        let ended = Arc::new(move |plugin: &str, lane: u64, why: LaneEnd| {
            if let Ok(tx) = tx.lock() {
                let _ = tx.send(Message::LaneEnded {
                    plugin: plugin.to_owned(),
                    lane,
                    why,
                });
            }
        });
        match PluginService::open(
            &self.settings,
            &self.data_dir,
            key,
            self.events.clone(),
            ended,
            self.values.clone(),
        ) {
            Ok(mut service) => {
                info!("plugin store opened");
                service.set_builtins(self.builtins.clone());
                if let Some(locale) = &self.locale {
                    service.set_locale(locale);
                }
                self.service = Some(service);
                self.problem = None;
            }
            Err(error) => {
                let problem = open_problem(&error);
                warn!(%problem, "plugins are unavailable");
                self.problem = Some(problem);
            }
        }
    }

    fn close(&mut self) {
        if let Some(mut service) = self.service.take() {
            service.shutdown();
            info!("plugin store closed");
        }
        self.unlocked = false;
        self.problem = None;
    }

    fn rekey(&mut self, old: &StoreKey, new: &StoreKey) {
        self.close();
        let path = deckpilot_plugin_store::Layout::new(&self.data_dir).database();
        if !path.exists() {
            return;
        }
        match deckpilot_plugin_store::Database::rekey(&path, old, new) {
            Ok(()) => info!("plugins.db re-encrypted for the new configuration key"),
            Err(error) => warn!(%error, "plugins.db could not be re-encrypted"),
        }
    }

    fn unavailable(&self) -> IpcError {
        match &self.problem {
            Some(problem) => store_unavailable(problem),
            None => super::locked(),
        }
    }

    fn request(&mut self, request: Request, reply: oneshot::Sender<Result<Response, IpcError>>) {
        match (&mut self.service, request) {
            // Answered from the plugin's lane when the action finished.
            (
                Some(service),
                Request::InvokePluginAction {
                    plugin,
                    action,
                    params,
                },
            ) => service.invoke(&plugin, &action, &params, reply),
            // Answered from the plugin's lane when its test finished
            // (plugin API 1.14).
            (Some(service), Request::TestPluginConnection { plugin, connection }) => {
                service.test_connection(&plugin, &connection, reply);
            }
            (Some(service), request) => {
                let answer = service.handle(request);
                // Before the answer: the agent then registers the new
                // state before the client's next request arrives.
                self.publish();
                let _ = reply.send(answer);
                if let Some(service) = &mut self.service {
                    service.after_reply();
                }
            }
            (None, Request::GetPluginRuntime) => {
                let _ = reply.send(Ok(Response::PluginRuntime {
                    status: Box::new(closed_status(self.problem.as_deref(), self.unlocked)),
                }));
            }
            (None, _) => {
                let _ = reply.send(Err(self.unavailable()));
            }
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Open(key) => self.open(&key),
            Message::Close => self.close(),
            Message::Rekey(old, new) => self.rekey(&old, &new),
            Message::Request(request, reply) => self.request(request, reply),
            Message::Builtins(builtins) => {
                if let Some(service) = &mut self.service {
                    service.set_builtins(builtins.clone());
                }
                self.builtins = builtins;
                self.publish();
            }
            Message::Migrate(snapshot) => {
                if let Some(service) = &mut self.service {
                    // The pass runs once per opening; every snapshot is
                    // kept for the user's decisions.
                    let first = !self.migrated;
                    self.migrated = true;
                    service.migrate(*snapshot, first);
                }
            }
            Message::Invoke {
                plugin,
                action,
                params,
                resources,
                run,
                abort,
                reply,
            } => {
                if let Some(service) = &mut self.service {
                    service
                        .invoke_for_engine(&plugin, &action, params, *resources, run, abort, reply);
                } else {
                    let error = self.unavailable();
                    let _ = reply.try_send(Err(EngineFailure {
                        code: "plugin-unavailable".into(),
                        message: error.message,
                    }));
                }
            }
            Message::KeyState {
                plugin,
                action,
                params,
                scope,
                abort,
                reply,
            } => {
                if let Some(service) = &mut self.service {
                    service.key_state_for_engine(&plugin, &action, params, scope, abort, reply);
                } else {
                    let error = self.unavailable();
                    let _ = reply.try_send(Err(EngineFailure {
                        code: "plugin-unavailable".into(),
                        message: error.message,
                    }));
                }
            }
            Message::Locale(locale) => {
                if let Some(service) = &mut self.service {
                    service.set_locale(&locale);
                }
                self.locale = Some(locale);
            }
            Message::RegistryFollowUp(step) => self.follow_up(step),
            Message::LaneEnded { plugin, lane, why } => {
                if let Some(service) = &mut self.service {
                    service.lane_ended(&plugin, lane, why);
                }
            }
            Message::Stop => {}
        }
    }

    /// When the open store's registry is due to be tried again.
    fn registry_retry_due(&self) -> Option<Instant> {
        self.service.as_ref()?.registry_retry_due()
    }

    fn retry_registry(&mut self) {
        if let Some(service) = &mut self.service
            && service.retry_registry()
        {
            let _ = self
                .tx
                .send(Message::RegistryFollowUp(FollowUp::Storefront));
        }
    }

    fn follow_up(&mut self, step: FollowUp) {
        let Some(service) = &mut self.service else {
            return;
        };
        match step {
            FollowUp::Storefront => {
                if service.registry_storefront() {
                    let _ = self.tx.send(Message::RegistryFollowUp(FollowUp::Icons));
                }
            }
            FollowUp::Icons => service.after_reply(),
        }
    }

    fn retry_aborted(&mut self) {
        if let Some(service) = &mut self.service {
            service.registry_retry_aborted();
        }
    }

    fn catalog(&self) -> Vec<CatalogPlugin> {
        self.service
            .as_ref()
            .map(PluginService::catalog)
            .unwrap_or_default()
    }

    /// Publishes the installed plugins and the routing of migrated modules
    /// when they changed, and says so. Without an open store every module
    /// is routed to its built-in.
    fn publish(&self) {
        let catalog = catch_unwind(AssertUnwindSafe(|| self.catalog())).unwrap_or_else(|_| {
            warn!("the plugin catalog could not be read");
            Vec::new()
        });
        let routing = catch_unwind(AssertUnwindSafe(|| {
            self.service
                .as_ref()
                .map(PluginService::legacy_routing)
                .unwrap_or_default()
        }))
        .unwrap_or_default();
        let mut changed = match self.published.lock() {
            Ok(mut current) if *current != catalog => {
                *current = catalog;
                true
            }
            _ => false,
        };
        if let Ok(mut current) = self.routing.lock()
            && *current != routing
        {
            info!(?routing, "module routing changed");
            *current = routing;
            changed = true;
        }
        if changed {
            (self.notify)();
        }
    }
}

impl PluginWorker {
    pub fn start(
        settings: PluginSettings,
        data_dir: &Path,
        events: Events,
        notify: Notify,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<Message>();
        let catalog = Arc::new(Mutex::new(Vec::new()));
        let routing = Arc::new(Mutex::new(LegacyRouting::default()));
        let values = PublishedVariables::default();
        let mut state = State {
            routing: routing.clone(),
            migrated: false,
            builtins: Vec::new(),
            locale: None,
            values: values.clone(),
            settings,
            data_dir: data_dir.to_path_buf(),
            events,
            service: None,
            problem: None,
            unlocked: false,
            tx: tx.clone(),
            published: catalog.clone(),
            notify,
        };
        let thread = std::thread::Builder::new()
            .name("plugins".into())
            .spawn(move || {
                loop {
                    // A background registry attempt that is due runs
                    // before the next message (so a busy worker cannot put
                    // it off); waiting for one is waiting for a message
                    // with a deadline, so `Stop` ends the wait at once.
                    let due = state.registry_retry_due();
                    if due.is_some_and(|due| due <= Instant::now()) {
                        if catch_unwind(AssertUnwindSafe(|| state.retry_registry())).is_err() {
                            warn!("the plugin worker caught a panic in a registry retry");
                            // Planned again (or, if that panics too, no
                            // more automatic retries until a refresh).
                            if catch_unwind(AssertUnwindSafe(|| state.retry_aborted())).is_err() {
                                warn!("automatic registry retries stopped until the next refresh");
                            }
                        }
                        state.publish();
                        continue;
                    }
                    let message = match due {
                        Some(due) => {
                            match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                                Ok(message) => message,
                                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        None => match rx.recv() {
                            Ok(message) => message,
                            Err(mpsc::RecvError) => break,
                        },
                    };
                    if matches!(message, Message::Stop) {
                        break;
                    }
                    let checks =
                        !matches!(message, Message::Invoke { .. } | Message::KeyState { .. });
                    // A panic in the plugin backend (store, broker,
                    // registry) is logged and answered by dropping the
                    // reply; it never reaches the agent.
                    if catch_unwind(AssertUnwindSafe(|| state.handle(message))).is_err() {
                        warn!("the plugin worker caught a panic; the request failed");
                    }
                    if checks {
                        state.publish();
                    }
                }
                state.close();
                state.publish();
            })
            .map_err(|error| warn!(%error, "the plugin worker could not start"))
            .ok();
        Self {
            tx,
            thread,
            catalog,
            routing,
            values,
            book: super::key_state::StateBook::default(),
        }
    }

    /// The routing of migrated modules, as last published.
    pub fn legacy_routing(&self) -> LegacyRouting {
        self.routing.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// Hands the worker the app's language (protocol 13).
    pub fn locale(&self, locale: &str) {
        let _ = self.tx.send(Message::Locale(locale.to_owned()));
    }

    /// The name in the app's language of a plugin action when `title` is
    /// one of its default names (from the catalog as last published).
    pub fn default_action_name(&self, action_type: &str, title: &str) -> Option<String> {
        let catalog = self.catalog.lock().ok()?;
        catalog
            .iter()
            .find_map(|plugin| plugin.default_name(action_type, title))
    }

    /// Hands the worker the agent's built-in modules.
    pub fn builtins(&self, builtins: Vec<deckpilot_plugin_store::deps::BuiltinModule>) {
        let _ = self.tx.send(Message::Builtins(builtins));
    }

    /// Hands the worker what `deckpilot.db` says about the modules that
    /// can migrate.
    pub fn migrate(&self, snapshot: LegacySnapshot) {
        let _ = self.tx.send(Message::Migrate(Box::new(snapshot)));
    }

    /// The plugins' published variable values (for their modules'
    /// variable sources).
    pub fn values(&self) -> PublishedVariables {
        self.values.clone()
    }

    pub fn request(&self, request: Request, reply: oneshot::Sender<Result<Response, IpcError>>) {
        if let Err(mpsc::SendError(Message::Request(_, reply))) =
            self.tx.send(Message::Request(request, reply))
        {
            let _ = reply.send(Err(super::unavailable(&PluginSettings::default())));
        }
    }

    pub fn invoker(&self) -> Invoker {
        Invoker(self.tx.clone(), self.book.clone())
    }

    /// The installed plugins, as last published.
    pub fn catalog(&self) -> Vec<CatalogPlugin> {
        self.catalog.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn open(&self, key: StoreKey) {
        let _ = self.tx.send(Message::Open(key));
    }

    pub fn close(&self) {
        let _ = self.tx.send(Message::Close);
    }

    pub fn rekey(&self, old: StoreKey, new: StoreKey) {
        let _ = self.tx.send(Message::Rekey(old, new));
    }

    pub fn stop(mut self) {
        let _ = self.tx.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            let deadline = std::time::Instant::now() + STOP_WAIT;
            while !thread.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                warn!("the plugin worker did not stop in time");
            }
        }
    }
}
