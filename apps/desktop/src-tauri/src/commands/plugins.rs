//! Plugin marketplace commands (experimental; IPC protocol 10, capability
//! `plugins`, `docs/marketplace/agent-integration.md`).
//!
//! Every command goes to the agent, which owns the plugin store, the
//! registry and the sandboxed hosts; nothing about plugins is decided or
//! stored here. Each command opens one connection and, unless it only asks
//! for the runtime status, first checks with `getPluginRuntime` that the
//! agent answers plugin requests at all: an agent without the `plugins`
//! feature, with `--disable-plugins`, or older than protocol 10 is
//! refused here with a typed error and never receives the request.
//!
//! Errors reach the frontend as `{ reason, message }` ([`PluginError`]):
//! the agent's `IpcError.reason` (`deckpilot_ipc::plugins::reason`) as it
//! is, or one of this app's own [`reason`]s.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use deckpilot_ipc::plugins::{
    self, AvailablePlugin, BundledPlugin, KnownPlugin, ModuleMigrationInfo, NavigationIconTheme,
    PluginActionOutcome, PluginCredentialSlot, PluginDetails, PluginInstallPlan,
    PluginInstallSource, PluginNavigationEntry, PluginRemovalPlan, PluginRetention,
    PluginRuntimeStatus, PluginSettings, PluginState, PluginSummary, PluginUpdateOutcome,
    RegistryStatus,
};
use deckpilot_ipc::{
    AgentClient, Capability, ClientError, ClientKind, ErrorCode, Request, Response, plugin_answers,
};
use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime, State, WebviewWindow};

use crate::state::AppState;

/// Reasons this app adds to the agent's (`deckpilot_ipc::plugins::reason`).
pub mod reason {
    pub use deckpilot_ipc::plugins::reason::{LOCKED, PLUGINS_UNAVAILABLE};
    /// No agent is running.
    pub const AGENT_NOT_RUNNING: &str = "agentNotRunning";
    /// The agent speaks a protocol before 10: it has no plugin requests.
    pub const AGENT_TOO_OLD: &str = "agentTooOld";
    /// The connection to the agent failed or the agent answered nonsense.
    pub const COMMUNICATION: &str = "communication";
    /// The agent refused the request without a reason (older agent or
    /// an error outside the plugin backend).
    pub const FAILED: &str = "failed";
    /// No file dialog is available in this window.
    pub const NO_DIALOG: &str = "noDialog";
    /// The plugin dialog is no longer open (answered, timed out, or its
    /// plugin stopped): the app takes it down.
    pub const DIALOG_CLOSED: &str = "dialogClosed";
    /// The agent refused a plugin dialog's answer: the values do not fit
    /// the dialog. It stays open with the agent's message.
    pub const INVALID_ANSWER: &str = "invalidAnswer";
}

/// A refused plugin command, as the frontend receives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[error("{message}")]
pub struct PluginError {
    /// Stable and machine-readable (see [`reason`]).
    pub reason: String,
    pub message: String,
}

impl PluginError {
    fn new(reason: &str, message: impl Into<String>) -> Self {
        Self {
            reason: reason.to_owned(),
            message: message.into(),
        }
    }

    fn too_old(protocol: u32) -> Self {
        Self::new(
            reason::AGENT_TOO_OLD,
            format!(
                "the running agent speaks protocol {protocol} and has no plugin support \
                 (it needs protocol 10); restart the agent with the one of this release"
            ),
        )
    }

    pub(crate) fn unexpected(response: &Response) -> Self {
        Self::new(
            reason::COMMUNICATION,
            format!("unexpected agent response: {response:?}"),
        )
    }

    /// Plugins are off in the agent: not built, not enabled, or locked.
    fn unavailable(status: &PluginRuntimeStatus) -> Self {
        Self::new(
            reason::PLUGINS_UNAVAILABLE,
            status
                .reason
                .clone()
                .unwrap_or_else(|| "plugins are not available in the running agent".into()),
        )
    }
}

impl From<ClientError> for PluginError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::NotRunning | ClientError::Closed => Self::new(
                reason::AGENT_NOT_RUNNING,
                "the DeckPilot agent is not running; start it in Settings › Background Agent",
            ),
            ClientError::Unsupported { protocol, .. } => Self::too_old(protocol),
            ClientError::Agent(error) => {
                let reason = error.reason.unwrap_or_else(|| {
                    match error.code {
                        ErrorCode::UnsupportedProtocol => reason::AGENT_TOO_OLD,
                        ErrorCode::Locked => reason::LOCKED,
                        _ => reason::FAILED,
                    }
                    .to_owned()
                });
                Self {
                    reason,
                    message: error.message,
                }
            }
            error @ (ClientError::Io(_) | ClientError::Protocol(_)) => {
                Self::new(reason::COMMUNICATION, error.to_string())
            }
        }
    }
}

pub type PluginResult<T> = Result<T, PluginError>;

/// A connection to an agent that answers plugin requests.
struct Connection {
    client: AgentClient,
    /// The agent pages plugin answers ([`plugins::feature::PAGED_ANSWERS`]):
    /// a plugin's actions and icon are read with requests of their own, so
    /// any number of them fits ([`deckpilot_ipc::plugin_answers`]). An
    /// agent without it answers in one message, which it shortens or
    /// refuses when the answer does not fit.
    paged: bool,
    /// The agent lists plugin navigation entries and serves their icons
    /// ([`plugins::feature::NAVIGATION`], plugin API 1.3).
    navigation: bool,
}

/// Opens a connection for plugin requests. Unless `gated` is false (only
/// `getPluginRuntime` itself), it first asks `getPluginRuntime` and refuses
/// unless the agent reports plugins as available.
async fn connect(state: &AppState, gated: bool) -> PluginResult<Connection> {
    if gated && !state.is_unlocked() {
        return Err(PluginError::new(
            reason::LOCKED,
            "the configuration is locked",
        ));
    }
    let mut client = AgentClient::connect(&state.paths, ClientKind::Desktop).await?;
    if !client.supports(Capability::Plugins) {
        return Err(PluginError::too_old(client.protocol()));
    }
    let mut paged = false;
    let mut navigation = false;
    if gated {
        match client.request(Request::GetPluginRuntime).await? {
            Response::PluginRuntime { status } if status.available => {
                paged = status.has_feature(plugins::feature::PAGED_ANSWERS);
                navigation = status.has_feature(plugins::feature::NAVIGATION);
            }
            Response::PluginRuntime { status } => return Err(PluginError::unavailable(&status)),
            other => return Err(PluginError::unexpected(&other)),
        }
    }
    Ok(Connection {
        client,
        paged,
        navigation,
    })
}

/// The installed plugins with visual assets (plugin API 1.8), and a way to
/// read their files, for the Icon and Background Libraries
/// (`commands::assets`). `None` when the agent does not list visual assets
/// ([`plugins::feature::VISUAL_ASSETS`]); an error when it answers no
/// plugin request (locked, plugins off or unavailable, no agent).
pub(crate) async fn visual_asset_plugins(
    state: &AppState,
) -> PluginResult<Option<(Vec<PluginSummary>, AssetReader)>> {
    let mut connection = connect(state, true).await?;
    match connection.client.request(Request::GetPluginRuntime).await? {
        Response::PluginRuntime { status }
            if status.has_feature(plugins::feature::VISUAL_ASSETS) => {}
        Response::PluginRuntime { .. } => return Ok(None),
        other => return Err(PluginError::unexpected(&other)),
    }
    // Paged: the summaries without their actions fit one message.
    let request = if connection.paged {
        Request::ListPluginsPaged
    } else {
        Request::ListPlugins
    };
    match connection.client.request(request).await? {
        Response::Plugins { plugins } => Ok(Some((
            plugins
                .into_iter()
                .filter(|plugin| !plugin.visual_assets.is_empty())
                .collect(),
            AssetReader(connection.client),
        ))),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Reads visual asset files over the connection that listed them.
pub(crate) struct AssetReader(AgentClient);

impl AssetReader {
    /// The file of `plugin`'s asset `asset` as a `data:` URL, as the agent
    /// checked it against the package's integrity record; `None` when it
    /// has none to show.
    pub async fn file(&mut self, plugin: &str, asset: &str) -> PluginResult<Option<String>> {
        Ok(plugin_answers::visual_asset_file(&mut self.0, plugin, asset).await?)
    }
}

/// A connection to an agent that answers plugin requests and lists
/// `feature`; `None` when it does not list it (an older agent). Errors as
/// every plugin command (no agent, locked, plugins unavailable).
pub(crate) async fn feature_connection(
    state: &AppState,
    feature: &str,
) -> PluginResult<Option<AgentClient>> {
    let mut connection = connect(state, true).await?;
    match connection.client.request(Request::GetPluginRuntime).await? {
        Response::PluginRuntime { status } if status.has_feature(feature) => {
            Ok(Some(connection.client))
        }
        Response::PluginRuntime { .. } => Ok(None),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Sends one plugin request over a connection of its own. Every request
/// but `getPluginRuntime` is preceded by `getPluginRuntime` on the same
/// connection and refused unless the agent reports plugins as available.
pub(crate) async fn plugin_request(state: &AppState, request: Request) -> PluginResult<Response> {
    let gated = !matches!(request, Request::GetPluginRuntime);
    let mut connection = connect(state, gated).await?;
    Ok(connection.client.request(request).await?)
}

/// Every answer with one plugin's details also updates the action types
/// the editors validate against ([`crate::plugin_actions`]). With an agent
/// that pages, the details are read in full after the request (a change
/// answers with them too, possibly shortened to fit).
async fn plugin_details(state: &AppState, request: Request) -> PluginResult<PluginDetails> {
    let mut connection = connect(state, true).await?;
    let details = if connection.paged {
        let id = match request {
            Request::GetPlugin { plugin } => plugin,
            request => match connection.client.request(request).await? {
                Response::Plugin { plugin } => plugin.summary.id,
                other => return Err(PluginError::unexpected(&other)),
            },
        };
        plugin_answers::plugin_details(&mut connection.client, &id).await?
    } else {
        match connection.client.request(request).await? {
            Response::Plugin { plugin } => *plugin,
            other => return Err(PluginError::unexpected(&other)),
        }
    };
    state.plugin_actions().upsert(&details.summary);
    Ok(details)
}

/// The installed plugins, every action with its definition (paged when
/// the agent pages).
async fn installed_plugins(state: &AppState) -> PluginResult<Vec<PluginSummary>> {
    let mut connection = connect(state, true).await?;
    if connection.paged {
        return Ok(plugin_answers::list_plugins(&mut connection.client).await?);
    }
    match connection.client.request(Request::ListPlugins).await? {
        Response::Plugins { plugins } => Ok(plugins),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// `listAvailablePlugins`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailablePlugins {
    pub registry: RegistryStatus,
    pub plugins: Vec<AvailablePlugin>,
}

/// `updatePlugin` and `approvePluginUpdate`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdate {
    pub plugin: String,
    pub outcome: PluginUpdateOutcome,
}

async fn plugin_update(state: &AppState, request: Request) -> PluginResult<PluginUpdate> {
    match plugin_request(state, request).await? {
        Response::PluginUpdate { plugin, outcome } => Ok(PluginUpdate { plugin, outcome }),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Whether plugins can be used, and why not. Answered by every agent of
/// protocol 10, whatever its plugin state.
#[tauri::command]
pub async fn get_plugin_runtime(state: State<'_, AppState>) -> PluginResult<PluginRuntimeStatus> {
    match plugin_request(&state, Request::GetPluginRuntime).await? {
        Response::PluginRuntime { status } => Ok(*status),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// The installed plugins. The answer is also what the editors validate
/// plugin actions against ([`crate::plugin_actions`]); when the agent
/// cannot answer, no plugin action type is known until it can.
#[tauri::command]
pub async fn list_plugins(state: State<'_, AppState>) -> PluginResult<Vec<PluginSummary>> {
    let answer = installed_plugins(&state).await;
    match &answer {
        Ok(plugins) => state.plugin_actions().replace(plugins),
        Err(_) => state.plugin_actions().clear(),
    }
    answer
}

/// One toolbar entry of an enabled plugin (`contributes.navigation`,
/// plugin API 1.3), as `list_plugin_navigation` returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginNavigationItem {
    /// The plugin's id (`<publisher>.<name>`).
    pub plugin: String,
    pub plugin_name: String,
    #[serde(flatten)]
    pub entry: PluginNavigationEntry,
}

/// The navigation entries of `plugins` the app shows: those of enabled
/// plugins, in the agent's order of plugins and the manifest's order of
/// entries. A disabled, broken, quarantined or changing plugin shows none;
/// an uninstalled one is no longer listed.
pub fn navigation_items(plugins: &[PluginSummary]) -> Vec<PluginNavigationItem> {
    plugins
        .iter()
        .filter(|plugin| plugin.state == PluginState::Enabled)
        .flat_map(|plugin| {
            plugin.navigation.iter().map(|entry| PluginNavigationItem {
                plugin: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                entry: entry.clone(),
            })
        })
        .collect()
}

/// The toolbar entries of the installed and enabled plugins. Empty with
/// an agent that does not list them ([`plugins::feature::NAVIGATION`]);
/// refused like `list_plugins` when the agent answers no plugin request.
#[tauri::command]
pub async fn list_plugin_navigation(
    state: State<'_, AppState>,
) -> PluginResult<Vec<PluginNavigationItem>> {
    let mut connection = connect(&state, true).await?;
    if !connection.navigation {
        return Ok(Vec::new());
    }
    // The paged listing: summaries without their actions, which the
    // entries do not need, so it fits one message whatever the plugins.
    match connection.client.request(Request::ListPluginsPaged).await? {
        Response::Plugins { plugins } => Ok(navigation_items(&plugins)),
        other => Err(PluginError::unexpected(&other)),
    }
}

async fn navigation_icon(
    state: &AppState,
    plugin: &str,
    entry: &str,
    theme: NavigationIconTheme,
) -> PluginResult<Option<String>> {
    let mut connection = connect(state, true).await?;
    if !connection.navigation {
        return Ok(None);
    }
    Ok(plugin_answers::navigation_icon(&mut connection.client, plugin, entry, theme).await?)
}

/// A navigation entry's icon for `theme` as a `data:` URL (`image/png`,
/// `image/webp` or `image/svg+xml`, an SVG sanitized by the agent) for an
/// `<img>`. `null` on any failure (no agent, plugins unavailable, an
/// older agent, no such entry, a missing, unsafe or modified file): the
/// app then shows its fallback icon. Never an error.
#[tauri::command]
pub async fn get_plugin_navigation_icon(
    state: State<'_, AppState>,
    plugin: String,
    entry: String,
    theme: NavigationIconTheme,
) -> PluginResult<Option<String>> {
    Ok(navigation_icon(&state, &plugin, &entry, theme)
        .await
        .ok()
        .flatten()
        .filter(|url| is_icon_data_url(url)))
}

/// Whether `url` is a `data:` URL of a navigation icon's media type.
fn is_icon_data_url(url: &str) -> bool {
    plugins::NAVIGATION_ICON_MEDIA_TYPES
        .iter()
        .any(|media| url.starts_with(&format!("data:{media};base64,")))
}

#[tauri::command]
pub async fn get_plugin(state: State<'_, AppState>, plugin: String) -> PluginResult<PluginDetails> {
    plugin_details(&state, Request::GetPlugin { plugin }).await
}

#[tauri::command]
pub async fn list_available_plugins(
    state: State<'_, AppState>,
    refresh: Option<bool>,
) -> PluginResult<AvailablePlugins> {
    match plugin_request(
        &state,
        Request::ListAvailablePlugins {
            refresh: refresh.unwrap_or(false),
        },
    )
    .await?
    {
        Response::AvailablePlugins { registry, plugins } => {
            Ok(AvailablePlugins { registry, plugins })
        }
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Installs from the registry or from a package file; `consent` lists the
/// grant keys the user checked.
#[tauri::command]
pub async fn install_plugin(
    state: State<'_, AppState>,
    source: PluginInstallSource,
    consent: Vec<String>,
) -> PluginResult<PluginDetails> {
    plugin_details(&state, Request::InstallPlugin { source, consent }).await
}

#[tauri::command]
pub async fn enable_plugin(
    state: State<'_, AppState>,
    plugin: String,
    consent: Vec<String>,
) -> PluginResult<PluginDetails> {
    plugin_details(&state, Request::EnablePlugin { plugin, consent }).await
}

#[tauri::command]
pub async fn disable_plugin(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<PluginDetails> {
    plugin_details(&state, Request::DisablePlugin { plugin }).await
}

#[tauri::command]
pub async fn grant_plugin_permissions(
    state: State<'_, AppState>,
    plugin: String,
    permissions: Vec<String>,
) -> PluginResult<PluginDetails> {
    plugin_details(
        &state,
        Request::GrantPluginPermissions {
            plugin,
            permissions,
        },
    )
    .await
}

#[tauri::command]
pub async fn revoke_plugin_permission(
    state: State<'_, AppState>,
    plugin: String,
    permission: String,
) -> PluginResult<PluginDetails> {
    plugin_details(
        &state,
        Request::RevokePluginPermission { plugin, permission },
    )
    .await
}

#[tauri::command]
pub async fn update_plugin(
    state: State<'_, AppState>,
    plugin: String,
    version: Option<String>,
    consent: Vec<String>,
) -> PluginResult<PluginUpdate> {
    plugin_update(
        &state,
        Request::UpdatePlugin {
            plugin,
            version,
            consent,
        },
    )
    .await
}

#[tauri::command]
pub async fn approve_plugin_update(
    state: State<'_, AppState>,
    plugin: String,
    consent: Vec<String>,
) -> PluginResult<PluginUpdate> {
    plugin_update(&state, Request::ApprovePluginUpdate { plugin, consent }).await
}

#[tauri::command]
pub async fn decline_plugin_update(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<PluginDetails> {
    plugin_details(&state, Request::DeclinePluginUpdate { plugin }).await
}

#[tauri::command]
pub async fn rollback_plugin(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<PluginDetails> {
    plugin_details(&state, Request::RollbackPlugin { plugin }).await
}

/// Uninstalls; by default its storage, settings and credentials go too,
/// `keep` keeps settings and/or credentials for a later install.
#[tauri::command]
pub async fn uninstall_plugin(
    state: State<'_, AppState>,
    plugin: String,
    keep: Option<PluginRetention>,
) -> PluginResult<()> {
    match plugin_request(
        &state,
        Request::UninstallPlugin {
            plugin: plugin.clone(),
            keep: keep.unwrap_or_default(),
        },
    )
    .await?
    {
        Response::Ok => {
            state.plugin_actions().remove(&plugin);
            Ok(())
        }
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Installs again, from the application bundle, a bundled first-party
/// plugin the user uninstalled, or reinstalls one whose installed copy is
/// broken (`restoreBundledPlugin`, protocol 15); the agent verifies it
/// against the pins compiled into it first. An agent before protocol 15 is
/// refused here and never receives the request.
#[tauri::command]
pub async fn restore_bundled_plugin(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<PluginDetails> {
    let connection = connect(&state, true).await?;
    if !connection.client.supports(Capability::RestoreBundled) {
        return Err(PluginError::new(
            reason::AGENT_TOO_OLD,
            format!(
                "the running agent speaks protocol {} and cannot restore DeckPilot's own \
                 plugins (it needs protocol {}); restart the agent with the one of this release",
                connection.client.protocol(),
                Capability::RestoreBundled.since_protocol()
            ),
        ));
    }
    drop(connection);
    plugin_details(&state, Request::RestoreBundledPlugin { plugin }).await
}

/// Refreshes the action types of every installed plugin after a change
/// that touched several (a plan, a removal with its dependents).
async fn resync_plugin_actions(state: &AppState) {
    match installed_plugins(state).await {
        Ok(plugins) => state.plugin_actions().replace(&plugins),
        Err(_) => state.plugin_actions().clear(),
    }
}

/// What installing `plugin` takes (its dependencies, each plugin's
/// permissions), resolved and verified by the agent; installs nothing.
#[tauri::command]
pub async fn plan_plugin_install(
    state: State<'_, AppState>,
    plugin: String,
    version: Option<String>,
    optional: Option<Vec<String>>,
) -> PluginResult<PluginInstallPlan> {
    match plugin_request(
        &state,
        Request::PlanPluginInstall {
            plugin,
            version,
            optional: optional.unwrap_or_default(),
        },
    )
    .await?
    {
        Response::PluginInstallPlan { plan } => Ok(*plan),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Carries out the plan the user confirmed (`fingerprint`), with the
/// permissions the user granted to each plugin of it (`consent`, by
/// plugin id); `activate` enables everything once installed.
#[tauri::command]
pub async fn install_plugin_plan(
    state: State<'_, AppState>,
    plugin: String,
    version: Option<String>,
    optional: Option<Vec<String>>,
    fingerprint: String,
    consent: BTreeMap<String, Vec<String>>,
    activate: bool,
) -> PluginResult<PluginDetails> {
    let details = plugin_details(
        &state,
        Request::InstallPluginPlan {
            plugin,
            version,
            optional: optional.unwrap_or_default(),
            fingerprint,
            consent,
            activate,
        },
    )
    .await?;
    resync_plugin_actions(&state).await;
    Ok(details)
}

/// What disabling (`uninstall`: uninstalling) `plugin` affects.
#[tauri::command]
pub async fn plan_plugin_removal(
    state: State<'_, AppState>,
    plugin: String,
    uninstall: bool,
) -> PluginResult<PluginRemovalPlan> {
    match plugin_request(&state, Request::PlanPluginRemoval { plugin, uninstall }).await? {
        Response::PluginRemovalPlan { plan } => Ok(*plan),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Disables or uninstalls `plugin` as its removal plan described:
/// `with_dependents` disables the enabled plugins that require it first;
/// `orphans` are dependencies nothing needs any more that the user chose
/// to uninstall too.
#[tauri::command]
pub async fn remove_plugin(
    state: State<'_, AppState>,
    plugin: String,
    uninstall: bool,
    keep: Option<PluginRetention>,
    with_dependents: bool,
    orphans: Option<Vec<String>>,
) -> PluginResult<()> {
    match plugin_request(
        &state,
        Request::RemovePlugin {
            plugin,
            uninstall,
            keep: keep.unwrap_or_default(),
            with_dependents,
            orphans: orphans.unwrap_or_default(),
        },
    )
    .await?
    {
        Response::Ok => {
            resync_plugin_actions(&state).await;
            Ok(())
        }
        other => Err(PluginError::unexpected(&other)),
    }
}

#[tauri::command]
pub async fn invoke_plugin_action(
    state: State<'_, AppState>,
    plugin: String,
    action: String,
    params: Option<BTreeMap<String, serde_json::Value>>,
) -> PluginResult<PluginActionOutcome> {
    match plugin_request(
        &state,
        Request::InvokePluginAction {
            plugin,
            action,
            params: params.unwrap_or_default(),
        },
    )
    .await?
    {
        Response::PluginActionResult { outcome } => Ok(outcome),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Every plugin DeckPilot bundles, installed or not, with its lifecycle
/// state (`listBundledPlugins`, agent feature `bundledCatalog`). The app
/// asks only an agent that lists the feature.
#[tauri::command]
pub async fn list_bundled_plugins(state: State<'_, AppState>) -> PluginResult<Vec<BundledPlugin>> {
    match plugin_request(&state, Request::ListBundledPlugins).await? {
        Response::BundledPlugins { plugins } => Ok(plugins),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Installs DeckPilot's own verified copy of a bundled plugin that is not
/// installed (`installBundledPlugin`, agent feature `bundledCatalog`); the
/// agent grants the low-tier permissions only.
#[tauri::command]
pub async fn install_bundled_plugin(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<PluginDetails> {
    plugin_details(&state, Request::InstallBundledPlugin { plugin }).await
}

/// Every plugin installed here at some point (`plugin_known`).
#[tauri::command]
pub async fn list_known_plugins(state: State<'_, AppState>) -> PluginResult<Vec<KnownPlugin>> {
    match plugin_request(&state, Request::ListKnownPlugins).await? {
        Response::KnownPlugins { plugins } => Ok(plugins),
        other => Err(PluginError::unexpected(&other)),
    }
}

async fn plugin_settings(state: &AppState, request: Request) -> PluginResult<PluginSettings> {
    match plugin_request(state, request).await? {
        Response::PluginSettings { settings } => Ok(*settings),
        other => Err(PluginError::unexpected(&other)),
    }
}

#[tauri::command]
pub async fn get_plugin_settings(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<PluginSettings> {
    plugin_settings(&state, Request::GetPluginSettings { plugin }).await
}

/// Merges `values` into the saved settings (`null` resets one); the agent
/// validates them against the manifest.
#[tauri::command]
pub async fn set_plugin_settings(
    state: State<'_, AppState>,
    plugin: String,
    values: BTreeMap<String, serde_json::Value>,
) -> PluginResult<PluginSettings> {
    plugin_settings(&state, Request::SetPluginSettings { plugin, values }).await
}

/// Consents to the server an origin setting holds (`grantPluginUserOrigin`);
/// `private_network` only when the user ticked it.
#[tauri::command]
pub async fn grant_plugin_user_origin(
    state: State<'_, AppState>,
    plugin: String,
    setting: String,
    origin: String,
    private_network: Option<bool>,
) -> PluginResult<PluginSettings> {
    plugin_settings(
        &state,
        Request::GrantPluginUserOrigin {
            plugin,
            setting,
            origin,
            private_network: private_network.unwrap_or(false),
        },
    )
    .await
}

/// Revokes the consent to an origin setting's server (`revokePluginUserOrigin`).
#[tauri::command]
pub async fn revoke_plugin_user_origin(
    state: State<'_, AppState>,
    plugin: String,
    setting: String,
) -> PluginResult<PluginSettings> {
    plugin_settings(&state, Request::RevokePluginUserOrigin { plugin, setting }).await
}

async fn plugin_credentials(
    state: &AppState,
    request: Request,
) -> PluginResult<Vec<PluginCredentialSlot>> {
    match plugin_request(state, request).await? {
        Response::PluginCredentials { credentials, .. } => Ok(credentials),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// The plugin's credential slots and whether each has a secret.
#[tauri::command]
pub async fn list_plugin_credentials(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<Vec<PluginCredentialSlot>> {
    plugin_credentials(&state, Request::ListPluginCredentials { plugin }).await
}

/// Stores a secret the user typed. It goes to the agent only; nothing
/// here keeps, logs or returns it.
#[tauri::command]
pub async fn set_plugin_credential(
    state: State<'_, AppState>,
    plugin: String,
    key: String,
    secret: String,
) -> PluginResult<Vec<PluginCredentialSlot>> {
    plugin_credentials(
        &state,
        Request::SetPluginCredential {
            plugin,
            key,
            secret: plugins::PluginSecret::new(secret),
        },
    )
    .await
}

#[tauri::command]
pub async fn delete_plugin_credential(
    state: State<'_, AppState>,
    plugin: String,
    key: String,
) -> PluginResult<Vec<PluginCredentialSlot>> {
    plugin_credentials(&state, Request::DeletePluginCredential { plugin, key }).await
}

// ------------------------------------------------------------ connections

async fn plugin_connections(
    state: &AppState,
    request: Request,
) -> PluginResult<deckpilot_ipc::connections::PluginConnections> {
    match plugin_request(state, request).await? {
        Response::PluginConnections { connections } => Ok(*connections),
        other => Err(PluginError::unexpected(&other)),
    }
}

async fn plugin_connection(
    state: &AppState,
    request: Request,
) -> PluginResult<deckpilot_ipc::connections::PluginConnection> {
    match plugin_request(state, request).await? {
        Response::PluginConnection { connection, .. } => Ok(*connection),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// A plugin's connections and connection types (plugin API 1.14); never a
/// token.
#[tauri::command]
pub async fn list_plugin_connections(
    state: State<'_, AppState>,
    plugin: String,
) -> PluginResult<deckpilot_ipc::connections::PluginConnections> {
    plugin_connections(&state, Request::ListPluginConnections { plugin }).await
}

/// Creates a connection with the token the user typed. The token goes to
/// the agent only; nothing here keeps, logs or returns it.
#[tauri::command]
#[expect(
    clippy::too_many_arguments,
    reason = "one Tauri command, its arguments named as the app sends them"
)]
pub async fn create_plugin_connection(
    state: State<'_, AppState>,
    plugin: String,
    connection_type: String,
    deployment: deckpilot_ipc::connections::ConnectionDeployment,
    url: Option<String>,
    display_name: String,
    allow_changes: bool,
    private_network: bool,
    secret: Option<String>,
) -> PluginResult<deckpilot_ipc::connections::PluginConnection> {
    plugin_connection(
        &state,
        Request::CreatePluginConnection {
            plugin,
            connection_type,
            deployment,
            url,
            display_name,
            allow_changes,
            private_network,
            secret: secret.map(plugins::PluginSecret::new),
        },
    )
    .await
}

/// Replaces a connection's token (reconnect). The token goes to the agent
/// only.
#[tauri::command]
pub async fn set_plugin_connection_secret(
    state: State<'_, AppState>,
    plugin: String,
    connection: String,
    secret: String,
) -> PluginResult<deckpilot_ipc::connections::PluginConnection> {
    plugin_connection(
        &state,
        Request::SetPluginConnectionSecret {
            plugin,
            connection,
            secret: plugins::PluginSecret::new(secret),
        },
    )
    .await
}

/// Renames a connection, turns it off or on, allows changes or makes it the
/// default.
#[tauri::command]
pub async fn update_plugin_connection(
    state: State<'_, AppState>,
    plugin: String,
    connection: String,
    display_name: Option<String>,
    enabled: Option<bool>,
    allow_changes: Option<bool>,
    make_default: Option<bool>,
) -> PluginResult<deckpilot_ipc::connections::PluginConnection> {
    plugin_connection(
        &state,
        Request::UpdatePluginConnection {
            plugin,
            connection,
            display_name,
            enabled,
            allow_changes,
            make_default: make_default.unwrap_or(false),
        },
    )
    .await
}

/// What a connection's test found, and the connection after it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTested {
    pub connection: deckpilot_ipc::connections::PluginConnection,
    pub outcome: deckpilot_ipc::connections::ConnectionTestOutcome,
}

/// Tests a connection through its plugin.
#[tauri::command]
pub async fn test_plugin_connection(
    state: State<'_, AppState>,
    plugin: String,
    connection: String,
) -> PluginResult<ConnectionTested> {
    match plugin_request(&state, Request::TestPluginConnection { plugin, connection }).await? {
        Response::PluginConnectionTested {
            connection,
            outcome,
            ..
        } => Ok(ConnectionTested {
            connection: *connection,
            outcome,
        }),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// Makes the server of the old plugin `from` (`deckpilot.github`,
/// `deckpilot.gitlab`) a Git Providers connection (`importPluginConnection`,
/// Git Providers design §11.2), and with `token` also copies its saved
/// token, inside the agent: no token passes through the app. The old
/// plugin is never changed. Answers the connection, new or the one made
/// before.
#[tauri::command]
pub async fn import_plugin_connection(
    state: State<'_, AppState>,
    from: String,
    token: bool,
) -> PluginResult<deckpilot_ipc::connections::PluginConnection> {
    plugin_connection(&state, Request::ImportPluginConnection { from, token }).await
}

/// Removes a connection and its token.
#[tauri::command]
pub async fn remove_plugin_connection(
    state: State<'_, AppState>,
    plugin: String,
    connection: String,
) -> PluginResult<deckpilot_ipc::connections::PluginConnections> {
    plugin_connections(
        &state,
        Request::RemovePluginConnection { plugin, connection },
    )
    .await
}

/// The built-in modules moving to their first-party plugins
/// (`listModuleMigrations`): phase, reason, attempts, route, aliases and
/// what waits for consent. Names only; no answer carries a secret.
#[tauri::command]
pub async fn list_module_migrations(
    state: State<'_, AppState>,
) -> PluginResult<Vec<ModuleMigrationInfo>> {
    match plugin_request(&state, Request::ListModuleMigrations).await? {
        Response::ModuleMigrations { migrations } => Ok(migrations),
        other => Err(PluginError::unexpected(&other)),
    }
}

async fn module_migration(state: &AppState, request: Request) -> PluginResult<ModuleMigrationInfo> {
    match plugin_request(state, request).await? {
        Response::ModuleMigration { migration } => Ok(*migration),
        other => Err(PluginError::unexpected(&other)),
    }
}

/// The consent dialog of a module migration: the grant keys the user
/// approved and declined, item by item (`decideModuleMigration`).
#[tauri::command]
pub async fn decide_module_migration(
    state: State<'_, AppState>,
    module: String,
    approve: Vec<String>,
    decline: Vec<String>,
) -> PluginResult<ModuleMigrationInfo> {
    module_migration(
        &state,
        Request::DecideModuleMigration {
            module,
            approve,
            decline,
        },
    )
    .await
}

/// Retry in the migration notice (`retryModuleMigration`).
#[tauri::command]
pub async fn retry_module_migration(
    state: State<'_, AppState>,
    module: String,
) -> PluginResult<ModuleMigrationInfo> {
    module_migration(&state, Request::RetryModuleMigration { module }).await
}

/// Asks for a `.dpplugin` file in a native open dialog. `None` when the
/// user cancelled. The path is only passed to `installPlugin`, which
/// accepts the file only if its bytes are a version the registry pins.
#[tauri::command]
pub async fn pick_plugin_package<R: Runtime>(
    window: WebviewWindow<R>,
) -> PluginResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    if window
        .try_state::<tauri_plugin_dialog::Dialog<R>>()
        .is_none()
    {
        return Err(PluginError::new(
            reason::NO_DIALOG,
            "no file dialog is available",
        ));
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Install a plugin package")
        .add_filter("DeckPilot plugin package", &["dpplugin"])
        .pick_file(move |file| {
            let _ = tx.send(file);
        });
    let file = rx.await.ok().flatten();
    Ok(file
        .and_then(|file| file.into_path().ok())
        .map(|path| path.to_string_lossy().into_owned())
        .filter(|path| !path.is_empty() && path.len() <= plugins::MAX_PACKAGE_PATH))
}

/// Whether the plugin event bridge runs, and whether the main window
/// renders plugin dialogs (`plugin_dialogs_ready`).
#[derive(Debug)]
pub struct PluginEvents {
    started: AtomicBool,
    /// `true` while the main window's plugin dialog host is mounted: only
    /// then does the bridge announce [`plugins::feature::PLUGIN_DIALOGS`],
    /// so an app that cannot show them never receives a plugin dialog
    /// (the plugin is told `unavailable`).
    dialogs: tokio::sync::watch::Sender<bool>,
}

impl Default for PluginEvents {
    fn default() -> Self {
        Self {
            started: AtomicBool::new(false),
            dialogs: tokio::sync::watch::channel(false).0,
        }
    }
}

impl PluginEvents {
    /// Whether the main window renders plugin dialogs, and its changes; the
    /// bridge subscribes again
    /// (announcing the feature or not) when it changes.
    pub fn watch_dialogs(&self) -> tokio::sync::watch::Receiver<bool> {
        self.dialogs.subscribe()
    }

    /// The main window's host was mounted (`true`) or went away (`false`:
    /// unmounted, the window was destroyed, the app locked). Without an
    /// announcing connection the agent cancels open dialogs `appClosed`.
    pub fn set_dialogs_ready(&self, ready: bool) {
        self.dialogs.send_if_modified(|current| {
            let changed = *current != ready;
            *current = ready;
            changed
        });
    }
}

/// The main window's plugin dialog host is mounted (`ready`) or unmounted:
/// the plugin event bridge (started here if needed) subscribes again,
/// announcing [`plugins::feature::PLUGIN_DIALOGS`] only while it is.
/// Calls from other windows are ignored: only the main window shows plugin
/// dialogs.
#[tauri::command]
pub fn plugin_dialogs_ready<R: Runtime>(
    app: AppHandle<R>,
    window: WebviewWindow<R>,
    state: State<'_, AppState>,
    ready: bool,
) {
    if window.label() != crate::windows::MAIN {
        return;
    }
    let Some(events) = app.try_state::<PluginEvents>() else {
        return;
    };
    events.set_dialogs_ready(ready);
    if ready && !events.started.swap(true, Ordering::SeqCst) {
        crate::agent::spawn_plugin_bridge(app.clone(), state.paths.clone());
    }
}

/// Answers a plugin dialog the main window showed. Sent on a connection
/// that announces [`plugins::feature::PLUGIN_DIALOGS`] (the agent accepts
/// answers only there). The agent checks the answer against the dialog: a
/// refusal ([`reason::INVALID_ANSWER`]) keeps it open with the agent's
/// message; [`reason::DIALOG_CLOSED`] means it is no longer open.
#[tauri::command]
pub async fn answer_plugin_dialog(
    state: State<'_, AppState>,
    dialog: String,
    plugin: String,
    answer: deckpilot_ipc::plugin_dialogs::DialogAnswer,
) -> PluginResult<()> {
    let mut client = AgentClient::connect(&state.paths, ClientKind::Desktop).await?;
    if !client.supports(Capability::PluginDialogs) {
        return Err(PluginError::new(
            reason::DIALOG_CLOSED,
            "the running agent does not show plugin dialogs",
        ));
    }
    client
        .subscribe_plugin_events_announcing(false, vec![plugins::feature::PLUGIN_DIALOGS.into()])
        .await?;
    let request = Request::AnswerPluginDialog {
        dialog,
        plugin,
        answer,
    };
    match client.request(request).await {
        Ok(Response::Ok) => Ok(()),
        Ok(other) => Err(PluginError::unexpected(&other)),
        Err(error) => Err(answer_error(error)),
    }
}

/// The frontend's reason for a refused answer.
fn answer_error(error: ClientError) -> PluginError {
    match error {
        ClientError::Agent(error) if error.code == ErrorCode::NotFound => {
            PluginError::new(reason::DIALOG_CLOSED, error.message)
        }
        ClientError::Agent(error) if error.code == ErrorCode::InvalidRequest => {
            PluginError::new(reason::INVALID_ANSWER, error.message)
        }
        other => other.into(),
    }
}

/// Starts forwarding the agent's `pluginEvent` messages to the windows as
/// [`crate::agent::PLUGIN_EVENT`]. Only builds with plugins ask for it
/// (the plugin screen, and the editors to follow the installed plugins),
/// so other builds never subscribe. Idempotent.
#[tauri::command]
pub fn watch_plugin_events<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>) {
    let Some(events) = app.try_state::<PluginEvents>() else {
        return;
    };
    if !events.started.swap(true, Ordering::SeqCst) {
        crate::agent::spawn_plugin_bridge(app.clone(), state.paths.clone());
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_ipc::IpcError;

    use super::*;

    #[test]
    fn dialog_readiness_changes_only_when_it_changes() {
        let events = PluginEvents::default();
        let mut ready = events.watch_dialogs();
        assert!(!*ready.borrow_and_update());
        events.set_dialogs_ready(false);
        assert!(!ready.has_changed().unwrap());
        events.set_dialogs_ready(true);
        assert!(ready.has_changed().unwrap());
        assert!(*ready.borrow_and_update());
        events.set_dialogs_ready(true);
        assert!(!ready.has_changed().unwrap());
        events.set_dialogs_ready(false);
        assert!(!*ready.borrow_and_update());
    }

    #[test]
    fn refused_dialog_answers_tell_the_host_what_to_do() {
        let gone = answer_error(ClientError::Agent(IpcError::new(
            ErrorCode::NotFound,
            "the dialog is no longer open",
        )));
        assert_eq!(gone.reason, reason::DIALOG_CLOSED);
        let invalid = answer_error(ClientError::Agent(IpcError::new(
            ErrorCode::InvalidRequest,
            "“Count” must be at most 10",
        )));
        assert_eq!(invalid.reason, reason::INVALID_ANSWER);
        assert_eq!(invalid.message, "“Count” must be at most 10");
        assert_eq!(
            answer_error(ClientError::NotRunning).reason,
            reason::AGENT_NOT_RUNNING
        );
    }

    #[test]
    fn plugin_dialogs_go_to_the_main_window_only() {
        let closed: deckpilot_ipc::plugins::PluginEvent = serde_json::from_value(
            serde_json::json!({"type": "dialogClosed", "dialog": "ab", "plugin": "acme.x",
                "reason": "timeout"}),
        )
        .unwrap();
        assert!(crate::agent::main_window_only(&closed));
        let changed = deckpilot_ipc::plugins::PluginEvent::Changed {
            plugin: "acme.x".into(),
            state: None,
        };
        assert!(!crate::agent::main_window_only(&changed));
    }

    fn summary(id: &str, state: &str, navigation: serde_json::Value) -> PluginSummary {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": format!("Plugin {id}"), "publisher": "acme",
            "version": "1.0.0", "state": state, "origin": {"type": "sideload"},
            "actions": [], "navigation": navigation,
        }))
        .unwrap()
    }

    #[test]
    fn only_enabled_plugins_show_navigation_entries() {
        let entry = |id: &str| {
            serde_json::json!({"id": id, "label": "GitHub",
                "view": {"id": "dashboard", "kind": "variables"}})
        };
        let plugins = [
            summary(
                "acme.one",
                "enabled",
                serde_json::json!([entry("a"), entry("b")]),
            ),
            summary("acme.off", "disabled", serde_json::json!([entry("c")])),
            summary("acme.broken", "broken", serde_json::json!([entry("d")])),
            summary("acme.none", "enabled", serde_json::json!([])),
            summary("acme.two", "enabled", serde_json::json!([entry("e")])),
        ];
        let items = navigation_items(&plugins);
        assert_eq!(
            serde_json::to_value(&items).unwrap(),
            serde_json::json!([
                {"plugin": "acme.one", "pluginName": "Plugin acme.one", "id": "a",
                 "label": "GitHub", "view": {"id": "dashboard", "kind": "variables"}},
                {"plugin": "acme.one", "pluginName": "Plugin acme.one", "id": "b",
                 "label": "GitHub", "view": {"id": "dashboard", "kind": "variables"}},
                {"plugin": "acme.two", "pluginName": "Plugin acme.two", "id": "e",
                 "label": "GitHub", "view": {"id": "dashboard", "kind": "variables"}},
            ])
        );
    }

    #[test]
    fn only_icon_data_urls_reach_the_frontend() {
        for url in [
            "data:image/png;base64,AAAA",
            "data:image/webp;base64,AAAA",
            "data:image/svg+xml;base64,AAAA",
        ] {
            assert!(is_icon_data_url(url), "{url}");
        }
        for url in [
            "data:text/html;base64,AAAA",
            "data:image/svg+xml,<svg/>",
            "https://example.com/x.png",
            "javascript:alert(1)",
        ] {
            assert!(!is_icon_data_url(url), "{url}");
        }
    }

    #[test]
    fn agent_errors_keep_their_reason() {
        let error = PluginError::from(ClientError::Agent(
            IpcError::new(ErrorCode::Failed, "consent is missing")
                .with_reason(plugins::reason::CONSENT_REQUIRED),
        ));
        assert_eq!(error.reason, "consentRequired");
        assert_eq!(error.message, "consent is missing");
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            serde_json::json!({ "reason": "consentRequired", "message": "consent is missing" })
        );
    }

    #[test]
    fn errors_without_a_reason_get_one() {
        let reason = |error| PluginError::from(error).reason;
        assert_eq!(reason(ClientError::NotRunning), "agentNotRunning");
        assert_eq!(reason(ClientError::Closed), "agentNotRunning");
        assert_eq!(
            reason(ClientError::Unsupported {
                request: "listPlugins".into(),
                needs: 10,
                protocol: 9,
                agent: "0.6.0".into(),
            }),
            "agentTooOld"
        );
        assert_eq!(
            reason(ClientError::Agent(IpcError::new(
                ErrorCode::UnsupportedProtocol,
                "old"
            ))),
            "agentTooOld"
        );
        assert_eq!(
            reason(ClientError::Agent(IpcError::new(
                ErrorCode::Locked,
                "locked"
            ))),
            "locked"
        );
        assert_eq!(
            reason(ClientError::Agent(IpcError::new(ErrorCode::Failed, "no"))),
            "failed"
        );
        assert_eq!(
            reason(ClientError::Protocol("garbage".into())),
            "communication"
        );
    }

    #[test]
    fn an_agent_without_plugins_says_why() {
        let status = PluginRuntimeStatus {
            available: false,
            built: false,
            enabled: false,
            execution_supported: true,
            platform: "macos".into(),
            reason: Some("built without plugin support".into()),
            registry: None,
            features: vec![],
        };
        let error = PluginError::unavailable(&status);
        assert_eq!(error.reason, "pluginsUnavailable");
        assert_eq!(error.message, "built without plugin support");
        assert_eq!(
            PluginError::too_old(9).reason,
            "agentTooOld",
            "protocol 9 agents have no plugin requests"
        );
    }
}
