//! Plugins (experimental; `docs/marketplace/agent-integration.md`).
//!
//! The plugin requests of IPC protocol 10 arrive here. Without the
//! `plugins` feature they are answered with "plugins not available", and
//! `getPluginRuntime` says why. With it plugins are on unless turned off
//! (`--disable-plugins`, `DECKPILOT_ENABLE_PLUGINS=0`), and they go to a
//! worker thread that owns the plugin store, the registry client and the
//! permission broker, and one lane thread per running plugin with its
//! supervisor ([`PluginRuntime`]). Installed plugins are also feature
//! modules of the agent's module registry ([`PluginRuntime::modules`],
//! `engine.rs`), so keys and workflows run their actions. Plugin code never runs in the
//! agent: every invocation goes through the supervisor to a sandboxed
//! `deckpilot-plugin-host` process.

use std::path::PathBuf;

use deckpilot_ipc::plugins::{PluginRuntimeStatus, reason};
use deckpilot_ipc::{ErrorCode, IpcError, Request, Response};
use tokio::sync::oneshot;

#[cfg(feature = "plugins")]
mod ambient;
#[cfg(feature = "plugins")]
mod bundled;
#[cfg(feature = "plugins")]
mod convert;
#[cfg(feature = "plugins")]
mod data;
#[cfg(feature = "plugins")]
mod engine;
#[cfg(feature = "plugins")]
mod executor;
/// What the agent's script store answers a Scripts run with
/// (`service::plugin_scripts`).
#[cfg(feature = "plugins")]
pub(crate) mod script_host {
    pub(crate) use super::executor::scripts::fs::protected::canonical;
    pub(crate) use super::executor::scripts::{
        Refusal, RunProject, RunRemote, RunRepository, ScriptHost, StoredScript,
    };
}
#[cfg(feature = "plugins")]
mod fetch;
#[cfg(feature = "plugins")]
pub mod key;
#[cfg(feature = "plugins")]
mod key_state;
#[cfg(feature = "plugins")]
mod lane;
#[cfg(feature = "plugins")]
mod locales;
#[cfg(feature = "plugins")]
mod migration;
#[cfg(feature = "plugins")]
mod official;
#[cfg(feature = "plugins")]
mod origins;
#[cfg(feature = "plugins")]
mod registry;
#[cfg(feature = "plugins")]
mod registry_retry;
#[cfg(feature = "plugins")]
mod service;
#[cfg(feature = "plugins")]
mod storefront;
#[cfg(feature = "plugins")]
mod tool_settings;
#[cfg(feature = "plugins")]
mod tools;
#[cfg(feature = "plugins")]
mod variables;
#[cfg(feature = "plugins")]
mod worker;

/// Whether this agent was built with the `plugins` feature.
pub const BUILT: bool = cfg!(feature = "plugins");

/// Whether plugins are on when neither the command line nor [`ENABLE_ENV`]
/// says otherwise: in every build with the `plugins` feature, so the
/// configuration app and the login item start the agent with plugins
/// without passing anything.
pub const ENABLED_BY_DEFAULT: bool = BUILT;
/// Environment variable that turns plugins on (`1`, like
/// [`ENABLE_SWITCH`]) or off (`0`, like [`DISABLE_SWITCH`]); unset, empty
/// or anything else leaves [`ENABLED_BY_DEFAULT`].
pub const ENABLE_ENV: &str = "DECKPILOT_ENABLE_PLUGINS";
/// Command-line switch that turns plugins on. The default of a build with
/// the `plugins` feature; still accepted, e.g. to override
/// `DECKPILOT_ENABLE_PLUGINS=0`.
pub const ENABLE_SWITCH: &str = "--enable-plugins";
/// Command-line switch that turns plugins off: plugin requests are
/// answered with "plugins not available" and nothing under `plugins/` in
/// the data directory is opened or created.
pub const DISABLE_SWITCH: &str = "--disable-plugins";
/// Environment variable naming the plugin host executable (development;
/// an installed application finds the host next to the agent).
pub const HOST_ENV: &str = "DECKPILOT_PLUGIN_HOST";
/// Environment variable naming a `bundled` directory of first-party
/// plugins (development and test builds only; an installed application
/// uses the one in its resources).
pub const BUNDLED_ENV: &str = "DECKPILOT_BUNDLED_PLUGINS";
/// Environment variable naming the local registry directory.
pub const REGISTRY_ENV: &str = "DECKPILOT_PLUGIN_REGISTRY";
/// Environment variable naming the registry's root keys (`roots.json`).
pub const REGISTRY_ROOTS_ENV: &str = "DECKPILOT_PLUGIN_REGISTRY_ROOTS";
/// Environment variable with the https URL of a registry site.
pub const REGISTRY_URL_ENV: &str = "DECKPILOT_PLUGIN_REGISTRY_URL";
/// Environment variable with the https URL packages are downloaded from.
pub const REGISTRY_RELEASES_URL_ENV: &str = "DECKPILOT_PLUGIN_REGISTRY_RELEASES_URL";

/// How plugins are set up for this agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginSettings {
    /// Plugin requests are answered. [`PluginSettings::from_env`] starts
    /// from [`ENABLED_BY_DEFAULT`] (on with the `plugins` feature);
    /// [`PluginSettings::default`] has it off, for embedders that opt in.
    pub enabled: bool,
    /// The `deckpilot-plugin-host` executable (development). Default: next
    /// to the agent's own executable, where the installers put it.
    pub host: Option<PathBuf>,
    /// The `bundled` directory of first-party plugins (`--bundled-plugins`,
    /// honoured by debug and test builds only). Default: the application's
    /// resources (`deckpilot_plugin_bundled::locate`).
    pub bundled: Option<PathBuf>,
    /// A local registry: a directory with the static site in `site/v1/`
    /// and the release assets in `releases/` (the layout the publishing
    /// tool writes).
    pub registry: Option<PathBuf>,
    /// A registry served over https: the URL of its site (documents at
    /// `<url>v1/…`). Exclusive with [`PluginSettings::registry`]. With
    /// root keys and neither set, the official site
    /// (`registry::DEFAULT_REGISTRY_URL`); without root keys, none.
    pub registry_url: Option<String>,
    /// Where packages are downloaded from (https; `<url><id>--v<version>/
    /// <file>`), instead of the release URL the registry pins. The bytes
    /// must still be the pinned ones.
    pub registry_releases_url: Option<String>,
    /// The registry's root role (`roots.json`), for builds without embedded
    /// roots (`DECKPILOT_REGISTRY_ROOT_PUBKEYS` at build time) and for
    /// development: it overrides embedded roots in debug and `test-hooks`
    /// builds only (`deckpilot_plugin_registry::roots::choose`). It must
    /// not come from the registry itself.
    pub registry_roots: Option<PathBuf>,
}

impl PluginSettings {
    /// Settings from the environment ([`ENABLE_ENV`], [`HOST_ENV`],
    /// [`REGISTRY_ENV`], [`REGISTRY_URL_ENV`], [`REGISTRY_RELEASES_URL_ENV`],
    /// [`REGISTRY_ROOTS_ENV`]); command-line options override them.
    pub fn from_env() -> Self {
        let path = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let text = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self {
            enabled: enabled_from(std::env::var(ENABLE_ENV).ok().as_deref()),
            host: path(HOST_ENV),
            bundled: path(BUNDLED_ENV),
            registry: path(REGISTRY_ENV),
            registry_url: text(REGISTRY_URL_ENV),
            registry_releases_url: text(REGISTRY_RELEASES_URL_ENV),
            registry_roots: path(REGISTRY_ROOTS_ENV),
        }
    }

    /// Applies a command-line switch that turns plugins on or off
    /// ([`ENABLE_SWITCH`], [`DISABLE_SWITCH`]; the last one given wins,
    /// and either wins over [`ENABLE_ENV`]). `false` for any other
    /// argument.
    pub fn apply_switch(&mut self, arg: &str) -> bool {
        match arg {
            ENABLE_SWITCH => self.enabled = true,
            DISABLE_SWITCH => self.enabled = false,
            _ => return false,
        }
        true
    }
}

/// Whether plugins are on, given the value of [`ENABLE_ENV`].
fn enabled_from(value: Option<&str>) -> bool {
    match value {
        Some("1") => true,
        Some("0") => false,
        _ => ENABLED_BY_DEFAULT,
    }
}

/// The pins of the bundled first-party plugins compiled into this agent
/// (`deckpilot-agent --print-bundled-pins`, for the release check
/// `tools/release-pipeline/check-bundled-plugins.sh`). A build without the
/// `plugins` feature bundles nothing.
pub fn embedded_pins() -> &'static [u8] {
    #[cfg(feature = "plugins")]
    {
        deckpilot_plugin_bundled::EMBEDDED_PINS
    }
    #[cfg(not(feature = "plugins"))]
    {
        b"{\"pinsVersion\":1,\"plugins\":[]}\n"
    }
}

/// Whether plugins may run here: only where the host has an OS sandbox
/// (macOS: Seatbelt; Linux: seccomp and Landlock; Windows: an `AppContainer`
/// with a Job Object, launched by the supervisor). On every platform each
/// started host must also report a **full** sandbox before it receives a
/// plugin (`service::host_config`); a host reporting `partial` or `none`
/// is stopped and the invocation fails. Elsewhere installing and
/// inspecting work, enabling and running are refused.
pub fn execution_supported() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    ))
}

/// `macos`, `linux` or `windows` (or the OS name elsewhere).
pub fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else {
        std::env::consts::OS
    }
}

/// Why plugins cannot run on this platform, if they cannot.
pub fn platform_problem() -> Option<String> {
    (!execution_supported()).then(|| {
        format!(
            "plugins cannot run on {}: the plugin host has no OS sandbox on this platform \
             (plugins run only on macOS, Linux and Windows, in a full sandbox); plugins can be \
             installed and inspected, but not enabled or run",
            platform()
        )
    })
}

/// The built-in modules with their stored states, for the agent's module
/// registry. With the `plugins` feature and `test-hooks`, an agent test
/// can add the migration test fixture (`migration/fixture.rs`); every
/// other build gets exactly `deckpilot_modules::configured`.
pub(crate) fn configured_modules(
    states: &deckpilot_core::ModuleStates,
) -> (deckpilot_core::ModuleRegistry, Vec<String>) {
    #[cfg(feature = "plugins")]
    {
        migration::configured(states)
    }
    #[cfg(not(feature = "plugins"))]
    {
        deckpilot_modules::configured(states)
    }
}

/// Requests of protocol 10's plugin API.
pub(crate) fn is_plugin_request(request: &Request) -> bool {
    matches!(
        request,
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
            | Request::ImportPluginConnection { .. }
    )
}

fn unavailable_reason(settings: &PluginSettings) -> String {
    if !BUILT {
        "plugins are not available: this agent was built without plugin support".into()
    } else if !settings.enabled {
        "plugins are turned off in this agent (it was started with --disable-plugins or \
         DECKPILOT_ENABLE_PLUGINS=0)"
            .into()
    } else {
        "plugins are not available right now".into()
    }
}

/// The error of every plugin request but `getPluginRuntime` while plugins
/// cannot be used.
pub(crate) fn unavailable(settings: &PluginSettings) -> IpcError {
    IpcError::new(ErrorCode::Unsupported, unavailable_reason(settings))
        .with_reason(reason::PLUGINS_UNAVAILABLE)
}

#[cfg(feature = "plugins")]
pub(crate) fn locked() -> IpcError {
    IpcError::new(
        ErrorCode::Locked,
        "the configuration is locked; plugins are available once it is unlocked",
    )
    .with_reason(reason::LOCKED)
}

/// The status when no plugin worker answers (not built, not enabled).
fn idle_status(settings: &PluginSettings) -> PluginRuntimeStatus {
    PluginRuntimeStatus {
        available: false,
        built: BUILT,
        enabled: settings.enabled && BUILT,
        execution_supported: execution_supported(),
        platform: platform().to_owned(),
        reason: Some(unavailable_reason(settings)),
        registry: None,
        // Nothing beyond the refusal: no plugin request is answered.
        features: Vec::new(),
    }
}

/// What the plugin worker can do beyond the original plugin requests
/// (`PluginRuntimeStatus::features`).
#[cfg(feature = "plugins")]
pub(crate) fn features() -> Vec<String> {
    vec![
        deckpilot_ipc::plugins::feature::PAGED_ANSWERS.to_owned(),
        deckpilot_ipc::plugins::feature::NAVIGATION.to_owned(),
        deckpilot_ipc::plugins::feature::DEPENDENCIES.to_owned(),
        deckpilot_ipc::plugins::feature::PLUGIN_DIALOGS.to_owned(),
        deckpilot_ipc::plugins::feature::LOCALE.to_owned(),
        deckpilot_ipc::plugins::feature::RESTORE_BUNDLED.to_owned(),
        deckpilot_ipc::plugins::feature::VISUAL_ASSETS.to_owned(),
        deckpilot_ipc::plugins::feature::STOREFRONT.to_owned(),
        deckpilot_ipc::plugins::feature::LEGACY_IMPORT.to_owned(),
        deckpilot_ipc::plugins::feature::REPOSITORY_REMOTES.to_owned(),
        deckpilot_ipc::plugins::feature::BUNDLED_CATALOG.to_owned(),
    ]
}

type Reply = oneshot::Sender<Result<Response, IpcError>>;

/// What answers `listRepositoryRemotes`, run off the agent's thread.
pub(crate) type RemotesJob = Box<dyn FnOnce() -> Result<Response, IpcError> + Send>;

/// The agent's plugin runtime: settings, and with the `plugins` feature
/// the worker that serves plugin requests.
#[derive(Debug, Default)]
pub(crate) struct PluginRuntime {
    settings: PluginSettings,
    #[cfg(feature = "plugins")]
    worker: Option<worker::PluginWorker>,
}

// Without the feature these only answer "not available".
#[cfg_attr(
    not(feature = "plugins"),
    allow(clippy::unused_self, clippy::needless_pass_by_value)
)]
impl PluginRuntime {
    /// Starts the worker when built with plugins and enabled. `changed` is
    /// called (on the worker's thread) whenever the installed plugins or
    /// their availability changed, so the agent registers
    /// [`PluginRuntime::modules`] again. Plugins' project operations
    /// (plugin API 1.9) reach the agent through `commands`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the agent's channels, handed over one by one"
    )]
    pub(crate) fn new(
        settings: PluginSettings,
        data_dir: &std::path::Path,
        events: &tokio::sync::broadcast::Sender<deckpilot_ipc::AgentEvent>,
        plugin_events: &tokio::sync::broadcast::Sender<deckpilot_ipc::plugins::PluginEvent>,
        dialogs: &std::sync::Arc<crate::plugin_dialogs::PluginDialogs>,
        notifier: std::sync::Arc<dyn deckpilot_core::notify::Notifier>,
        changed: std::sync::Arc<dyn Fn() + Send + Sync>,
        commands: tokio::sync::mpsc::UnboundedSender<crate::service::Command>,
        key_effects: Option<crate::effects::KeyEffectsHandle>,
    ) -> Self {
        #[cfg(feature = "plugins")]
        {
            let worker = settings.enabled.then(|| {
                worker::PluginWorker::start(
                    settings.clone(),
                    data_dir,
                    worker::Events {
                        agent: events.clone(),
                        plugins: plugin_events.clone(),
                        notifier,
                        dialogs: dialogs.clone(),
                        projects: Some(std::sync::Arc::new(
                            crate::service::plugin_projects::AgentProjects::new(commands.clone()),
                        )),
                        calls: Some(std::sync::Arc::new(
                            crate::service::plugin_calls::AgentCallsHost::new(commands.clone()),
                        )),
                        scripts: Some(std::sync::Arc::new(
                            crate::service::plugin_scripts::AgentScripts::new(commands),
                        )),
                        key_effects: key_effects.map(|handle| {
                            executor::key_effects::PluginKeyEffects::start(handle, events)
                        }),
                    },
                    changed,
                )
            });
            Self { settings, worker }
        }
        #[cfg(not(feature = "plugins"))]
        {
            let _ = (
                data_dir,
                events,
                plugin_events,
                dialogs,
                notifier,
                changed,
                commands,
                key_effects,
            );
            Self { settings }
        }
    }

    /// `listRepositoryRemotes` for the bound folder `folder`: what to run
    /// off the agent's thread (it runs `git`, up to its local read limit
    /// twice), or why it does not run: plugins are off or not built
    /// (Git Providers is a plugin).
    pub(crate) fn repository_remotes(&self, folder: PathBuf) -> Result<RemotesJob, IpcError> {
        #[cfg(feature = "plugins")]
        if self.settings.enabled {
            // One at a time: a client cannot pile up git processes.
            static RUNNING: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            struct Running;
            impl Drop for Running {
                fn drop(&mut self) {
                    RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
                }
            }
            if RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Err(IpcError::new(
                    ErrorCode::Failed,
                    "the remotes of another repository are being read; try again",
                )
                .with_reason("busy"));
            }
            let running = Running;
            return Ok(Box::new(move || {
                let _running = running;
                let host = tools::ToolHost::from_agent();
                let deadline = std::time::Instant::now() + 2 * tools::GIT_READ_TIMEOUT;
                tools::remotes::detect(&host, &folder, deadline)
                    .map(|remotes| Response::RepositoryRemotes { remotes })
                    .map_err(|denial| {
                        IpcError::new(ErrorCode::Failed, denial.message).with_reason(denial.code)
                    })
            }));
        }
        let _ = folder;
        Err(unavailable(&self.settings))
    }

    /// One feature module per installed plugin, for the agent's module
    /// registry: enabled when its actions can run, otherwise disabled with
    /// the reason. Empty without the `plugins` feature, with plugins off,
    /// and while locked.
    pub(crate) fn modules(&self) -> Vec<Box<dyn deckpilot_core::FeatureModule>> {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            let invoker = worker.invoker();
            return worker
                .catalog()
                .into_iter()
                .filter_map(|plugin| {
                    engine::PluginModule::new(plugin, invoker.clone(), worker.values())
                })
                .map(|module| Box::new(module) as Box<dyn deckpilot_core::FeatureModule>)
                .collect();
        }
        Vec::new()
    }

    /// Hands the module migration engine what `deckpilot.db` says about
    /// the modules with an alias block (`modules`: the built-in modules
    /// just loaded, before plugins are registered). Reads `deckpilot.db`
    /// and never changes it; nothing is read while no alias exists. The
    /// first snapshot after the plugin store opened runs the migration.
    ///
    /// When a module of the extraction set is in use here, the encrypted
    /// backup `pre-plugin-extraction` of `deckpilot.db` is written first,
    /// once (a copy next to the database; `module-migration.md` §7 X13):
    /// its first cut-over waits for it.
    pub(crate) fn migrate(
        &self,
        store: &deckpilot_storage::SqliteStore,
        modules: &deckpilot_core::ModuleRegistry,
    ) {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            match migration::LegacySnapshot::read(store, modules) {
                Ok(snapshot) if snapshot.modules.is_empty() => {}
                Ok(mut snapshot) => {
                    if snapshot.needs_backup() {
                        snapshot.backup = match store.named_backup(migration::BACKUP_LABEL) {
                            Ok(file) => file.map(Ok),
                            Err(error) => {
                                tracing::warn!(%error,
                                    "deckpilot.db cannot be backed up before the move to plugins");
                                Some(Err(error.to_string()))
                            }
                        };
                    }
                    worker.migrate(snapshot);
                }
                Err(error) => {
                    tracing::warn!(%error, "the modules that can migrate cannot be read");
                }
            }
        }
        #[cfg(not(feature = "plugins"))]
        let _ = (store, modules);
    }

    /// Hands the plugin worker the built-in modules just loaded
    /// (`modules`, before plugins are registered), for plugins that depend
    /// on one of them.
    pub(crate) fn builtins(&self, modules: &deckpilot_core::ModuleRegistry) {
        // The user's git and docker settings, which `tool.run` uses (the
        // host's, never a plugin's), as the built-in modules keep them.
        #[cfg(feature = "plugins")]
        {
            let infos = modules.modules();
            let config = |id: &str| {
                infos
                    .iter()
                    .find(|m| m.manifest.id.as_str() == id)
                    .map(|m| &m.config_values)
            };
            tool_settings::builtins(config("git"), config("docker"));
        }
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            let builtins = modules
                .modules()
                .into_iter()
                .filter(|m| !m.manifest.id.as_str().contains('.'))
                .filter_map(|m| {
                    Some(deckpilot_plugin_store::deps::BuiltinModule {
                        version: semver::Version::parse(&m.manifest.version).ok()?,
                        id: m.manifest.id.to_string(),
                        name: m.manifest.name.clone(),
                        enabled: m.enabled,
                        supported: m.supported,
                    })
                })
                .collect();
            worker.builtins(builtins);
        }
        #[cfg(not(feature = "plugins"))]
        let _ = modules;
    }

    /// Where the legacy action types of migrated modules go
    /// (`docs/marketplace/module-migration.md` §5.2): from the migration
    /// journal while the plugin store is open; every module to its
    /// built-in otherwise, and without the `plugins` feature.
    pub(crate) fn legacy_routing(&self) -> deckpilot_core::alias::LegacyRouting {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            return worker.legacy_routing();
        }
        deckpilot_core::alias::LegacyRouting::default()
    }

    /// The `wrapAround` setting of the project-context provider (the
    /// Projects plugin, `deckpilot.projects`), if one holds
    /// `projectContext`; `None` without one, without the `plugins` feature
    /// and while locked.
    pub(crate) fn project_wrap_around(&self, provider: &str) -> Option<bool> {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            return worker
                .catalog()
                .into_iter()
                .find(|plugin| plugin.id == provider)
                .and_then(|plugin| plugin.wrap_around);
        }
        #[cfg(not(feature = "plugins"))]
        let _ = provider;
        None
    }

    /// The visual assets of the enabled plugins keys may draw now
    /// (`contributes.visualAssets`, checked and decoded by the worker).
    /// Empty without the `plugins` feature, with plugins off and while
    /// locked: keys referring to them draw their fallback.
    pub(crate) fn visual_assets(
        &self,
    ) -> Vec<(deckpilot_core::AssetId, deckpilot_render::LibraryAsset)> {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            return worker
                .catalog()
                .into_iter()
                .flat_map(|plugin| plugin.visual_assets)
                .collect();
        }
        Vec::new()
    }

    /// The app's language changed (protocol 13): plugin texts follow it.
    pub(crate) fn set_locale(&self, locale: &str) {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            worker.locale(locale);
        }
        #[cfg(not(feature = "plugins"))]
        let _ = locale;
    }

    /// The name in the app's language of the plugin action of type
    /// `action_type` when a key's `title` is one of its default names
    /// (plugin API 1.6); `None` for a title the user wrote, a plain name,
    /// and without plugins.
    pub(crate) fn default_action_name(&self, action_type: &str, title: &str) -> Option<String> {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            return worker.default_action_name(action_type, title);
        }
        let _ = (action_type, title);
        None
    }

    /// Answers a plugin request (here or on the worker).
    pub(crate) fn handle(&self, request: Request, reply: Reply, unlocked: bool) {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            if !unlocked && !matches!(request, Request::GetPluginRuntime) {
                let _ = reply.send(Err(locked()));
                return;
            }
            worker.request(request, reply);
            return;
        }
        let _ = unlocked;
        let answer = match request {
            Request::GetPluginRuntime => Ok(Response::PluginRuntime {
                status: Box::new(idle_status(&self.settings)),
            }),
            _ => Err(unavailable(&self.settings)),
        };
        let _ = reply.send(answer);
    }

    /// The configuration was unlocked with `key`: open the plugin store
    /// with the key derived from it.
    pub(crate) fn opened(&self, key: &deckpilot_storage::DatabaseKey) {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            worker.open(key::plugin_store_key(key));
        }
        #[cfg(not(feature = "plugins"))]
        let _ = key;
    }

    /// The configuration was locked: stop every host and close the store.
    pub(crate) fn closed(&self) {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            worker.close();
        }
    }

    /// The configuration key changes from `old` to `new` (the agent
    /// switches it to a system-managed key): re-encrypt the plugin store
    /// with the key derived from `new`. Called while locked.
    pub(crate) fn rekey(
        &self,
        old: &deckpilot_storage::DatabaseKey,
        new: &deckpilot_storage::DatabaseKey,
    ) {
        #[cfg(feature = "plugins")]
        if let Some(worker) = &self.worker {
            worker.rekey(key::plugin_store_key(old), key::plugin_store_key(new));
        }
        #[cfg(not(feature = "plugins"))]
        let _ = (old, new);
    }

    /// Stops every host and the worker.
    pub(crate) fn stop(&mut self) {
        #[cfg(feature = "plugins")]
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_are_on_by_default_exactly_in_builds_with_the_feature() {
        assert_eq!(ENABLED_BY_DEFAULT, cfg!(feature = "plugins"));
        assert_eq!(enabled_from(None), ENABLED_BY_DEFAULT);
        // Empty or anything but 0 and 1 leaves the default.
        for value in ["", "yes", "true", "off", " 1"] {
            assert_eq!(enabled_from(Some(value)), ENABLED_BY_DEFAULT, "{value:?}");
        }
        assert!(enabled_from(Some("1")));
        assert!(!enabled_from(Some("0")));
        // The library's own default stays off: embedders opt in.
        assert!(!PluginSettings::default().enabled);
    }

    #[test]
    fn the_last_switch_wins_and_other_arguments_are_left_alone() {
        let mut settings = PluginSettings {
            enabled: enabled_from(Some("0")),
            ..PluginSettings::default()
        };
        assert!(settings.apply_switch("--enable-plugins"));
        assert!(settings.enabled, "the command line wins over the variable");
        assert!(settings.apply_switch("--disable-plugins"));
        assert!(!settings.enabled);
        assert!(settings.apply_switch("--enable-plugins"));
        assert!(settings.enabled);
        for other in ["--headless", "--plugins", "--no-plugins", "enable-plugins"] {
            assert!(!settings.apply_switch(other), "{other}");
        }
        assert!(settings.enabled);
    }

    #[test]
    fn a_disabled_agent_says_how_it_was_turned_off() {
        let off = PluginSettings::default();
        let reason = unavailable_reason(&off);
        if BUILT {
            assert!(reason.contains("--disable-plugins"), "{reason}");
            assert!(reason.contains("DECKPILOT_ENABLE_PLUGINS=0"), "{reason}");
        } else {
            assert!(reason.contains("built without plugin support"), "{reason}");
        }
        let status = idle_status(&off);
        assert!(!status.enabled && !status.available);
        assert_eq!(status.built, BUILT);
    }
}
