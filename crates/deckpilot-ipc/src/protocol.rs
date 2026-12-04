//! Versioned message types.
//!
//! Messages are JSON objects tagged by `type`, one per line. A client sends
//! [`ClientMessage::Hello`] first; afterwards it sends
//! [`ClientMessage::Request`]s with a client-chosen `id` that the agent echoes
//! in its [`ServerMessage::Response`] or [`ServerMessage::Error`]. After a
//! [`Request::Subscribe`], the agent also pushes [`ServerMessage::Event`]s.
//!
//! Incompatible changes require a new [`PROTOCOL_VERSION`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use deckpilot_core::graph::ExecutionEvent;
use deckpilot_core::variables::{
    CatalogEntry, CatalogFilter, PreviewItem, ProjectSource, ReferencePreview, ReferenceStatus,
    ResolutionContext,
};
use deckpilot_core::work_session::WorkSessionSnapshot;
use deckpilot_core::{
    ActionInstanceId, ActionResult, ActionStatus, ContextEffect, CycleDirection, ExecutionId,
    ExecutionRecord, ExecutionSummary, LayoutId, LayoutStatus, PageId, ProfileId, Project,
    ProjectId, RepositoryId, WorkSessionId, WorkflowId, WorkflowReport,
};
use deckpilot_device::{
    ConnectionState, ControlId, ControlInput, DeviceAvailability, DeviceDescriptor, DeviceId,
};

use crate::plugin_dialogs::check_answer_ids;
use crate::work_session::{MAX_WORK_SESSION_LIST, WorkSessionSettings, WorkSessionSummary};
use crate::{connections, plugins};

/// Protocol spoken by this build.
///
/// Version 3: action results only report `selectProject` effects (project
/// switching is computed by the projects module), and action types use
/// module namespaces such as `projects.next`.
///
/// Version 4: the encrypted database. The agent starts locked and is
/// unlocked with the database key (`unlock`, `lock`, `getDatabaseKey`); the
/// status reports the [`SecurityState`].
///
/// Version 5: workflows run in the background. `startWorkflow` returns an
/// execution that reports progress as events; runs can be cancelled, listed
/// and inspected afterwards (execution history).
///
/// Version 6: actions show notifications; the agent sends them to the app
/// as `notification` events for its status bar.
///
/// Version 7: shared variables and references. The agent lists the
/// references available in a context (`listVariables`, metadata only) and
/// previews them (`previewReferences`); it announces context changes
/// (`projectChanged`, `profileChanged`, `sharedVariablesChanged`,
/// `resourceBindingsChanged`, `deviceContextChanged`,
/// `executionContextChanged`). Action results may carry `cycleProject`
/// effects, which are removed for older clients.
///
/// Version 8: the work session. The agent reports the session
/// (`getWorkSession`, `workSessionChanged`), its history
/// (`listWorkSessions`) and settings (`getWorkSessionSettings`,
/// `saveWorkSessionSettings`), and lets the user clear notices and decide
/// flagged gaps. No request starts, verifies or finishes a session (D11).
///
/// Version 9: the unified variable registry. Catalog entries name their
/// owner (core, module or user), whether they are read-only and, for
/// legacy ids, the canonical id that replaces them; modules list their own
/// variables (`projects.current.id`, group `module`); a variable whose
/// module is disabled or missing previews as `unavailable`. Older clients
/// receive the catalog they knew: no module roots, `notInContext` and
/// `permissionDenied` in place of the new availability and status. No
/// request changes.
///
/// Version 10: plugins (experimental, capability `plugins`). Requests to
/// list, inspect, install, enable, disable, grant, revoke, update, roll
/// back, uninstall and invoke plugins ([`crate::plugins`]); their progress
/// and state changes arrive as `pluginEvent` messages after
/// `subscribePluginEvents` (a message of its own, so clients that do not
/// ask never see them, whatever their protocol). Errors may carry a
/// machine-readable `reason`, which older clients ignore. The agent answers
/// plugin requests only when built with plugins and with plugins enabled.
/// Nothing older clients receive changes.
///
/// Version 11: live key states for previews (capability `keyStates`). A
/// client names the actions it shows (`watchKeyStates`); the agent answers
/// with what their keys show now and, on that connection only, sends
/// `keyStates` messages when one changes. The states are the ones the
/// device's keys show (one provider call serves both), read only while a
/// device or a watching client shows the key, and the watch ends with the
/// connection. Nothing older clients receive changes.
///
/// Without a new version: the status carries the agent's distribution
/// record ([`AgentStatus::distribution`]), an optional field that older
/// clients ignore and older agents leave out. Plugin answers that need not
/// fit one message: `listPluginsPaged`, `getPluginPaged`,
/// `getPluginActions` and `getPluginIcon`, used only with an agent that
/// lists the feature
/// [`plugins::feature::PAGED_ANSWERS`]; an answer too large for a client
/// that does not use them is shortened or refused with
/// [`plugins::reason::ANSWER_TOO_LARGE`] ([`crate::plugin_answers`]).
///
/// Version 12: plugin dialogs (capability `pluginDialogs`, plugin API 1.5,
/// [`crate::plugin_dialogs`]). A client that renders them announces the
/// feature in `subscribePluginEvents` (`features: ["pluginDialogs"]`);
/// only such a connection receives `dialogOpened` and `dialogClosed` plugin
/// events and may send `answerPluginDialog`. A client of protocol 11 or
/// older never announces it, so it receives none of them, and a plugin
/// that asks for a dialog while no such client is connected gets
/// `unavailable`. Nothing older clients receive changes.
///
/// Version 13: the app's language (capability `locale`, plugin API 1.6,
/// `docs/i18n.md`). The app sends its effective language with `setLocale`
/// when it connects and whenever it changes; the agent then shows the
/// plugins' manifest texts in it (`t:` keys resolved against each plugin's
/// own verified locale files), draws the texts it produces itself on keys
/// and in the tray in it, and gives it to plugins (`locale.get`,
/// `locale.translate`). [`AgentStatus::locale`] reports it. A client of
/// protocol 12 or older never sends it, and every connection keeps
/// working in English; the client refuses `setLocale` before sending it to
/// an older agent.
///
/// Version 14: simulated presses for the editor's interactive preview
/// (capability `simulateInput`, [`crate::simulation`],
/// `docs/editor-navigation-and-simulation.md`). `simulatePress` presses a
/// control of a connected device (single, double or long) through the
/// agent's own gesture engine and dispatch, on a lane separate from the
/// device's physical input, after checking that the device shows the
/// profile, layout and page the app shows; presses that may change
/// something outside DeckPilot need `confirmed`. A client of protocol 13
/// or older never sends it (the client refuses it locally, the agent
/// refuses it from an older connection); nothing older clients receive
/// changes. Action types may carry `editorNavigation` (plugin API 1.7), an
/// optional field older clients ignore.
///
/// Version 15: restoring bundled first-party plugins (capability
/// `restoreBundled`, plugin runtime feature
/// [`plugins::feature::RESTORE_BUNDLED`]). `restoreBundledPlugin` installs
/// again, from the application bundle and verified against the pins
/// compiled into the agent, a bundled plugin the user uninstalled (its
/// tombstone is cleared), or reinstalls one whose installed copy is
/// broken; it answers the plugin's details. `listKnownPlugins` marks the
/// uninstalled bundled plugins the agent can restore
/// ([`plugins::KnownPlugin::restorable`], an optional field older clients
/// ignore). A client of protocol 14 or older never sends it (the client
/// refuses it locally, the agent refuses it from an older connection);
/// nothing older clients send or receive changes.
///
/// Version 16: the editor's live preview (capability `livePreview`,
/// [`crate::live_preview`], `docs/editor-navigation-and-simulation.md`).
/// `beginLivePreview` opens a session on one device for one profile and
/// layout, owned by the connection; `applyLivePreview` sends revisions of
/// the unsaved working layout in page-level parts, which the device shows
/// and runs without anything being saved (revisions only go forward);
/// `navigateLivePreview` shows a page or layout on the device as the
/// editor navigated, never by running a binding; `endLivePreview` closes
/// it. The owner receives `livePreview` messages when the device's
/// navigation changes by itself, and when the session ends. When the
/// connection ends, the device shows the saved configuration again.
/// `inspectMockDevice` (mock devices only, like `simulateInput`) reports a
/// simulated device's frames and navigation for checks. `DeviceInfo`
/// carries `pageId`, an optional field. A client of protocol 15 or older
/// never sends the new requests (refused locally, and by the agent from
/// such a connection) and receives no `livePreview` messages.
///
/// Version 17: variables in key titles (capability `displayTemplates`,
/// [`crate::display_templates`], `docs/variables.md`). Key titles may hold
/// references (`{{ projects.current.key }}`), which the agent resolves for
/// display, on the device and for the editor: `listDisplayVariables`
/// lists the display-safe references of a context, `resolveDisplayTemplates`
/// resolves templates as the device shows them. A client of protocol 16 or
/// older never sends them (refused locally, and by the agent from such a
/// connection); nothing older clients receive changes, and keys show
/// resolved titles whatever the client.
///
/// Also version 17: key labels (capability `keyLabels`). Labels travel in
/// layouts (`KeyAppearance.labels`) and faces (`KeyFace.labels`), optional
/// fields older peers ignore; no request changes.
///
/// Version 18: structured variables (capability `structuredVariables`,
/// `docs/variables.md` §2.8): a project's repositories
/// (`projects.current.repositories`, `map<repository>`) and its default
/// repository (`projects.current.repository`, `object<repository>`), read
/// member by member (`….repositories.cms.name`). `CatalogEntry.valueType`
/// may be `object` or `map` with its shape, with the shape's `members`
/// and, for a map, its keys in the context's project (`mapKeys`). Each
/// structured variable is listed once: a client composes the member
/// references (`<reference>.<key>.<member>`,
/// `deckpilot_core::variables::expand_members`), so a catalog grows by one
/// key per repository and fits one message. The title picker's catalog
/// lists a structured variable for its display-safe members only
/// (`membersOnly`). Previews summarise a whole structured value
/// (`structured`: how many objects, never a member); the reasons
/// `unknownMember`, `repositoryNotInProject` and `noDefaultRepository` are
/// new. A client of protocol 17 or older receives structured types as
/// `json` without members or keys, no members-only entries, a structured
/// preview as `redacted` JSON and the nearest older reason
/// ([`Response::for_protocol`]); no request changes.
///
/// Version 19: Calls (capability `calls`, [`crate::calls`]):
/// `getCallsStatus`, `setCallsOverlay`, `restoreCallsLayout` and the
/// `callsChanged` event. A client of protocol 18 or older never sends them
/// (refused locally, and by the agent from such a connection) and receives
/// no `callsChanged` events, and only desktop clients receive them
/// ([`AgentEvent::desktop_only`]). (Version 18, structured variables, is
/// the step before it.)
///
/// Version 20 (19 is the Calls event's): plugin connections (capability
/// `pluginConnections`, [`crate::connections`], plugin API 1.14):
/// `listPluginConnections`, `createPluginConnection`,
/// `setPluginConnectionSecret`, `updatePluginConnection`,
/// `testPluginConnection` and `removePluginConnection`. A token goes from
/// the app to the agent only; no answer carries one. A client of protocol
/// 19 or older never sends them (refused locally, and by the agent from
/// such a connection); nothing older clients receive changes.
///
/// Version 21: device states (capability `deviceStates`, DP-USB-01).
/// `DeviceInfo.availability` says why a device is or is not usable
/// (connected, not connected, USB present but HID unavailable, permission
/// denied, unsupported, busy, communication error, reconnecting, unknown),
/// and the device list also holds devices that are present but were never
/// opened (`DeviceInfo::never_opened`), so such a device is never shown as
/// disconnected. A client of protocol 20 or older receives neither: the
/// field is left out and those devices are dropped
/// ([`Response::for_protocol`], [`AgentEvent::for_protocol`]), so its
/// list is exactly what it was. No request changes.
///
/// Version 22: tray status (capability `trayStatus`, DP-TRAY-01).
/// `AgentStatus.tray` says whether the agent's tray icon exists and, on
/// Linux, whether a `StatusNotifier` host shows it ([`TrayState`]), so the
/// app can explain a missing tray and offer its own way to stop the agent.
/// A client of protocol 21 or older does not receive the field
/// ([`Response::for_protocol`], [`AgentEvent::for_protocol`]). No request
/// changes.
///
/// Version 23: interactive terminal sessions (capability `terminal`,
/// [`crate::terminal`], `docs/terminal.md`): `startTerminal`,
/// `listTerminals`, `attachTerminal`, `detachTerminal`, `terminalInput`,
/// `terminalSecureInput`, `resizeTerminal`, `interruptTerminal`,
/// `terminateTerminal`, `closeTerminal` and `resolveTerminalProgram`,
/// `terminal` messages to the
/// connections that attached, and the `terminalsChanged` event. Only
/// desktop clients use them. A client of protocol 22 or older never sends
/// them (refused locally, and by the agent from such a connection) and
/// receives neither the messages nor the event.
///
/// Version 24: interactive workflows (capability `interactiveWorkflows`,
/// [`crate::interactions`]): `listPendingInteractions`,
/// `answerInteraction`, `setChecklistItem` and the
/// `pendingInteractionsChanged` event (desktop clients only), and the
/// execution state `waiting`. A client of protocol 23 or older never sends
/// the requests (refused locally, and by the agent from such a
/// connection), receives no such event, and sees `waiting` as `running`
/// ([`Response::for_protocol`], [`AgentEvent::for_protocol`]).
///
/// Version 25: project variables (`docs/variables.md` §2.9): catalogs list
/// `projects.current.<key>`, values and types may be `argv` (a program and
/// its arguments), and a reference may be missing because a required
/// variable has no value (`requiredWithoutValue`) or the project's value
/// no longer fits (`invalidValue`). A client of protocol 24 or older
/// receives `argv` as `json` (a value as its JSON array) and both reasons
/// as `noValue` ([`Response::for_protocol`]); no request changes.
///
/// Version 26: decision workflows (capability `decisionWorkflows`,
/// [`crate::workflows`]): workflow revisions and drafts, enabling a
/// workflow, test runs, going back in a paused run and its transcript
/// (desktop clients only), the interactions of decision nodes (dynamic
/// choices, consent to run a program, failures, interrupted steps, events
/// to wait for, date and time answers) and the trigger `test`. A client of
/// protocol 25 or older never sends the requests (refused locally, and by
/// the agent from such a connection), receives a paused run without the
/// interactions it cannot show (`unsupported`, still cancellable), sees
/// the trigger `test` as `other`, and gets no revision, business state or
/// test flag in run summaries ([`Response::for_protocol`]). The references
/// `workflow.state`, `workflow.revision` and `workflow.vars.<key>`
/// (grammar revision 3) are new too: such a client cannot parse them, so
/// its catalogs leave them out and a preview of one is `invalid`, as
/// before.
///
/// Version 27: the Workday confirmation window (capability
/// `workSessionConfirmation`, [`crate::work_session`]). The work session
/// settings gain `confirmWindowMs` (2–60 s), `countFrom` and
/// `verifyGesture`; the snapshot gains `counting`, `confirmation`,
/// `completed` and `waiting`. Saving any of the new settings needs
/// protocol 27 ([`Request::since_protocol`]): a client refuses it locally
/// with an older agent, and the agent refuses it from an older connection,
/// so a setting is never dropped silently. A save without them (an older
/// app) keeps what is stored. An older client receives the settings and
/// the snapshot without the new fields ([`Response::for_protocol`],
/// [`AgentEvent::for_protocol`]). No request or event is added.
///
/// Version 28: the trigger context (capability `triggerContext`,
/// `docs/variables.md`): catalogs list the runtime-only
/// `workflow.trigger.…` variables (what started a run, and the key that
/// did), and a reference may be missing because no device's control
/// started the run (`noTriggerKey`). A client of protocol 27 or older
/// cannot parse those references: its catalogs leave them out, a preview
/// of one is `invalid` as before, and the reason is `noValue`
/// ([`Response::for_protocol`]). No request or event is added.
///
/// Version 28 also has key effects (capability `keyEffects`,
/// [`crate::key_effects`]): the user's effect profiles
/// (`listEffectProfiles`, `saveEffectProfile`, `deleteEffectProfile`) and
/// the effects a device's keys show (`watchKeyEffects`, then `keyEffects`
/// messages). No release shipped 28 before both. A client of 27 or older
/// never sends the requests (refused locally, and by the agent from such a
/// connection) and never receives the message, which goes only to a
/// connection that watched.
pub const PROTOCOL_VERSION: u32 = TRIGGER_CONTEXT_PROTOCOL;

/// The protocol of the trigger context ([`Capability::TriggerContext`]).
pub const TRIGGER_CONTEXT_PROTOCOL: u32 = deckpilot_core::variables::TRIGGER_CONTEXT_PROTOCOL;

/// The protocol of Calls ([`Capability::Calls`]).
pub const CALLS_PROTOCOL: u32 = 19;

/// The protocol of plugin connections ([`Capability::PluginConnections`]).
pub const CONNECTIONS_PROTOCOL: u32 = 20;

/// The protocol of device states ([`Capability::DeviceStates`]).
pub const DEVICE_STATES_PROTOCOL: u32 = 21;

/// The protocol of the tray status ([`Capability::TrayStatus`]).
pub const TRAY_STATUS_PROTOCOL: u32 = 22;

/// The protocol of terminal sessions ([`Capability::Terminal`]).
pub const TERMINAL_PROTOCOL: u32 = 23;

/// Longest locale tag `setLocale` accepts (`zh-Hant-TW` is 10).
pub const MAX_LOCALE_TAG: usize = 16;

/// Whether `tag` has the shape of a BCP 47 language tag of a language,
/// optionally a script and a region (`pl`, `pl-PL`, `zh-Hant-TW`,
/// `es-419`); `_` separators are accepted. Only the tag: never the
/// system's other locale settings.
pub fn is_locale_tag(tag: &str) -> bool {
    if tag.is_empty() || tag.len() > MAX_LOCALE_TAG {
        return false;
    }
    let mut parts = tag.split(['-', '_']);
    let language_ok = parts
        .next()
        .is_some_and(|l| (2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphabetic()));
    language_ok
        && parts.all(|part| {
            let alpha = part.bytes().all(|b| b.is_ascii_alphabetic());
            (alpha && matches!(part.len(), 2 | 4))
                || (part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit()))
        })
        && tag.split(['-', '_']).count() <= 3
}

/// Most references one `previewReferences` may ask about.
pub const MAX_PREVIEW_ITEMS: usize = 200;

/// Most actions one `watchKeyStates` may name.
pub const MAX_WATCHED_KEYS: usize = 128;

/// Most executions returned by one `listExecutions`.
pub const MAX_EXECUTION_LIST: u32 = 200;

/// A window identifier: `<namespace>.<name>`, lowercase ASCII letters,
/// digits, `-` and `.`, at most 64 characters.
pub fn is_window_id(id: &str) -> bool {
    id.len() <= 64
        && id
            .split_once('.')
            .is_some_and(|(namespace, name)| !namespace.is_empty() && !name.is_empty())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

/// Whether the agent can read the configuration database.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SecurityState {
    /// The database is open. Agents before protocol 4 report nothing and
    /// are always unlocked.
    #[default]
    Unlocked,
    /// The database is encrypted and the agent has no key.
    Locked,
    /// There is no database yet; a password must be set up.
    Uninitialized,
    /// An unencrypted database from an earlier version must be migrated.
    LegacyPlaintext,
}

/// How the database key is protected; see `docs/security.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProtectionMode {
    /// A random key in the operating system's credential store.
    SystemManaged,
    /// A key derived from the user's password.
    Password,
}

/// Why a locked agent is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LockReason {
    /// Started with password protection; the key arrives from the app.
    Startup,
    /// Locked on request (the app's "Lock now").
    Requested,
    /// Locked automatically after a period without activity.
    Idle,
    /// Locked automatically because the computer slept.
    Sleep,
    /// Locked automatically because the screen was locked.
    ScreenLocked,
    /// The system key could not be read from the credential store.
    KeyUnavailable,
}

/// A database key in transit (64 hex digits). Redacted from `Debug` output
/// and zeroized when dropped. Only sent over the authenticated local socket;
/// see `docs/security.md` for the trust boundary.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KeyMaterial(zeroize::Zeroizing<String>);

impl KeyMaterial {
    pub fn new(hex: zeroize::Zeroizing<String>) -> Self {
        Self(hex)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    fn is_well_formed(&self) -> bool {
        self.0.len() == 64 && self.0.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

impl std::fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyMaterial(<redacted>)")
    }
}
/// Oldest protocol the agent still accepts. Version 1 clients (DeckPilot
/// 0.2) can still connect, e.g. so that a newer app can shut down an older
/// agent during an update.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

/// Oldest agent protocol the configuration app works with. Agents before
/// protocol 4 (DeckPilot 0.3 and earlier) predate the encrypted database;
/// the app can only stop them and start its own agent.
pub const MIN_COMPATIBLE_AGENT_PROTOCOL: u32 = 4;

/// What a connection can do, derived from its negotiated protocol. Clients
/// check these before using a feature, so an older agent is never asked for
/// something it does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Capability {
    /// `runWorkflow`. Protocol 2.
    Workflows,
    /// `prepareForUpdate`. Protocol 2.
    PrepareForUpdate,
    /// Module namespaced action types and `selectProject` effects. Protocol 3.
    ModuleNamespaces,
    /// The encrypted database: lock state, `unlock`, `lock`, system keys,
    /// native windows, the last workflow report. Protocol 4.
    EncryptedDatabase,
    /// Background executions with progress, cancellation and history.
    /// Protocol 5.
    BackgroundExecutions,
    /// Notifications for the status bar. Protocol 6.
    Notifications,
    /// Shared variables: `listVariables`, `previewReferences` and context
    /// events. Without it the app shows no live values and does not save
    /// references, which the agent could not resolve. Protocol 7.
    Variables,
    /// The work session: its state, history, settings and events. Without
    /// it the app explains that the agent is too old. Protocol 8.
    WorkSession,
    /// The unified variable registry: owners, module variables, canonical
    /// ids and the `unavailable` status. Without it the app inserts the
    /// ids the agent lists (legacy ones included). Protocol 9.
    VariableRegistry,
    /// Plugin requests and events ([`crate::plugins`]). The protocol has
    /// them; whether this agent can use plugins is `getPluginRuntime`.
    /// Protocol 10.
    Plugins,
    /// Live key states for previews: `watchKeyStates` and `keyStates`
    /// messages. Without it the app's previews show no live values.
    /// Protocol 11.
    KeyStates,
    /// Plugin dialogs: `dialogOpened`/`dialogClosed` plugin events for a
    /// connection that announced the feature, and `answerPluginDialog`.
    /// Protocol 12.
    PluginDialogs,
    /// The app's language: `setLocale`, [`AgentStatus::locale`], plugin
    /// texts in that language. Protocol 13.
    Locale,
    /// Simulated presses for the editor's interactive preview:
    /// `simulatePress`. Protocol 14.
    SimulateInput,
    /// Restoring bundled first-party plugins: `restoreBundledPlugin`.
    /// Protocol 15.
    RestoreBundled,
    /// The editor's live preview: `beginLivePreview`, `applyLivePreview`,
    /// `navigateLivePreview`, `endLivePreview` and `livePreview` messages.
    /// Protocol 16.
    LivePreview,
    /// Variables in key titles: `listDisplayVariables`,
    /// `resolveDisplayTemplates`. Without it the app shows titles as typed
    /// and resolves only the older placeholders. Protocol 17.
    DisplayTemplates,
    /// The agent draws key labels (`KeyAppearance.labels`, docs/key-text.md
    /// "Labels"). Without it a key shows no labels on the device (they are
    /// still saved) and the editor says the agent needs an update.
    /// Protocol 17.
    KeyLabels,
    /// Structured variables: `object` and `map` value types with their
    /// members, member entries in catalogs, `structured` previews.
    /// Protocol 18.
    StructuredVariables,
    /// Calls ([`crate::calls`]): `getCallsStatus`, `setCallsOverlay`,
    /// `restoreCallsLayout` and `callsChanged` events. Without it the app
    /// shows no Calls settings. Protocol 19.
    Calls,
    /// Plugin connections (plugin API 1.14): `listPluginConnections` and
    /// the requests that create, test and remove them. Without it the app
    /// shows no Connections settings. Protocol
    /// [`CONNECTIONS_PROTOCOL`].
    PluginConnections,
    /// Device states: `DeviceInfo.availability` and devices that are
    /// present but not opened. Protocol [`DEVICE_STATES_PROTOCOL`].
    DeviceStates,
    /// Tray status: `AgentStatus.tray`. Protocol [`TRAY_STATUS_PROTOCOL`].
    TrayStatus,
    /// Interactive terminal sessions ([`crate::terminal`]). Without it the
    /// app shows no Terminals. Protocol [`TERMINAL_PROTOCOL`].
    Terminal,
    /// Interactive workflows: paused runs, answers and checklist ticks
    /// ([`crate::interactions`]). Without it the app shows no Pending
    /// tasks. Protocol
    /// [`crate::interactions::INTERACTIVE_WORKFLOWS_PROTOCOL`].
    InteractiveWorkflows,
    DecisionWorkflows,
    /// The Workday confirmation window: the settings `confirmWindowMs`,
    /// `countFrom` and `verifyGesture`, and the snapshot's `counting`,
    /// `confirmation`, `completed` and `waiting`. Without it the app shows
    /// those settings as unavailable. Protocol
    /// [`crate::work_session::WORK_SESSION_CONFIRMATION_PROTOCOL`].
    WorkSessionConfirmation,
    /// The trigger context: the `workflow.trigger.…` variables and the
    /// reason `noTriggerKey`. Without it the app neither lists nor offers
    /// those variables. Protocol [`TRIGGER_CONTEXT_PROTOCOL`].
    TriggerContext,
    /// Key effects: the user's effect profiles and the effects a device's
    /// keys show (`watchKeyEffects`). Without it the app shows no effect
    /// profiles and no effects in the device mirror. Protocol
    /// [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    KeyEffects,
}

impl Capability {
    pub const ALL: [Self; 29] = [
        Self::Workflows,
        Self::PrepareForUpdate,
        Self::ModuleNamespaces,
        Self::EncryptedDatabase,
        Self::BackgroundExecutions,
        Self::Notifications,
        Self::Variables,
        Self::WorkSession,
        Self::VariableRegistry,
        Self::Plugins,
        Self::KeyStates,
        Self::PluginDialogs,
        Self::Locale,
        Self::SimulateInput,
        Self::RestoreBundled,
        Self::LivePreview,
        Self::DisplayTemplates,
        Self::KeyLabels,
        Self::StructuredVariables,
        Self::Calls,
        Self::PluginConnections,
        Self::DeviceStates,
        Self::TrayStatus,
        Self::Terminal,
        Self::InteractiveWorkflows,
        Self::DecisionWorkflows,
        Self::WorkSessionConfirmation,
        Self::TriggerContext,
        Self::KeyEffects,
    ];

    /// The protocol that introduced the capability.
    pub fn since_protocol(self) -> u32 {
        match self {
            Self::Workflows | Self::PrepareForUpdate => 2,
            Self::ModuleNamespaces => 3,
            Self::EncryptedDatabase => 4,
            Self::BackgroundExecutions => 5,
            Self::Notifications => 6,
            Self::Variables => 7,
            Self::WorkSession => 8,
            Self::VariableRegistry => 9,
            Self::Plugins => 10,
            Self::KeyStates => 11,
            Self::PluginDialogs => 12,
            Self::Locale => 13,
            Self::SimulateInput => 14,
            Self::RestoreBundled => 15,
            Self::LivePreview => 16,
            Self::DisplayTemplates | Self::KeyLabels => 17,
            Self::StructuredVariables => 18,
            Self::Calls => CALLS_PROTOCOL,
            Self::PluginConnections => CONNECTIONS_PROTOCOL,
            Self::DeviceStates => DEVICE_STATES_PROTOCOL,
            Self::TrayStatus => TRAY_STATUS_PROTOCOL,
            Self::Terminal => TERMINAL_PROTOCOL,
            Self::InteractiveWorkflows => crate::interactions::INTERACTIVE_WORKFLOWS_PROTOCOL,
            Self::DecisionWorkflows => crate::workflows::WORKFLOW_DECISIONS_PROTOCOL,
            Self::WorkSessionConfirmation => {
                crate::work_session::WORK_SESSION_CONFIRMATION_PROTOCOL
            }
            Self::TriggerContext => TRIGGER_CONTEXT_PROTOCOL,
            Self::KeyEffects => crate::key_effects::KEY_EFFECTS_PROTOCOL,
        }
    }

    /// Every capability of `protocol`.
    pub fn of_protocol(protocol: u32) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|c| c.since_protocol() <= protocol)
            .collect()
    }
}

/// The protocol both sides speak: the lower of the two.
pub fn negotiate(client: u32, agent: u32) -> u32 {
    client.min(agent)
}

/// What kind of program is connecting, **as the client itself declares** in
/// its `hello`. Used for diagnostics, to decide whether the configuration
/// window is already open, and as a policy guard (only `Desktop` receives
/// `callsChanged` or may preview a call page). It is not authentication:
/// the IPC token is, and any holder of the token can declare `Desktop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClientKind {
    Desktop,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ClientMessage {
    Hello {
        protocol: u32,
        token: String,
        client: ClientKind,
    },
    Request {
        id: u64,
        request: Request,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Request {
    GetStatus,
    ListDevices,
    ListProfiles,
    GetActiveProfile,
    SetActiveProfile {
        profile: ProfileId,
    },
    GetActiveProject,
    SelectProject {
        project: ProjectId,
    },
    CycleProject {
        direction: CycleDirection,
    },
    /// Runs an action of the active profile.
    RunAction {
        action: ActionInstanceId,
    },
    /// Runs a workflow of the active profile and answers when it finished.
    /// Since protocol 2. The run is an execution like one started with
    /// `startWorkflow`.
    RunWorkflow {
        workflow: WorkflowId,
    },
    /// Starts a workflow of the active profile in the background and
    /// answers right away. Progress arrives as execution events. Since
    /// protocol 5.
    StartWorkflow {
        workflow: WorkflowId,
    },
    /// Asks a running execution to stop. Running actions finish; nothing
    /// new starts. Since protocol 5.
    CancelExecution {
        execution: ExecutionId,
    },
    /// Running and recorded executions of the active profile, newest first.
    /// Since protocol 5.
    ListExecutions {
        #[serde(default)]
        workflow: Option<WorkflowId>,
        #[serde(default)]
        limit: Option<u32>,
    },
    /// One execution of the active profile with its node reports. Since
    /// protocol 5.
    GetExecution {
        execution: ExecutionId,
    },
    /// The paused runs of the active profile and what they wait for.
    /// Since protocol 24.
    ListPendingInteractions,
    /// Answers what a paused run waits for at `node` (a question, or the
    /// completion of a checklist), and continues the run. Since protocol 24.
    AnswerInteraction {
        execution: ExecutionId,
        node: deckpilot_core::graph::NodeId,
        answer: deckpilot_core::graph::Answer,
    },
    /// Ticks or clears an item of a checklist a paused run waits at. The
    /// tick is stored at once; a checklist that continues by itself does
    /// so when it is complete. Since protocol 24.
    SetChecklistItem {
        execution: ExecutionId,
        node: deckpilot_core::graph::NodeId,
        item: String,
        checked: bool,
    },
    /// The revisions of a workflow of the active profile, newest first,
    /// its draft included. Since protocol 26.
    ListWorkflowRevisions {
        workflow: WorkflowId,
    },
    /// One revision (or the draft) with its definition. Since protocol 26.
    GetWorkflowRevision {
        workflow: WorkflowId,
        revision: u32,
    },
    /// Keeps `workflow` as the workflow's draft (replacing an earlier
    /// draft); nothing runs it but a test run. Since protocol 26.
    SaveWorkflowDraft {
        workflow: Box<deckpilot_core::Workflow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Publishes the workflow's draft as its next revision. Since protocol
    /// 26.
    PublishWorkflowDraft {
        workflow: WorkflowId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Drops the workflow's draft. Since protocol 26.
    DiscardWorkflowDraft {
        workflow: WorkflowId,
    },
    /// Publishes a copy of revision `revision` as the next revision (the
    /// history is never rewritten). Since protocol 26.
    RestoreWorkflowRevision {
        workflow: WorkflowId,
        revision: u32,
    },
    /// Enables or disables a workflow: a disabled one keeps its keys and
    /// triggers, and nothing starts it. Since protocol 26.
    SetWorkflowEnabled {
        workflow: WorkflowId,
        enabled: bool,
    },
    /// Starts a test run (mocked side effects); answered like
    /// `startWorkflow`. Since protocol 26.
    StartWorkflowTest {
        test: Box<crate::workflows::WorkflowTest>,
    },
    /// Takes a paused run back to an earlier question at `to_node`, when
    /// nothing after it opened or changed anything. Since protocol 26.
    RewindInteraction {
        execution: ExecutionId,
        to_node: deckpilot_core::graph::NodeId,
    },
    /// What a run asked and the answers given (sensitive ones masked).
    /// Since protocol 26.
    GetRunTranscript {
        execution: ExecutionId,
    },
    /// One workflow as a file (`deckpilot.workflow`, format 1): the head,
    /// or `revision` (0: the draft). No program, arguments, command or
    /// secret; at most [`crate::workflows::MAX_WORKFLOW_FILE_BYTES`].
    /// Since protocol 26.
    ExportWorkflowFile {
        workflow: WorkflowId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u32>,
    },
    /// Keeps a workflow file's workflow (and its sub-workflows) as drafts
    /// of the active profile — of the workflow with the same id, or of a
    /// new one — triggers paused, never published. Since protocol 26.
    ImportWorkflowFile {
        file: serde_json::Value,
        /// The workflow of the active profile whose draft the file's
        /// workflow becomes; `None`: a new workflow (new ids; nothing is
        /// added to the profile until its draft is published).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replace: Option<WorkflowId>,
    },
    /// Deletes the recorded (finished) executions of the active profile, or
    /// of one of its workflows. Since protocol 5.
    ClearExecutionHistory {
        #[serde(default)]
        workflow: Option<WorkflowId>,
    },
    /// Rescans for devices and redraws every connected device.
    RefreshDevices,
    /// Re-reads configuration from the database after the configuration app
    /// changed it.
    ReloadConfiguration,
    SetBrightness {
        percent: u8,
    },
    GetAutostart,
    SetAutostart {
        enabled: bool,
    },
    /// Starts pushing [`AgentEvent`]s on this connection.
    Subscribe,
    /// Asks the agent to show the configuration window via a connected
    /// desktop client.
    ShowWindow,
    Shutdown,
    /// Releases devices and stops so that an update can replace the agent's
    /// executable. The agent finishes the request it is processing first.
    /// Since protocol 2.
    PrepareForUpdate,
    /// Injects input into a simulated device. Only accepted when the agent
    /// runs with mock devices.
    SimulateInput {
        device: DeviceId,
        control: ControlId,
        input: ControlInput,
    },
    /// Opens the encrypted database with `key`, derived from the user's
    /// password by the configuration app. Since protocol 4.
    Unlock {
        key: KeyMaterial,
    },
    /// Closes the database and forgets the key. Since protocol 4.
    Lock,
    /// Opens a database with system-managed protection with the key from
    /// the credential store: after a lock, or to retry when the store was
    /// unavailable. Also sets up a new database, or encrypts a legacy one,
    /// with a system key. Since protocol 4.
    SystemUnlock,
    /// Switches a password-protected database to system-managed
    /// protection. `key` is the current key, as proof of access. The agent
    /// re-encrypts the database and stays unlocked. Since protocol 4.
    UseSystemKey {
        key: KeyMaterial,
    },
    /// The key of the open database, so that the configuration app can open
    /// it without asking for the password again. Since protocol 4.
    GetDatabaseKey,
    /// Asks the agent to have a native window opened: through a connected
    /// configuration app, or by starting the app for that window only.
    /// Since protocol 4.
    RequestWindow {
        window: String,
    },
    /// The report of the last workflow the agent ran. Since protocol 4.
    GetLastWorkflowReport,
    /// The references available in `context` that match `filter`:
    /// metadata only, never values. Since protocol 7.
    ListVariables {
        context: Box<ResolutionContext>,
        #[serde(default)]
        filter: Box<CatalogFilter>,
    },
    /// What each reference resolves to in `context`, as a preview: values
    /// of sensitive variables are redacted and run-time values are
    /// unavailable. Since protocol 7.
    PreviewReferences {
        context: Box<ResolutionContext>,
        items: Vec<PreviewItem>,
    },
    /// The work session as it is now. Since protocol 8.
    GetWorkSession,
    /// Sessions of every profile, newest first: at most `limit`, only
    /// those requested before `before` (ms) when given. Since protocol 8.
    ListWorkSessions {
        limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<i64>,
    },
    /// The work session settings of `profile` (defaults if never saved).
    /// Since protocol 8.
    GetWorkSessionSettings {
        profile: ProfileId,
    },
    /// Saves the work session settings of `settings.profile` after
    /// checking its workflows: the start workflow needs no inputs a
    /// session cannot give, the verification workflow must fulfil the
    /// verification contract. Since protocol 8.
    SaveWorkSessionSettings {
        settings: Box<WorkSessionSettings>,
    },
    /// Decides a flagged gap of `session`: `count` keeps it counted,
    /// otherwise it is excluded. Either can be changed again. Since
    /// protocol 8.
    ResolveWorkSessionReview {
        session: WorkSessionId,
        review: i64,
        count: bool,
    },
    /// Clears the notice of `session`, or, without one, the notice an idle
    /// session shows. Since protocol 8.
    ClearWorkSessionNotices {
        #[serde(default)]
        session: Option<WorkSessionId>,
    },
    /// Starts pushing [`ServerMessage::PluginEvent`]s on this connection;
    /// with `migrations`, also [`plugins::PluginEvent::MigrationChanged`].
    /// Since protocol 10 (`migrations` is optional and omitted when false,
    /// so the request is the original one; an older agent ignores it).
    /// `features` announces what this client renders: with
    /// [`plugin_dialogs::FEATURE`](crate::plugin_dialogs::FEATURE) on a
    /// protocol 12 connection, also plugin dialogs (optional and omitted
    /// when empty; an older agent ignores it, and an agent ignores it on a
    /// connection of an older protocol).
    SubscribePluginEvents {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        migrations: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    /// Whether plugins can be used here, and why not. Answered whatever
    /// the plugin runtime's state. Since protocol 10.
    GetPluginRuntime,
    /// Installed plugins. Since protocol 10.
    ListPlugins,
    /// One installed plugin in full. Since protocol 10.
    GetPlugin {
        plugin: String,
    },
    /// `listPlugins` answered without the plugins' actions, which
    /// `getPluginActions` pages ([`plugins::PluginSummary::action_count`]).
    /// Since protocol 10, feature [`plugins::feature::PAGED_ANSWERS`].
    ListPluginsPaged,
    /// `getPlugin` answered without the plugin's actions (also left out of
    /// its manifest) and icon, which `getPluginActions` and
    /// `getPluginIcon` give. Since protocol 10, feature
    /// [`plugins::feature::PAGED_ANSWERS`].
    GetPluginPaged {
        plugin: String,
    },
    /// The actions of an installed plugin with their definitions and
    /// manifest entries, as many from index `from` on as fit one message.
    /// Since protocol 10, feature [`plugins::feature::PAGED_ANSWERS`].
    GetPluginActions {
        plugin: String,
        #[serde(default)]
        from: u32,
    },
    /// One chunk of an installed plugin's icon, from byte `offset` on.
    /// Since protocol 10, feature [`plugins::feature::PAGED_ANSWERS`].
    /// With `navigation` (feature [`plugins::feature::NAVIGATION`]), the
    /// icon of one of its navigation entries instead; omitted when absent,
    /// so the request is the original one. With `asset`, a visual asset's
    /// image file (plugin API 1.8).
    GetPluginIcon {
        plugin: String,
        #[serde(default)]
        offset: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        navigation: Option<plugins::NavigationIconRef>,
        /// With `asset` (feature [`plugins::feature::VISUAL_ASSETS`]), the
        /// file of one of its visual assets
        /// ([`plugins::PluginVisualAsset::asset`]) instead; omitted when
        /// absent, so the request is the original one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asset: Option<String>,
    },
    /// The plugins the verified registry offers; `refresh` re-reads the
    /// registry first. Since protocol 10.
    ListAvailablePlugins {
        #[serde(default)]
        refresh: bool,
    },
    /// Discover's editorial content from the verified storefront of the
    /// verified index, in the app's language, filtered for this computer;
    /// answers [`Response::Storefront`]. Since protocol 10, feature
    /// [`plugins::feature::STOREFRONT`].
    GetStorefront,
    /// One plugin's verified storefront listing; answers
    /// [`Response::RegistryListing`]. Since protocol 10, feature
    /// [`plugins::feature::STOREFRONT`].
    GetRegistryListing {
        plugin: String,
    },
    /// One chunk of a storefront image the current verified storefront
    /// references, from byte `offset` on; answers
    /// [`Response::RegistryMediaChunk`]. Since protocol 10, feature
    /// [`plugins::feature::STOREFRONT`].
    GetRegistryMedia {
        sha256: String,
        #[serde(default)]
        offset: u64,
    },
    /// Installs a plugin in state `disabled`, granting the permissions in
    /// `consent` (grant keys). Since protocol 10.
    InstallPlugin {
        source: plugins::PluginInstallSource,
        #[serde(default)]
        consent: Vec<String>,
    },
    /// Grants `consent`, then enables the plugin. Every declared
    /// permission must be granted. Since protocol 10.
    EnablePlugin {
        plugin: String,
        #[serde(default)]
        consent: Vec<String>,
    },
    /// Stops the plugin's host and disables it. Since protocol 10.
    DisablePlugin {
        plugin: String,
    },
    /// Grants declared permissions. Since protocol 10.
    GrantPluginPermissions {
        plugin: String,
        permissions: Vec<String>,
    },
    /// Revokes one permission; the next capability call is refused. Since
    /// protocol 10.
    RevokePluginPermission {
        plugin: String,
        permission: String,
    },
    /// Installs a newer version (`version`, or the latest stable one). An
    /// escalation is applied only if `consent` lists every new or broadened
    /// permission; otherwise the version is staged. Since protocol 10.
    UpdatePlugin {
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default)]
        consent: Vec<String>,
    },
    /// Activates the staged update with consent for its escalations. Since
    /// protocol 10.
    ApprovePluginUpdate {
        plugin: String,
        consent: Vec<String>,
    },
    /// Drops the staged update. Since protocol 10.
    DeclinePluginUpdate {
        plugin: String,
    },
    /// Makes the previous version active again. Since protocol 10.
    RollbackPlugin {
        plugin: String,
    },
    /// Removes the plugin, its files and its records, its storage and, unless
    /// `keep` says otherwise, its settings and credentials. Since protocol
    /// 10 (`keep` is optional and omitted when nothing is kept).
    UninstallPlugin {
        plugin: String,
        #[serde(default, skip_serializing_if = "plugins::PluginRetention::is_default")]
        keep: plugins::PluginRetention,
    },
    /// Resolves what installing `plugin` (`version`, or the best one)
    /// takes, with the optional integrations in `optional`, downloads and
    /// verifies every package of it, and answers the plan; installs
    /// nothing. Since protocol 10, feature
    /// [`plugins::feature::DEPENDENCIES`].
    PlanPluginInstall {
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        optional: Vec<String>,
    },
    /// Carries out the plan of `planPluginInstall` the user confirmed
    /// (`fingerprint`), with `consent` per plugin (grant keys of that
    /// plugin only); `activate` enables everything once installed. All or
    /// nothing. Since protocol 10, feature
    /// [`plugins::feature::DEPENDENCIES`].
    InstallPluginPlan {
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        optional: Vec<String>,
        fingerprint: String,
        #[serde(default)]
        consent: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        activate: bool,
    },
    /// What disabling (or with `uninstall`, uninstalling) `plugin`
    /// affects. Since protocol 10, feature
    /// [`plugins::feature::DEPENDENCIES`].
    PlanPluginRemoval {
        plugin: String,
        #[serde(default)]
        uninstall: bool,
    },
    /// Disables or uninstalls `plugin` as `planPluginRemoval` described:
    /// with `withDependents`, the enabled plugins that require it are
    /// disabled first (never uninstalled); after an uninstall, the
    /// `orphans` listed (plugins installed only as dependencies that
    /// nothing needs any more) are uninstalled too, with the same `keep`.
    /// Since protocol 10, feature [`plugins::feature::DEPENDENCIES`].
    RemovePlugin {
        plugin: String,
        #[serde(default)]
        uninstall: bool,
        #[serde(default, skip_serializing_if = "plugins::PluginRetention::is_default")]
        keep: plugins::PluginRetention,
        #[serde(default)]
        with_dependents: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        orphans: Vec<String>,
    },
    /// Runs one action of an enabled plugin in its sandboxed host. Since
    /// protocol 10.
    InvokePluginAction {
        plugin: String,
        action: String,
        #[serde(default)]
        params: BTreeMap<String, serde_json::Value>,
    },
    /// Every plugin installed here at some point, installed now or not.
    /// Since protocol 10.
    ListKnownPlugins,
    /// A plugin's settings: fields, saved and effective values. Since
    /// protocol 10.
    GetPluginSettings {
        plugin: String,
    },
    /// Saves settings values (merged into the saved ones; `null` resets a
    /// setting to its default) after validating them against the
    /// manifest. Since protocol 10.
    SetPluginSettings {
        plugin: String,
        values: BTreeMap<String, serde_json::Value>,
    },
    /// A plugin's credential slots and whether each has a secret (never
    /// the secrets). Since protocol 10.
    ListPluginCredentials {
        plugin: String,
    },
    /// Stores the secret of one credential slot. The answer never carries
    /// it. Since protocol 10.
    SetPluginCredential {
        plugin: String,
        key: String,
        secret: plugins::PluginSecret,
    },
    /// Deletes the secret of one credential slot. Since protocol 10.
    DeletePluginCredential {
        plugin: String,
        key: String,
    },
    /// The built-in modules moving to their first-party plugins. Since
    /// protocol 10.
    ListModuleMigrations,
    /// Approves and declines items a module migration waits for (grant
    /// keys of [`plugins::MigrationConsentItem::key`]). Once every item is
    /// approved the migration goes on; a declined item keeps the built-in
    /// until Retry. Since protocol 10.
    DecideModuleMigration {
        module: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        approve: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        decline: Vec<String>,
    },
    /// Runs a failed migration again (resetting its attempts), or asks
    /// again for what the user declined. Since protocol 10.
    RetryModuleMigration {
        module: String,
    },
    /// Live states of the keys of these actions of `profile` while this
    /// connection is open, replacing what it watched before (none: stop).
    /// Answered with [`Response::KeyStates`]; changes follow as
    /// [`ServerMessage::KeyStates`]. Since protocol 11.
    WatchKeyStates {
        profile: ProfileId,
        actions: Vec<ActionInstanceId>,
    },
    /// Consents to the exact origin an origin setting holds (G2): requests
    /// to it, and the secrets of the credential slots bound to it.
    /// `origin` must be what the setting holds now
    /// ([`plugins::PluginUserOrigin::origin`]); `private_network` is the
    /// separate consent to reach it on a private network, required for a
    /// private host and never assumed. Answers `pluginSettings`. Since
    /// protocol 10 (an older agent refuses it as an unknown request).
    #[serde(rename_all = "camelCase")]
    GrantPluginUserOrigin {
        plugin: String,
        setting: String,
        origin: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        private_network: bool,
    },
    /// Revokes the consent to an origin setting's origin; its next request
    /// is refused. Answers `pluginSettings`. Since protocol 10.
    RevokePluginUserOrigin {
        plugin: String,
        setting: String,
    },
    /// A plugin's connections and the connection types it declares (plugin
    /// API 1.14). Answers `pluginConnections`. Since protocol
    /// [`CONNECTIONS_PROTOCOL`].
    ListPluginConnections {
        plugin: String,
    },
    /// Makes the server of the old plugin `from` (`deckpilot.github`,
    /// `deckpilot.gitlab`) a Git Providers connection, and with `token`
    /// copies its saved token into it inside the agent (Git Providers
    /// design §11.2): the user's opt-in, item by item. Importing again
    /// changes nothing; the old plugin is never changed. Its time limit
    /// becomes Git Providers' setting for its legacy actions (refused with
    /// the reason `time-limit` when it cannot be kept). Answers
    /// `pluginConnection`. Since protocol [`CONNECTIONS_PROTOCOL`], with
    /// the [`plugins::feature::LEGACY_IMPORT`] feature.
    ImportPluginConnection {
        from: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        token: bool,
    },
    /// The git remotes of a project repository's folder on this computer,
    /// read by the agent with `git remote -v` (read-only, no network), with
    /// every URL's credentials removed: what "Link remote" suggests
    /// ([`connections::DetectedRemote`]). Answers `repositoryRemotes`.
    /// Since protocol [`CONNECTIONS_PROTOCOL`], with the
    /// [`plugins::feature::REPOSITORY_REMOTES`] feature.
    ListRepositoryRemotes {
        profile: ProfileId,
        project: ProjectId,
        repository: RepositoryId,
    },
    /// Creates a connection: the user's consent to exactly the server
    /// `url` names (the address they open in the browser; ignored for the
    /// cloud), and, only with `private_network`, to reach it on a private
    /// network. It reads until `allow_changes`. `secret`, the token, is
    /// stored with it and never sent back. Answers `pluginConnection`.
    /// Since protocol [`CONNECTIONS_PROTOCOL`].
    #[serde(rename_all = "camelCase")]
    CreatePluginConnection {
        plugin: String,
        connection_type: String,
        deployment: connections::ConnectionDeployment,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        display_name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_changes: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        private_network: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<plugins::PluginSecret>,
    },
    /// Stores (or replaces: reconnect) a connection's token; the id,
    /// consent and references stay, and it is untested again. Answers
    /// `pluginConnection`. Since protocol [`CONNECTIONS_PROTOCOL`].
    SetPluginConnectionSecret {
        plugin: String,
        connection: String,
        secret: plugins::PluginSecret,
    },
    /// Renames a connection, turns it off or on, lets it make changes or
    /// only read, or makes it the default of its type. The server cannot
    /// change: that is a new connection. Answers `pluginConnection`. Since
    /// protocol [`CONNECTIONS_PROTOCOL`].
    #[serde(rename_all = "camelCase")]
    UpdatePluginConnection {
        plugin: String,
        connection: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_changes: Option<bool>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        make_default: bool,
    },
    /// Tests a connection: the plugin checks the server and the token, and
    /// the state, account and capabilities it found are stored. Answers
    /// `pluginConnectionTested` once the plugin is done. Since protocol
    /// [`CONNECTIONS_PROTOCOL`].
    TestPluginConnection {
        plugin: String,
        connection: String,
    },
    /// Deletes a connection and its token. Saved actions that name it stay
    /// as they are and show it as removed. Answers `pluginConnections`.
    /// Since protocol [`CONNECTIONS_PROTOCOL`].
    RemovePluginConnection {
        plugin: String,
        connection: String,
    },
    /// Answers a plugin dialog this connection received
    /// ([`plugins::PluginEvent::DialogOpened`]). Only on a connection that
    /// announced [`plugin_dialogs::FEATURE`](crate::plugin_dialogs::FEATURE);
    /// `plugin` must be the dialog's plugin. The agent validates the
    /// answer against the dialog and refuses one that does not fit
    /// (`invalidRequest`; the dialog stays open); an answer to a dialog
    /// that is no longer open is refused with `notFound`. Answers `ok`.
    /// Since protocol 12.
    AnswerPluginDialog {
        dialog: String,
        plugin: String,
        answer: crate::plugin_dialogs::DialogAnswer,
    },
    /// The app's effective language as a BCP 47 tag (`en`, `pl`,
    /// `pl-PL`): the agent shows plugin texts, the texts it draws on keys
    /// and the tray in it, and tells plugins. Application-wide (the last
    /// one sent applies); sent by the app when it connects and when the
    /// language changes. Plugins whose texts changed are announced with
    /// `changed` plugin events. Answers `ok`. Since protocol 13.
    SetLocale {
        locale: String,
    },
    /// Presses `control` of the connected `device` as the user would
    /// (`kind`: single, double or long), through the agent's gesture
    /// engine and dispatch, on a lane of its own; only while the device
    /// shows `page` of `layout` in the active `profile`. A press that may
    /// change something outside DeckPilot runs only with `confirmed`;
    /// the settings that gate such actions still apply. Answers
    /// [`Response::SimulatedPress`]. Since protocol 14
    /// ([`crate::simulation`]).
    SimulatePress {
        device: DeviceId,
        profile: ProfileId,
        layout: LayoutId,
        page: PageId,
        control: ControlId,
        kind: crate::simulation::PressKind,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirmed: bool,
    },
    /// Installs again, from the application bundle, the bundled
    /// first-party `plugin` the user uninstalled (clearing their
    /// tombstone), or reinstalls it over a broken installed copy, verified
    /// against the pins compiled into the agent; answers
    /// [`Response::Plugin`]. Refused for a plugin this agent does not
    /// bundle or pin and for one that is installed and not broken.
    /// Since protocol 15, feature [`plugins::feature::RESTORE_BUNDLED`].
    RestoreBundledPlugin {
        plugin: String,
    },
    /// Every first-party plugin the application bundles, installed or
    /// not, with its lifecycle state and (when the bundled copy verifies)
    /// its catalog entry; answers [`Response::BundledPlugins`]. Since
    /// protocol 10, feature [`plugins::feature::BUNDLED_CATALOG`].
    ListBundledPlugins,
    /// The user's install of a bundled first-party `plugin` from the
    /// application bundle (any class, `migration` included), verified
    /// against the pins compiled into the agent; only the low-tier
    /// permissions are granted, the others wait for the user's consent.
    /// A plugin the user removed is restored (as
    /// [`Request::RestoreBundledPlugin`]). Answers [`Response::Plugin`].
    /// Since protocol 10, feature [`plugins::feature::BUNDLED_CATALOG`].
    InstallBundledPlugin {
        plugin: String,
    },
    /// Opens a live preview session on `device` for `layout` of the active
    /// `profile`, owned by this connection (it replaces this connection's
    /// previous session); its working layout starts as the saved one. With
    /// `navigation`, the device is first shown there (the editor resumes);
    /// without, it stays where it is. Answers
    /// [`Response::LivePreviewStarted`]. Since protocol 16
    /// ([`crate::live_preview`]).
    BeginLivePreview {
        device: DeviceId,
        profile: ProfileId,
        layout: LayoutId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        navigation: Option<crate::live_preview::EditorNavigation>,
    },
    /// One part of `revision` of the session's working layout; with
    /// `last`, the revision is applied. Revisions only go forward. Answers
    /// [`Response::LivePreviewApplied`]. Since protocol 16.
    ApplyLivePreview {
        session: u64,
        revision: u64,
        part: Box<crate::live_preview::LayoutPatch>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        last: bool,
    },
    /// Shows the device where the editor navigated; nothing runs. Answers
    /// [`Response::LivePreviewNavigated`]. Since protocol 16.
    NavigateLivePreview {
        session: u64,
        navigation: crate::live_preview::EditorNavigation,
    },
    /// Ends the session: the device shows the saved configuration again.
    /// Answers `ok`. Since protocol 16.
    EndLivePreview {
        session: u64,
    },
    /// What a simulated device shows: its frames (hashed) and navigation.
    /// Only accepted when the agent runs with mock devices. Answers
    /// [`Response::MockDevice`]. Since protocol 16.
    InspectMockDevice {
        device: DeviceId,
    },
    /// The references a key title may use in `context` that match
    /// `filter`: display-safe sources only, metadata only. Answers
    /// [`Response::Variables`]. Since protocol 17
    /// ([`crate::display_templates`]).
    ListDisplayVariables {
        context: Box<ResolutionContext>,
        #[serde(default)]
        filter: Box<CatalogFilter>,
    },
    /// What each template shows on a key in `context` (its profile, and its
    /// project or the profile's active one), in the order asked. Answers
    /// [`Response::DisplayTemplates`]. Since protocol 17.
    ResolveDisplayTemplates {
        context: Box<ResolutionContext>,
        templates: Vec<String>,
    },
    /// Calls as it is now ([`crate::calls`]). Answers
    /// [`Response::CallsStatus`]. Since protocol 19.
    GetCallsStatus,
    /// Turns the Calls overlay on or off for `device` (the per-device
    /// setting). Answers [`Response::CallsStatus`]. Since protocol 19.
    SetCallsOverlay {
        device: DeviceId,
        on: bool,
    },
    /// *Restore defaults* of `model`'s managed Calls layout: the user's
    /// version is kept first as a layout of their own named `copy_name`.
    /// Answers [`Response::CallsLayoutRestored`]. Since protocol 19.
    #[serde(rename_all = "camelCase")]
    RestoreCallsLayout {
        model: deckpilot_device::DeviceModelId,
        copy_name: String,
    },
    /// Sets the *Back to work* settings of `model`'s managed Calls layout
    /// (the parameters of its "Back to work" action; the layout counts as
    /// edited afterwards). Answers [`Response::CallsStatus`]. Since
    /// protocol 19.
    SetCallsBackToWork {
        model: deckpilot_device::DeviceModelId,
        back: crate::calls::BackToWork,
    },
    /// The Device Editor's preview of a call page of `device`'s managed
    /// Calls layout: fixed placeholder faces, no call, no provider. Only
    /// from a connection that declares itself a desktop client (a policy
    /// guard; the token is the access boundary); refused while locked or while a real call
    /// shows, which always wins. Ends with `endCallsPreview`, when the
    /// connection closes, on lock, a real call or the device's disconnect.
    /// Answers [`Response::Ok`]. Since protocol 19.
    PreviewCallsPage {
        device: DeviceId,
        page: crate::calls::CallsPageKind,
    },
    /// Ends this connection's preview on `device`. Answers
    /// [`Response::Ok`]. Since protocol 19.
    EndCallsPreview {
        device: DeviceId,
    },
    /// Starts a terminal session ([`crate::terminal`]). Answers
    /// [`Response::TerminalSession`]. Since protocol
    /// [`TERMINAL_PROTOCOL`].
    StartTerminal {
        start: Box<crate::terminal::TerminalStart>,
    },
    /// Every session the agent keeps. Answers
    /// [`Response::TerminalSessions`]. Since protocol
    /// [`TERMINAL_PROTOCOL`].
    ListTerminals,
    /// Sends this connection the session's output from its scrollback on,
    /// as `terminal` messages. Answers [`Response::TerminalAttached`].
    /// Since protocol [`TERMINAL_PROTOCOL`].
    AttachTerminal {
        session: u64,
    },
    /// Stops sending this connection the session's output. Answers
    /// [`Response::Ok`]. Since protocol [`TERMINAL_PROTOCOL`].
    DetachTerminal {
        session: u64,
    },
    /// Writes text to the session's program. Answers [`Response::Ok`].
    /// Since protocol [`TERMINAL_PROTOCOL`].
    TerminalInput {
        session: u64,
        data: String,
    },
    /// Writes a secret to the session's program, never to a log. Answers
    /// [`Response::Ok`]. Since protocol [`TERMINAL_PROTOCOL`].
    TerminalSecureInput {
        session: u64,
        data: crate::terminal::SecureText,
    },
    /// Answers [`Response::Ok`]. Since protocol [`TERMINAL_PROTOCOL`].
    ResizeTerminal {
        session: u64,
        size: crate::terminal::TerminalSize,
    },
    /// Ctrl+C. Answers [`Response::Ok`]. Since protocol
    /// [`TERMINAL_PROTOCOL`].
    InterruptTerminal {
        session: u64,
    },
    /// Stops the program and what it started. Answers [`Response::Ok`].
    /// Since protocol [`TERMINAL_PROTOCOL`].
    TerminateTerminal {
        session: u64,
    },
    /// Forgets an ended session and its scrollback. Answers
    /// [`Response::Ok`]. Since protocol [`TERMINAL_PROTOCOL`].
    CloseTerminal {
        session: u64,
    },
    /// Which file `program` is and whether the user allowed it. Answers
    /// [`Response::TerminalProgram`]. Since protocol [`TERMINAL_PROTOCOL`].
    ResolveTerminalProgram {
        program: String,
    },
    /// Every key effect profile: the built-in ones, then the user's, with
    /// where each is used. Answers [`Response::EffectProfiles`]. Since
    /// protocol [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    ListEffectProfiles,
    /// Creates (`expectedRevision` absent) or changes (the revision it was
    /// edited from) one of the user's effect profiles. Answers
    /// [`Response::EffectProfile`]. Since protocol
    /// [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    SaveEffectProfile {
        profile: Box<deckpilot_core::key_effects::EffectProfile>,
        #[serde(default)]
        expected_revision: Option<u32>,
    },
    /// Deletes one of the user's effect profiles that nothing uses.
    /// Answers [`Response::Ok`]. Since protocol
    /// [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    DeleteEffectProfile {
        id: deckpilot_core::key_effects::EffectProfileId,
    },
    /// Watches the effects on the keys of `page` of `layout` on `device`
    /// (replacing what the connection watched). Answered with
    /// [`Response::KeyEffects`]; changes follow as
    /// [`ServerMessage::KeyEffects`]. Since protocol
    /// [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    WatchKeyEffects {
        device: DeviceId,
        layout: LayoutId,
        page: PageId,
    },
}

impl Request {
    /// Checks constraints that the type system does not express.
    #[allow(clippy::too_many_lines)] // One arm per bounded request.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::SetBrightness { percent } if *percent > 100 => {
                Err(format!("brightness {percent} is outside 0-100"))
            }
            Self::SimulateInput { device, .. }
            | Self::SimulatePress { device, .. }
            | Self::BeginLivePreview { device, .. }
            | Self::InspectMockDevice { device }
                if device.serial.is_empty() =>
            {
                Err("device serial must not be empty".into())
            }
            Self::Unlock { key } | Self::UseSystemKey { key } if !key.is_well_formed() => {
                Err("malformed key".into())
            }
            Self::RequestWindow { window } if !is_window_id(window) => {
                Err(format!("invalid window identifier `{window}`"))
            }
            Self::ListExecutions {
                limit: Some(limit), ..
            } if *limit == 0 || *limit > MAX_EXECUTION_LIST => {
                Err(format!("limit must be between 1 and {MAX_EXECUTION_LIST}"))
            }
            Self::AnswerPluginDialog { dialog, plugin, .. } => check_answer_ids(dialog, plugin),
            Self::BeginLivePreview {
                navigation: Some(navigation),
                ..
            }
            | Self::NavigateLivePreview { navigation, .. } => {
                crate::live_preview::check_navigation(navigation)
            }
            Self::ApplyLivePreview { part, .. }
                if part.pages.len() > crate::live_preview::MAX_PAGES
                    || part
                        .header
                        .as_ref()
                        .is_some_and(|h| h.order.len() > crate::live_preview::MAX_PAGES) =>
            {
                Err(format!(
                    "a layout has at most {} pages",
                    crate::live_preview::MAX_PAGES
                ))
            }
            Self::StartTerminal { start } => start.validate(),
            Self::ResolveTerminalProgram { program }
                if program.trim().is_empty()
                    || program.len() > crate::terminal::MAX_TEXT
                    || program.contains('\0') =>
            {
                Err("the program must be 1 to 4096 bytes without NUL".into())
            }
            Self::TerminalInput { data, .. } if data.len() > crate::terminal::MAX_INPUT => Err(
                format!("at most {} bytes of input", crate::terminal::MAX_INPUT),
            ),
            Self::TerminalSecureInput { data, .. }
                if data.expose().len() > crate::terminal::MAX_INPUT =>
            {
                Err(format!(
                    "at most {} bytes of input",
                    crate::terminal::MAX_INPUT
                ))
            }
            Self::ResizeTerminal { size, .. } if !size.is_valid() => Err(format!(
                "the size must be 1 to {} columns and 1 to {} rows",
                crate::terminal::MAX_COLS,
                crate::terminal::MAX_ROWS
            )),
            Self::SetLocale { locale } if !is_locale_tag(locale) => {
                Err("locale must be a language tag such as `en`, `pl` or `pl-PL`".into())
            }
            Self::SaveEffectProfile { profile, .. } => {
                profile.validate().map_err(|error| error.to_string())
            }
            Self::WatchKeyStates { actions, .. } if actions.len() > MAX_WATCHED_KEYS => Err(
                format!("at most {MAX_WATCHED_KEYS} keys can be watched at once"),
            ),
            Self::ResolveDisplayTemplates { templates, .. } => {
                crate::display_templates::check_templates(templates)
            }
            Self::RestoreCallsLayout { copy_name, .. }
                if !crate::calls::valid_copy_name(copy_name) =>
            {
                Err(format!(
                    "the copy's name is 1 to {} characters, without control characters",
                    crate::calls::MAX_COPY_NAME
                ))
            }
            Self::SetCallsBackToWork { back, .. } if back.validate().is_err() => back.validate(),
            Self::PreviewCallsPage { device, .. } | Self::EndCallsPreview { device }
                if device.serial.is_empty() || device.serial.len() > crate::calls::MAX_SERIAL =>
            {
                Err(format!(
                    "device serial must be 1 to {} bytes",
                    crate::calls::MAX_SERIAL
                ))
            }
            Self::SetCallsOverlay { device, .. }
                if device.serial.is_empty() || device.serial.len() > crate::calls::MAX_SERIAL =>
            {
                Err(format!(
                    "device serial must be 1 to {} bytes",
                    crate::calls::MAX_SERIAL
                ))
            }
            Self::PreviewReferences { items, .. } if items.len() > MAX_PREVIEW_ITEMS => Err(
                format!("at most {MAX_PREVIEW_ITEMS} references can be previewed at once"),
            ),
            Self::ListWorkSessions { limit, .. }
                if *limit == 0 || *limit > MAX_WORK_SESSION_LIST =>
            {
                Err(format!(
                    "limit must be between 1 and {MAX_WORK_SESSION_LIST}"
                ))
            }
            Self::GetPlugin { plugin }
            | Self::GetPluginPaged { plugin }
            | Self::DisablePlugin { plugin }
            | Self::DeclinePluginUpdate { plugin }
            | Self::RollbackPlugin { plugin }
            | Self::UninstallPlugin { plugin, .. }
            | Self::RestoreBundledPlugin { plugin }
            | Self::InstallBundledPlugin { plugin }
            | Self::GetPluginSettings { plugin }
            | Self::ListPluginCredentials { plugin } => plugins::check_text("plugin", plugin),
            Self::SetPluginSettings { .. }
            | Self::GetPluginActions { .. }
            | Self::GetPluginIcon { .. }
            | Self::GetRegistryListing { .. }
            | Self::GetRegistryMedia { .. }
            | Self::SetPluginCredential { .. }
            | Self::DeletePluginCredential { .. }
            | Self::RetryModuleMigration { .. }
            | Self::DecideModuleMigration { .. }
            | Self::GrantPluginUserOrigin { .. }
            | Self::RevokePluginUserOrigin { .. }
            | Self::PlanPluginInstall { .. }
            | Self::InstallPluginPlan { .. }
            | Self::PlanPluginRemoval { .. }
            | Self::RemovePlugin { .. } => plugins::check_request(self),
            Self::ListPluginConnections { .. }
            | Self::CreatePluginConnection { .. }
            | Self::SetPluginConnectionSecret { .. }
            | Self::UpdatePluginConnection { .. }
            | Self::TestPluginConnection { .. }
            | Self::RemovePluginConnection { .. } => connections::check_request(self),
            Self::ImportPluginConnection { from, .. } => plugins::check_text("from", from),
            Self::InstallPlugin { source, consent } => {
                source.check()?;
                plugins::check_consent(consent)
            }
            Self::EnablePlugin { plugin, consent }
            | Self::ApprovePluginUpdate { plugin, consent }
            | Self::GrantPluginPermissions {
                plugin,
                permissions: consent,
            } => {
                plugins::check_text("plugin", plugin)?;
                plugins::check_consent(consent)
            }
            Self::RevokePluginPermission { plugin, permission } => {
                plugins::check_text("plugin", plugin)?;
                plugins::check_text("permission", permission)
            }
            Self::UpdatePlugin {
                plugin,
                version,
                consent,
            } => {
                plugins::check_text("plugin", plugin)?;
                if let Some(version) = version {
                    plugins::check_text("version", version)?;
                }
                plugins::check_consent(consent)
            }
            Self::InvokePluginAction {
                plugin,
                action,
                params,
            } => {
                plugins::check_text("plugin", plugin)?;
                plugins::check_text("action", action)?;
                if params.len() > plugins::MAX_ACTION_PARAMS {
                    return Err(format!(
                        "an action takes at most {} parameters",
                        plugins::MAX_ACTION_PARAMS
                    ));
                }
                params
                    .keys()
                    .try_for_each(|key| plugins::check_text("parameter", key))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    InvalidRequest,
    Unauthorized,
    UnsupportedProtocol,
    NotFound,
    Unsupported,
    Failed,
    /// The database is locked; unlock it first. Since protocol 4.
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
#[serde(rename_all = "camelCase")]
pub struct IpcError {
    pub code: ErrorCode,
    pub message: String,
    /// A stable, machine-readable reason (plugin errors use
    /// [`plugins::reason`]). Since protocol 10; absent from older agents
    /// and ignored by older clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl IpcError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            reason: None,
        }
    }

    /// The error with a machine-readable `reason`.
    #[must_use]
    pub fn with_reason(mut self, reason: &str) -> Self {
        self.reason = Some(reason.to_owned());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ServerMessage {
    Welcome {
        /// The newest protocol the agent speaks. The connection uses the
        /// lower of this and the client's (see [`negotiate`]).
        protocol: u32,
        agent_version: String,
        /// What the connection can do. Since protocol 6; derived from the
        /// protocol for older agents.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<Capability>,
    },
    Response {
        id: u64,
        response: Response,
    },
    Error {
        id: Option<u64>,
        error: IpcError,
    },
    Event {
        event: AgentEvent,
    },
    /// A plugin operation's progress or a plugin's new state, after
    /// `subscribePluginEvents`. Since protocol 10.
    PluginEvent {
        event: plugins::PluginEvent,
    },
    /// Live states of watched keys that changed, after `watchKeyStates`
    /// on this connection. Since protocol 11.
    KeyStates {
        states: Vec<KeyStateEntry>,
    },
    /// The live preview session of this connection: the device navigated
    /// by itself, or the session ended. Since protocol 16.
    LivePreview {
        event: crate::live_preview::LivePreviewEvent,
    },
    /// Output and the end of a terminal session this connection attached
    /// to. Since protocol [`TERMINAL_PROTOCOL`].
    Terminal {
        message: crate::terminal::TerminalMessage,
    },
    /// The effects on the keys of the watched page now, after
    /// `watchKeyEffects` on this connection: the whole list, each time it
    /// changes. Since protocol [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    KeyEffects {
        device: DeviceId,
        layout: LayoutId,
        page: PageId,
        effects: Vec<crate::key_effects::KeyEffectEntry>,
    },
}

/// What the key of a watched action shows now (see
/// [`Request::WatchKeyStates`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyStateEntry {
    pub action: ActionInstanceId,
    pub snapshot: deckpilot_core::StateSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Response {
    Status {
        status: Box<AgentStatus>,
    },
    Devices {
        devices: Vec<DeviceInfo>,
    },
    Profiles {
        profiles: Vec<ProfileInfo>,
        active: Option<ProfileId>,
    },
    ActiveProfile {
        profile: Option<ProfileInfo>,
    },
    ActiveProject {
        project: Option<Project>,
    },
    ActionResult {
        result: ActionResult,
    },
    WorkflowReport {
        report: WorkflowReport,
    },
    /// Answer to `getLastWorkflowReport`. Since protocol 4.
    LastWorkflow {
        report: Option<WorkflowReport>,
    },
    /// Answer to `startWorkflow`. Since protocol 5.
    ExecutionStarted {
        execution: ExecutionSummary,
    },
    /// Answer to `listExecutions`. Since protocol 5.
    Executions {
        executions: Vec<ExecutionSummary>,
    },
    /// Answer to `getExecution`. Since protocol 5.
    Execution {
        execution: Box<ExecutionRecord>,
    },
    /// Answer to `listPendingInteractions`. Since protocol 24.
    PendingInteractions {
        runs: Vec<crate::interactions::PendingRun>,
    },
    /// Answer to `answerInteraction` and `setChecklistItem`: the run as it
    /// is now, `None` when it no longer waits (it continued). Since
    /// protocol 24.
    PendingRun {
        run: Option<Box<crate::interactions::PendingRun>>,
    },
    /// Answer to `listWorkflowRevisions` and to the requests that change
    /// revisions. Since protocol 26.
    WorkflowRevisions {
        revisions: Vec<crate::workflows::WorkflowRevisionInfo>,
    },
    /// Answer to `getWorkflowRevision`. Since protocol 26.
    WorkflowRevision {
        info: crate::workflows::WorkflowRevisionInfo,
        workflow: Box<deckpilot_core::Workflow>,
    },
    /// Answer to `getRunTranscript`. Since protocol 26.
    RunTranscript {
        entries: Vec<crate::workflows::TranscriptEntry>,
    },
    /// Answer to `exportWorkflowFile`: the file's JSON. Since protocol 26.
    WorkflowFile {
        file: serde_json::Value,
    },
    /// Answer to `importWorkflowFile`. Since protocol 26.
    WorkflowImported {
        import: Box<crate::workflows::WorkflowFileImport>,
    },
    /// Answer to `getDatabaseKey`. Since protocol 4.
    DatabaseKey {
        key: KeyMaterial,
    },
    Autostart {
        enabled: bool,
    },
    /// Answer to `listVariables`. Since protocol 7.
    Variables {
        entries: Vec<CatalogEntry>,
    },
    /// Answer to `previewReferences`, in the order asked. Since protocol 7.
    ReferencePreviews {
        previews: Vec<ReferencePreview>,
    },
    /// Answer to `resolveDisplayTemplates`, in the order asked. Since
    /// protocol 17.
    DisplayTemplates {
        texts: Vec<crate::display_templates::ResolvedDisplayTemplate>,
    },
    /// Answer to `getCallsStatus` and `setCallsOverlay`. Since protocol 19.
    CallsStatus {
        status: Box<crate::calls::CallsStatus>,
    },
    /// Answer to `restoreCallsLayout`: the id of the kept copy of the
    /// user's version (`None`: it was unedited, nothing to keep). Since
    /// protocol 19.
    CallsLayoutRestored {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        copy: Option<String>,
    },
    /// Answer to `getWorkSession` and `clearWorkSessionNotices`. Since
    /// protocol 8.
    WorkSession {
        snapshot: Box<WorkSessionSnapshot>,
    },
    /// Answer to `listWorkSessions`. Since protocol 8.
    WorkSessions {
        entries: Vec<WorkSessionSummary>,
    },
    /// Answer to `resolveWorkSessionReview`: the session afterwards. Since
    /// protocol 8.
    WorkSessionEntry {
        entry: Box<WorkSessionSummary>,
    },
    /// Answer to `getWorkSessionSettings` and `saveWorkSessionSettings`.
    /// Since protocol 8.
    WorkSessionSettings {
        settings: Box<WorkSessionSettings>,
    },
    /// Answer to `watchKeyStates`. `live`: the profile is the active one,
    /// whose keys have live states; `states`: the watched actions whose
    /// keys have one, as they are now (others show no live state). Since
    /// protocol 11.
    KeyStates {
        live: bool,
        states: Vec<KeyStateEntry>,
    },
    /// Answer to `getPluginRuntime`. Since protocol 10.
    PluginRuntime {
        status: Box<plugins::PluginRuntimeStatus>,
    },
    /// Answer to `listPlugins`. Since protocol 10.
    Plugins {
        plugins: Vec<plugins::PluginSummary>,
    },
    /// One installed plugin after `getPlugin` and every plugin change.
    /// Since protocol 10.
    Plugin {
        plugin: Box<plugins::PluginDetails>,
    },
    /// Answer to `getPluginActions`: the actions from index `from` on that
    /// fit, of the plugin's active `version`, which has `total` actions;
    /// `next` is the index to ask for next, absent after the last action.
    /// Since protocol 10.
    PluginActions {
        plugin: String,
        version: String,
        total: u32,
        actions: Vec<plugins::PluginActionEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<u32>,
    },
    /// Answer to `getPluginIcon`: absent when the plugin has no icon the
    /// app may show (missing, not a PNG, larger than
    /// [`plugins::MAX_ICON_BYTES`] or not matching its integrity record).
    /// Since protocol 10.
    PluginIcon {
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<plugins::PluginIconChunk>,
    },
    /// Answer to `listAvailablePlugins`. Since protocol 10.
    AvailablePlugins {
        registry: plugins::RegistryStatus,
        plugins: Vec<plugins::AvailablePlugin>,
    },
    /// Answer to `getStorefront`: absent when there is none to show (none
    /// published, refused, or not verified yet). Since protocol 10, feature
    /// [`plugins::feature::STOREFRONT`].
    Storefront {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        storefront: Option<Box<plugins::StorefrontView>>,
    },
    /// Answer to `getRegistryListing`: absent when the plugin has no
    /// verified listing. Since protocol 10, feature
    /// [`plugins::feature::STOREFRONT`].
    RegistryListing {
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listing: Option<Box<plugins::ListingView>>,
    },
    /// Answer to `getRegistryMedia`. Since protocol 10, feature
    /// [`plugins::feature::STOREFRONT`].
    RegistryMediaChunk {
        chunk: plugins::MediaChunk,
    },
    /// Answer to `updatePlugin` and `approvePluginUpdate`. Since protocol
    /// 10.
    PluginUpdate {
        plugin: String,
        outcome: plugins::PluginUpdateOutcome,
    },
    /// Answer to `planPluginInstall`. Since protocol 10, feature
    /// [`plugins::feature::DEPENDENCIES`].
    PluginInstallPlan {
        plan: Box<plugins::PluginInstallPlan>,
    },
    /// Answer to `planPluginRemoval`. Since protocol 10, feature
    /// [`plugins::feature::DEPENDENCIES`].
    PluginRemovalPlan {
        plan: Box<plugins::PluginRemovalPlan>,
    },
    /// Answer to `invokePluginAction`. Since protocol 10.
    PluginActionResult {
        outcome: plugins::PluginActionOutcome,
    },
    /// Answer to `listKnownPlugins`. Since protocol 10.
    KnownPlugins {
        plugins: Vec<plugins::KnownPlugin>,
    },
    /// Answer to `listBundledPlugins`. Since protocol 10, feature
    /// [`plugins::feature::BUNDLED_CATALOG`].
    BundledPlugins {
        plugins: Vec<plugins::BundledPlugin>,
    },
    /// Answer to `getPluginSettings` and `setPluginSettings`. Since
    /// protocol 10.
    PluginSettings {
        settings: Box<plugins::PluginSettings>,
    },
    /// Answer to `listPluginCredentials`, `setPluginCredential` and
    /// `deletePluginCredential`: the slots, never a secret. Since protocol
    /// 10.
    PluginCredentials {
        plugin: String,
        credentials: Vec<plugins::PluginCredentialSlot>,
    },
    /// Answer to `listPluginConnections` and `removePluginConnection`.
    /// Never a secret. Since protocol [`CONNECTIONS_PROTOCOL`].
    PluginConnections {
        connections: Box<connections::PluginConnections>,
    },
    /// Answer to `listRepositoryRemotes`: at most
    /// [`connections::MAX_DETECTED_REMOTES`], without credentials. Since
    /// protocol [`CONNECTIONS_PROTOCOL`].
    RepositoryRemotes {
        remotes: Vec<connections::DetectedRemote>,
    },
    /// Answer to `createPluginConnection`, `setPluginConnectionSecret` and
    /// `updatePluginConnection`. Since protocol [`CONNECTIONS_PROTOCOL`].
    PluginConnection {
        plugin: String,
        connection: Box<connections::PluginConnection>,
    },
    /// Answer to `testPluginConnection`: the connection as it stands after
    /// the test, and what the test found. Since protocol
    /// [`CONNECTIONS_PROTOCOL`].
    PluginConnectionTested {
        plugin: String,
        connection: Box<connections::PluginConnection>,
        outcome: connections::ConnectionTestOutcome,
    },
    /// Answer to `listModuleMigrations`. Since protocol 10.
    ModuleMigrations {
        migrations: Vec<plugins::ModuleMigrationInfo>,
    },
    /// Answer to `decideModuleMigration` and `retryModuleMigration`: the
    /// migration as it stands after the decision. Since protocol 10.
    ModuleMigration {
        migration: Box<plugins::ModuleMigrationInfo>,
    },
    /// Answer to `simulatePress`. Since protocol 14.
    SimulatedPress {
        outcome: crate::simulation::SimulationOutcome,
    },
    /// Answer to `beginLivePreview`: the session and what the device shows
    /// now. Since protocol 16.
    LivePreviewStarted {
        session: u64,
        navigation: crate::live_preview::DeviceNavigation,
    },
    /// Answer to `applyLivePreview`: `applied` once the revision's last
    /// part arrived and it is shown. Since protocol 16.
    LivePreviewApplied {
        session: u64,
        revision: u64,
        applied: bool,
    },
    /// Answer to `navigateLivePreview`: what the device shows now. Since
    /// protocol 16.
    LivePreviewNavigated {
        session: u64,
        navigation: crate::live_preview::DeviceNavigation,
    },
    /// Answer to `inspectMockDevice`. Since protocol 16.
    MockDevice {
        inspection: Box<crate::live_preview::MockDeviceInspection>,
    },
    /// Answer to `startTerminal`. Since protocol [`TERMINAL_PROTOCOL`].
    TerminalSession {
        session: Box<crate::terminal::TerminalSession>,
    },
    /// Answer to `listTerminals`, oldest first. Since protocol
    /// [`TERMINAL_PROTOCOL`].
    TerminalSessions {
        sessions: Vec<crate::terminal::TerminalSession>,
    },
    /// Answer to `attachTerminal`: the session, and the output it still
    /// keeps (`start`, bytes since it started) up to `end`. The output
    /// from `start` follows as `terminal` messages. Since protocol
    /// [`TERMINAL_PROTOCOL`].
    TerminalAttached {
        session: Box<crate::terminal::TerminalSession>,
        start: u64,
        end: u64,
    },
    /// Answer to `resolveTerminalProgram`. Since protocol
    /// [`TERMINAL_PROTOCOL`].
    TerminalProgram {
        program: crate::terminal::TerminalProgram,
    },
    /// Answer to `listEffectProfiles`. Since protocol
    /// [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    EffectProfiles {
        profiles: Vec<deckpilot_core::key_effects::EffectProfileEntry>,
    },
    /// Answer to `saveEffectProfile`: the profile as stored. Since
    /// protocol [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    EffectProfile {
        profile: Box<deckpilot_core::key_effects::EffectProfileEntry>,
    },
    /// Answer to `watchKeyEffects`: the effects on the watched keys now.
    /// Since protocol [`crate::key_effects::KEY_EFFECTS_PROTOCOL`].
    KeyEffects {
        effects: Vec<crate::key_effects::KeyEffectEntry>,
    },
    Ok,
}

/// A run summary as a client before protocol 26 knows it: no revision,
/// business state, test flag or terminal sessions, the trigger `test` as
/// `other`.
fn summary_without_decisions(summary: &mut ExecutionSummary) {
    summary.revision = None;
    summary.business_state = None;
    summary.test = false;
    summary.terminal_sessions.clear();
    if summary.trigger == deckpilot_core::ExecutionTrigger::Test {
        summary.trigger = deckpilot_core::ExecutionTrigger::Other;
    }
}

impl Response {
    /// The response as a client speaking `protocol` understands it: effects
    /// it does not know are removed from action results (`cycleProject`
    /// before protocol 7), and catalogs and previews lose what came with the
    /// variable registry (before protocol 9).
    #[must_use]
    pub fn for_protocol(mut self, protocol: u32) -> Self {
        if protocol < TRIGGER_CONTEXT_PROTOCOL {
            self = self.without_newer_references(protocol);
        }
        if protocol < crate::work_session::WORK_SESSION_CONFIRMATION_PROTOCOL {
            self = self.without_confirmation_window();
        }
        if protocol < crate::workflows::WORKFLOW_DECISIONS_PROTOCOL {
            self = self.without_decisions();
        }
        if protocol < crate::interactions::INTERACTIVE_WORKFLOWS_PROTOCOL {
            match &mut self {
                Self::ExecutionStarted { execution } => {
                    execution.state = without_waiting(execution.state);
                }
                Self::Executions { executions } => {
                    for execution in executions {
                        execution.state = without_waiting(execution.state);
                    }
                }
                Self::Execution { execution } => {
                    execution.summary.state = without_waiting(execution.summary.state);
                }
                _ => {}
            }
        }
        if protocol < TRAY_STATUS_PROTOCOL
            && let Self::Status { status } = &mut self
        {
            status.tray = None;
        }
        if protocol < DEVICE_STATES_PROTOCOL {
            self = self.without_device_states();
        }
        if protocol < deckpilot_core::variables::PROJECT_VARIABLES_PROTOCOL {
            // A project's own values of project variables (`argv` among
            // them) are not part of what an older client knows.
            match &mut self {
                Self::ActiveProject {
                    project: Some(project),
                } => project.variables.clear(),
                Self::Status { status } => status.without_project_variables(),
                _ => {}
            }
            // Every step down from here is protocol-aware: `argv` and the
            // project variable reasons (25), structured values (18).
            self = self.without_structured(protocol);
        }
        if protocol < 10 {
            self = self.without_plugins();
        }
        if protocol < 9 {
            self = self.without_registry();
        }
        if protocol >= 7 {
            return self;
        }
        let strip = |result: &mut ActionResult| {
            result
                .effects
                .retain(|effect| matches!(effect, ContextEffect::SelectProject { .. }));
        };
        match &mut self {
            Self::ActionResult { result } => strip(result),
            Self::WorkflowReport { report }
            | Self::LastWorkflow {
                report: Some(report),
            } => report
                .steps
                .iter_mut()
                .for_each(|step| strip(&mut step.result)),
            _ => {}
        }
        self
    }

    /// No reference a client before protocol 28 cannot parse: catalogs
    /// leave out the `workflow.trigger.…` variables (protocol 28) and,
    /// before protocol 26, `workflow.state` and `workflow.revision`; a
    /// preview of such a reference (or, before 26, of a
    /// `workflow.vars.<key>` spelling) is `invalid`, as that client's own
    /// agent answered it; `noTriggerKey` is `noValue`.
    fn without_newer_references(self, protocol: u32) -> Self {
        use deckpilot_core::variables::{UnresolvedReason, VariableRef};
        let newer = |reference: &VariableRef| matches!(reference, VariableRef::System(variable) if variable.since_protocol() > protocol);
        match self {
            Self::Variables { entries } => Self::Variables {
                entries: entries
                    .into_iter()
                    .filter(|entry| !newer(&entry.reference))
                    .collect(),
            },
            Self::ReferencePreviews { previews } => Self::ReferencePreviews {
                previews: previews
                    .into_iter()
                    .map(|preview| {
                        if VariableRef::parse(&preview.reference).is_ok_and(|r| newer(&r))
                            || (protocol < crate::workflows::WORKFLOW_DECISIONS_PROTOCOL
                                && is_workflow_variable_alias(&preview.reference))
                        {
                            ReferencePreview {
                                status: ReferenceStatus::Invalid {
                                    message: deckpilot_core::variables::ExpressionError::Invalid(
                                        preview.reference.trim().to_owned(),
                                    )
                                    .to_string(),
                                },
                                ..preview
                            }
                        } else {
                            ReferencePreview {
                                status: preview.status.for_protocol(protocol),
                                ..preview
                            }
                        }
                    })
                    .collect(),
            },
            Self::DisplayTemplates { mut texts } => {
                for text in &mut texts {
                    for unresolved in &mut text.display.unresolved {
                        if let UnresolvedReason::Missing { missing } = &mut unresolved.reason {
                            *missing = missing.for_protocol(protocol);
                        }
                    }
                }
                Self::DisplayTemplates { texts }
            }
            other => other,
        }
    }

    /// The work session answers as a client before protocol 27 knows them:
    /// without the settings and snapshot fields of the confirmation window.
    fn without_confirmation_window(self) -> Self {
        match self {
            Self::WorkSession { snapshot } => Self::WorkSession {
                snapshot: Box::new(snapshot.without_confirmation_window()),
            },
            Self::WorkSessionSettings { mut settings } => {
                settings.without_confirmation_settings();
                Self::WorkSessionSettings { settings }
            }
            other => other,
        }
    }

    /// The response as a client before protocol 26 knows it: paused runs
    /// without the interactions it cannot show (`unsupported`), the
    /// trigger `test` as `other`, and no revision, business state or test
    /// flag in run summaries.
    fn without_decisions(mut self) -> Self {
        let summary = summary_without_decisions;
        match &mut self {
            Self::PendingInteractions { runs } => {
                for run in runs {
                    run.without_decisions();
                }
            }
            Self::PendingRun { run: Some(run) } => run.without_decisions(),
            Self::ExecutionStarted { execution } => summary(execution),
            Self::Executions { executions } => executions.iter_mut().for_each(summary),
            Self::Execution { execution } => summary(&mut execution.summary),
            _ => {}
        }
        self
    }

    /// The device list as a client before protocol 21 knew it: devices
    /// that were never opened are left out, and so is `availability`.
    fn without_device_states(self) -> Self {
        match self {
            Self::Status { mut status } => {
                status.devices = without_device_states(status.devices);
                Self::Status { status }
            }
            Self::Devices { devices } => Self::Devices {
                devices: without_device_states(devices),
            },
            other => other,
        }
    }

    /// Nothing a client before protocol 10 cannot explain: catalog entries
    /// owned by a plugin module (`<publisher>.<name>`) are removed, so an
    /// older app never offers what belongs to a plugin (design §2.3 item
    /// 7). Plugin answers never reach such a client: their requests have
    /// `since_protocol` 10. Instances already in profiles are untouched and
    /// show as unavailable there.
    fn without_plugins(self) -> Self {
        let plugin_owned = |entry: &CatalogEntry| {
            entry
                .module
                .as_ref()
                .is_some_and(deckpilot_core::ModuleId::is_plugin)
                || entry
                    .owner
                    .as_ref()
                    .and_then(deckpilot_core::variables::VariableOwner::module)
                    .is_some_and(deckpilot_core::ModuleId::is_plugin)
        };
        match self {
            Self::Variables { entries } => Self::Variables {
                entries: entries.into_iter().filter(|e| !plugin_owned(e)).collect(),
            },
            // A plugin variable (`plugins.<publisher>.<name>.…`) is not a
            // reference for such a client, exactly as before protocol 10.
            Self::ReferencePreviews { previews } => Self::ReferencePreviews {
                previews: previews
                    .into_iter()
                    .map(|preview| {
                        if is_plugin_reference(&preview.reference) {
                            ReferencePreview {
                                status: ReferenceStatus::Invalid {
                                    message: deckpilot_core::variables::ExpressionError::Invalid(
                                        preview.reference.clone(),
                                    )
                                    .to_string(),
                                },
                                ..preview
                            }
                        } else {
                            preview
                        }
                    })
                    .collect(),
            },
            other => other,
        }
    }

    /// Nothing of structured variables (protocol 18) for an older client:
    /// structured types as `json` without members, no member entries,
    /// structured previews as redacted JSON, and the nearest older reasons
    /// where a reference is missing or unresolved on a key.
    fn without_structured(self, protocol: u32) -> Self {
        use deckpilot_core::variables::UnresolvedReason;
        match self {
            Self::Variables { entries } => Self::Variables {
                entries: entries
                    .into_iter()
                    .filter_map(|entry| entry.for_protocol(protocol))
                    .collect(),
            },
            Self::ReferencePreviews { previews } => Self::ReferencePreviews {
                previews: previews
                    .into_iter()
                    .map(|preview| ReferencePreview {
                        status: preview.status.for_protocol(protocol),
                        ..preview
                    })
                    .collect(),
            },
            Self::DisplayTemplates { mut texts } => {
                for text in &mut texts {
                    for unresolved in &mut text.display.unresolved {
                        unresolved.reason = match unresolved.reason.clone() {
                            UnresolvedReason::Missing { missing } => UnresolvedReason::Missing {
                                missing: missing.for_protocol(protocol),
                            },
                            UnresolvedReason::NotText { found } => UnresolvedReason::NotText {
                                found: found.for_protocol(protocol),
                            },
                            other => other,
                        };
                    }
                }
                Self::DisplayTemplates { texts }
            }
            other => other,
        }
    }

    /// Catalogs without module roots and registry metadata, previews with
    /// `permissionDenied` for `unavailable`, as protocol 8 had them.
    fn without_registry(self) -> Self {
        match self {
            Self::Variables { entries } => Self::Variables {
                entries: entries
                    .into_iter()
                    .filter_map(CatalogEntry::for_protocol_8)
                    .collect(),
            },
            Self::ReferencePreviews { previews } => Self::ReferencePreviews {
                previews: previews
                    .into_iter()
                    .map(|preview| match preview.status {
                        ReferenceStatus::Unavailable { .. } => ReferencePreview {
                            status: ReferenceStatus::PermissionDenied,
                            ..preview
                        },
                        _ => preview,
                    })
                    .collect(),
            },
            other => other,
        }
    }
}

/// Why the agent stops, as [`AgentEvent::ShuttingDown`] reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShutdownReason {
    /// The user quit DeckPilot completely (the tray's "Quit DeckPilot"):
    /// open configuration apps close too.
    Quit,
    /// Stopping so that an update can be installed (`prepareForUpdate`).
    Update,
    /// A client asked (`shutdown`), e.g. to restart the agent.
    Requested,
    /// The process was asked to terminate (a signal, the service manager,
    /// logging out).
    Signal,
    /// A reason added by a newer agent.
    #[serde(other)]
    Other,
}

impl ShutdownReason {
    /// Whether a configuration app closes when the agent stops for this
    /// reason. Otherwise it stays open and reconnects once the agent is
    /// back (a restart, an update) or offers to start it.
    pub fn closes_apps(reason: Option<Self>) -> bool {
        reason == Some(Self::Quit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AgentEvent {
    /// Sent after every change of the runtime state.
    State {
        status: Box<AgentStatus>,
    },
    /// An action finished. The result message is not included because it may
    /// contain machine-specific details.
    ActionCompleted {
        action: ActionInstanceId,
        name: String,
        status: ActionStatus,
    },
    ShowWindow,
    /// The agent is stopping. `reason` says why; agents before DeckPilot
    /// 0.6 send none, and clients that do not know the field ignore it, so
    /// it needs no new protocol. Only [`ShutdownReason::Quit`] asks the
    /// configuration app to close as well.
    ShuttingDown {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<ShutdownReason>,
    },
    /// Asks the configuration app to open a native window by its catalog
    /// identifier (e.g. `security.unlock`). Only the identifier is sent; the
    /// app decides whether the window exists and may open. Since protocol 4.
    OpenWindow {
        window: String,
    },
    /// A workflow started. Since protocol 5.
    ExecutionStarted {
        execution: ExecutionSummary,
    },
    /// A node of a running workflow started or finished, or is retried.
    /// `completed` of `total` nodes are resolved. Since protocol 5.
    ExecutionProgress {
        execution: ExecutionId,
        event: ExecutionEvent,
        completed: u32,
        total: u32,
    },
    /// A workflow finished, failed, was cancelled or interrupted. Since
    /// protocol 5.
    ExecutionFinished {
        execution: ExecutionSummary,
    },
    /// An action asked to show a notification; the app shows it in its
    /// status bar. Since protocol 6.
    Notification {
        notification: deckpilot_core::notify::Notification,
    },
    /// The application's active project of `profile` changed (a key, a
    /// request, a workflow with application scope, a reload). Since
    /// protocol 7.
    ProjectChanged {
        profile: ProfileId,
        project: Option<ProjectId>,
        source: ProjectSource,
        /// The plugin whose `project.select` or `project.cycle` made the
        /// change (plugin API 1.9, X6); absent for every other change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
    },
    /// Another profile became active. Since protocol 7.
    ProfileChanged {
        profile: ProfileId,
    },
    /// Definitions or values of these shared variables changed. Keys only,
    /// never values. Also names the `system.work.session.…` paths whose
    /// value changed with a work session transition. Since protocol 7.
    SharedVariablesChanged {
        keys: Vec<String>,
    },
    /// This computer's resource bindings changed. Since protocol 7.
    ResourceBindingsChanged,
    /// A device connected or disconnected. Since protocol 7.
    DeviceContextChanged {
        device: Option<DeviceId>,
    },
    /// A run started or finished with this project in its own context.
    /// Since protocol 7.
    ExecutionContextChanged {
        execution: ExecutionId,
        project: Option<ProjectId>,
    },
    /// The work session changed: its state, verification, approval,
    /// notices, or its counted time after a decided gap. Elapsed time is
    /// drawn from `elapsedMs` at `asOfMs`, so the agent does not send one
    /// per tick. Since protocol 8.
    WorkSessionChanged {
        snapshot: Box<WorkSessionSnapshot>,
    },
    /// Calls changed: the call's state, a device's overlay, a managed
    /// layout. Since protocol 19.
    CallsChanged {
        status: Box<crate::calls::CallsStatus>,
    },
    /// A terminal session started, ended, was renamed or closed: every
    /// session the agent keeps, oldest first. Since protocol
    /// [`TERMINAL_PROTOCOL`].
    TerminalsChanged {
        sessions: Vec<crate::terminal::TerminalSession>,
    },
    /// The paused runs of the active profile changed: one paused,
    /// continued, ended, or a checklist item was ticked. Ids only; the
    /// app reads them with `listPendingInteractions`. Desktop clients
    /// only. Since protocol 24.
    PendingInteractionsChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution: Option<ExecutionId>,
    },
}

impl Request {
    /// The first protocol that has this request. Clients do not send it on
    /// a connection with an older protocol, and the agent refuses it there.
    #[allow(clippy::too_many_lines)] // One arm per request, exhaustive on purpose.
    pub fn since_protocol(&self) -> u32 {
        match self {
            Self::StartWorkflow { .. }
            | Self::CancelExecution { .. }
            | Self::ListExecutions { .. }
            | Self::GetExecution { .. }
            | Self::ClearExecutionHistory { .. } => 5,
            Self::Unlock { .. }
            | Self::Lock
            | Self::SystemUnlock
            | Self::UseSystemKey { .. }
            | Self::GetDatabaseKey
            | Self::RequestWindow { .. }
            | Self::GetLastWorkflowReport => 4,
            Self::ListVariables { .. } | Self::PreviewReferences { .. } => 7,
            // A setting of protocol 27 is never sent to, or taken from, an
            // older peer: it would be dropped silently.
            Self::SaveWorkSessionSettings { settings } if settings.has_confirmation_settings() => {
                crate::work_session::WORK_SESSION_CONFIRMATION_PROTOCOL
            }
            Self::GetWorkSession
            | Self::ListWorkSessions { .. }
            | Self::GetWorkSessionSettings { .. }
            | Self::SaveWorkSessionSettings { .. }
            | Self::ResolveWorkSessionReview { .. }
            | Self::ClearWorkSessionNotices { .. } => 8,
            Self::SubscribePluginEvents { .. }
            | Self::ListModuleMigrations
            | Self::DecideModuleMigration { .. }
            | Self::RetryModuleMigration { .. }
            | Self::GetPluginRuntime
            | Self::ListPlugins
            | Self::GetPlugin { .. }
            | Self::ListPluginsPaged
            | Self::GetPluginPaged { .. }
            | Self::GetPluginActions { .. }
            | Self::GetPluginIcon { .. }
            | Self::ListAvailablePlugins { .. }
            | Self::GetStorefront
            | Self::GetRegistryListing { .. }
            | Self::GetRegistryMedia { .. }
            | Self::InstallPlugin { .. }
            | Self::EnablePlugin { .. }
            | Self::DisablePlugin { .. }
            | Self::GrantPluginPermissions { .. }
            | Self::RevokePluginPermission { .. }
            | Self::UpdatePlugin { .. }
            | Self::ApprovePluginUpdate { .. }
            | Self::DeclinePluginUpdate { .. }
            | Self::RollbackPlugin { .. }
            | Self::UninstallPlugin { .. }
            | Self::InvokePluginAction { .. }
            | Self::PlanPluginInstall { .. }
            | Self::InstallPluginPlan { .. }
            | Self::PlanPluginRemoval { .. }
            | Self::RemovePlugin { .. }
            | Self::ListKnownPlugins
            | Self::ListBundledPlugins
            | Self::InstallBundledPlugin { .. }
            | Self::GetPluginSettings { .. }
            | Self::SetPluginSettings { .. }
            | Self::ListPluginCredentials { .. }
            | Self::SetPluginCredential { .. }
            | Self::DeletePluginCredential { .. }
            | Self::GrantPluginUserOrigin { .. }
            | Self::RevokePluginUserOrigin { .. } => 10,
            Self::WatchKeyStates { .. } => 11,
            Self::AnswerPluginDialog { .. } => 12,
            Self::SetLocale { .. } => 13,
            Self::SimulatePress { .. } => 14,
            Self::RestoreBundledPlugin { .. } => 15,
            Self::BeginLivePreview { .. }
            | Self::ApplyLivePreview { .. }
            | Self::NavigateLivePreview { .. }
            | Self::EndLivePreview { .. }
            | Self::InspectMockDevice { .. } => 16,
            Self::ListDisplayVariables { .. } | Self::ResolveDisplayTemplates { .. } => 17,
            Self::GetCallsStatus
            | Self::SetCallsOverlay { .. }
            | Self::RestoreCallsLayout { .. }
            | Self::SetCallsBackToWork { .. }
            | Self::PreviewCallsPage { .. }
            | Self::EndCallsPreview { .. } => CALLS_PROTOCOL,
            Self::ListPluginConnections { .. }
            | Self::CreatePluginConnection { .. }
            | Self::SetPluginConnectionSecret { .. }
            | Self::UpdatePluginConnection { .. }
            | Self::TestPluginConnection { .. }
            | Self::RemovePluginConnection { .. }
            | Self::ImportPluginConnection { .. }
            | Self::ListRepositoryRemotes { .. } => CONNECTIONS_PROTOCOL,
            Self::StartTerminal { .. }
            | Self::ListTerminals
            | Self::AttachTerminal { .. }
            | Self::DetachTerminal { .. }
            | Self::TerminalInput { .. }
            | Self::TerminalSecureInput { .. }
            | Self::ResizeTerminal { .. }
            | Self::InterruptTerminal { .. }
            | Self::TerminateTerminal { .. }
            | Self::CloseTerminal { .. }
            | Self::ResolveTerminalProgram { .. } => TERMINAL_PROTOCOL,
            Self::ListPendingInteractions
            | Self::AnswerInteraction { .. }
            | Self::SetChecklistItem { .. } => crate::interactions::INTERACTIVE_WORKFLOWS_PROTOCOL,
            Self::ListWorkflowRevisions { .. }
            | Self::GetWorkflowRevision { .. }
            | Self::SaveWorkflowDraft { .. }
            | Self::PublishWorkflowDraft { .. }
            | Self::DiscardWorkflowDraft { .. }
            | Self::RestoreWorkflowRevision { .. }
            | Self::SetWorkflowEnabled { .. }
            | Self::StartWorkflowTest { .. }
            | Self::RewindInteraction { .. }
            | Self::GetRunTranscript { .. }
            | Self::ExportWorkflowFile { .. }
            | Self::ImportWorkflowFile { .. } => crate::workflows::WORKFLOW_DECISIONS_PROTOCOL,
            Self::ListEffectProfiles
            | Self::SaveEffectProfile { .. }
            | Self::DeleteEffectProfile { .. }
            | Self::WatchKeyEffects { .. } => crate::key_effects::KEY_EFFECTS_PROTOCOL,
            Self::RunWorkflow { .. } | Self::PrepareForUpdate => 2,
            Self::GetStatus
            | Self::ListDevices
            | Self::ListProfiles
            | Self::GetActiveProfile
            | Self::SetActiveProfile { .. }
            | Self::GetActiveProject
            | Self::SelectProject { .. }
            | Self::CycleProject { .. }
            | Self::RunAction { .. }
            | Self::RefreshDevices
            | Self::ReloadConfiguration
            | Self::SetBrightness { .. }
            | Self::GetAutostart
            | Self::SetAutostart { .. }
            | Self::Subscribe
            | Self::ShowWindow
            | Self::Shutdown
            | Self::SimulateInput { .. } => 1,
        }
    }

    /// The request's name on the wire, e.g. `startWorkflow`.
    pub fn name(&self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
            .unwrap_or_else(|| "request".to_owned())
    }
}

impl AgentEvent {
    /// Whether only desktop clients receive the event (Calls: whether the
    /// user is in a call is not for every client that subscribes).
    pub fn desktop_only(&self) -> bool {
        matches!(
            self,
            Self::CallsChanged { .. }
                | Self::TerminalsChanged { .. }
                | Self::PendingInteractionsChanged { .. }
        )
    }

    /// The first protocol that has this event; clients that speak an older
    /// one do not receive it.
    pub fn since_protocol(&self) -> u32 {
        match self {
            Self::ExecutionStarted { .. }
            | Self::ExecutionProgress { .. }
            | Self::ExecutionFinished { .. } => 5,
            Self::Notification { .. } => 6,
            Self::ProjectChanged { .. }
            | Self::ProfileChanged { .. }
            | Self::SharedVariablesChanged { .. }
            | Self::ResourceBindingsChanged
            | Self::DeviceContextChanged { .. }
            | Self::ExecutionContextChanged { .. } => 7,
            Self::WorkSessionChanged { .. } => 8,
            Self::CallsChanged { .. } => CALLS_PROTOCOL,
            Self::TerminalsChanged { .. } => TERMINAL_PROTOCOL,
            Self::PendingInteractionsChanged { .. } => {
                crate::interactions::INTERACTIVE_WORKFLOWS_PROTOCOL
            }
            Self::OpenWindow { .. } => 4,
            Self::State { .. }
            | Self::ActionCompleted { .. }
            | Self::ShowWindow
            | Self::ShuttingDown { .. } => 1,
        }
    }

    /// The event as a client speaking `protocol` receives it, or `None`
    /// when it must not receive it at all: events newer than its protocol,
    /// and before protocol 10 the plugin variables
    /// (`plugins.<publisher>.<name>.…`) among changed keys.
    #[must_use]
    pub fn for_protocol(mut self, protocol: u32) -> Option<Self> {
        if self.since_protocol() > protocol {
            return None;
        }
        if protocol < crate::work_session::WORK_SESSION_CONFIRMATION_PROTOCOL
            && let Self::WorkSessionChanged { snapshot } = self
        {
            return Some(Self::WorkSessionChanged {
                snapshot: Box::new(snapshot.without_confirmation_window()),
            });
        }
        if protocol < crate::workflows::WORKFLOW_DECISIONS_PROTOCOL
            && let Self::ExecutionStarted { execution } | Self::ExecutionFinished { execution } =
                &mut self
        {
            summary_without_decisions(execution);
        }
        if protocol < deckpilot_core::variables::PROJECT_VARIABLES_PROTOCOL
            && let Self::State { status } = &mut self
        {
            status.without_project_variables();
        }
        if protocol < crate::interactions::INTERACTIVE_WORKFLOWS_PROTOCOL {
            match self {
                Self::ExecutionStarted { mut execution } => {
                    execution.state = without_waiting(execution.state);
                    return Some(Self::ExecutionStarted { execution });
                }
                Self::ExecutionFinished { mut execution } => {
                    execution.state = without_waiting(execution.state);
                    return Some(Self::ExecutionFinished { execution });
                }
                other => return other.for_older_protocol(protocol),
            }
        }
        self.for_older_protocol(protocol)
    }

    fn for_older_protocol(self, protocol: u32) -> Option<Self> {
        match self {
            Self::State { mut status } if protocol < TRAY_STATUS_PROTOCOL => {
                status.tray = None;
                if protocol < DEVICE_STATES_PROTOCOL {
                    status.devices = without_device_states(status.devices);
                }
                Some(Self::State { status })
            }
            Self::SharedVariablesChanged { keys } if protocol < 10 => {
                let keys: Vec<String> = keys
                    .into_iter()
                    .filter(|key| !is_plugin_reference(key))
                    .collect();
                (!keys.is_empty()).then_some(Self::SharedVariablesChanged { keys })
            }
            other => Some(other),
        }
    }
}

/// The execution state as a client before protocol 24 knows it: a paused
/// run is not finished, so it is shown as running (and can be cancelled).
fn without_waiting(state: deckpilot_core::ExecutionState) -> deckpilot_core::ExecutionState {
    match state {
        deckpilot_core::ExecutionState::Waiting => deckpilot_core::ExecutionState::Running,
        other => other,
    }
}

/// `devices` for a client before protocol 21 (see [`DEVICE_STATES_PROTOCOL`]).
fn without_device_states(devices: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    devices
        .into_iter()
        .filter(|device| !device.never_opened)
        .map(|device| DeviceInfo {
            availability: None,
            ..device
        })
        .collect()
}

/// Whether `reference` is written `workflow.vars.<key>`, the spelling of a
/// workflow variable since protocol 26 (grammar revision 3); older clients
/// know only `steps.vars.output.<key>`.
fn is_workflow_variable_alias(reference: &str) -> bool {
    let reference = reference.trim();
    reference.starts_with("workflow.vars.")
        && deckpilot_core::variables::VariableRef::parse(reference).is_ok()
}

/// Whether `reference` names a plugin's variable (protocol 10).
fn is_plugin_reference(reference: &str) -> bool {
    deckpilot_core::variables::VariableId::new(reference.trim())
        .is_ok_and(|id| id.plugin_owner().is_some())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInfo {
    pub id: ProfileId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub model_name: String,
    pub state: ConnectionState,
    pub layout: LayoutStatus,
    /// Name of the page currently shown.
    pub page: Option<String>,
    /// Backend providing the device: `elgato-hid` for USB, `mock` for
    /// simulated devices.
    pub source: String,
    /// Vendor-neutral description of the device: vendor, model, serial,
    /// capabilities, driver and verification status. Absent from older
    /// agents and for models the agent does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub descriptor: Option<DeviceDescriptor>,
    /// The layout *Back to previous layout* returns this device to, in the
    /// active profile; absent when there is none (and from agents before
    /// shared layouts, which have no layout navigation). An optional field:
    /// older clients ignore it, so it needs no new protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_layout: Option<LayoutId>,
    /// The id of the page shown ([`DeviceInfo::page`] is its name). An
    /// optional field: older clients ignore it and older agents leave it
    /// out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<PageId>,
    /// Why the device is, or is not, usable; finer than `state`, which
    /// stays `connected`/`disconnected`. Absent from agents before protocol
    /// 21 and for clients before it. A newer value reads as `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<DeviceAvailability>,
    /// The agent sees the device but never opened it (no permission, in
    /// use, no HID interface, no driver): it is not in the device registry
    /// and has `state: disconnected`. Agent-side only, never sent: clients
    /// before protocol 21 do not receive such devices (they listed only
    /// devices that had connected), newer ones tell by `availability`.
    #[serde(skip)]
    pub never_opened: bool,
}

impl AgentStatus {
    /// The status as a client before protocol 25 knows it: the active
    /// project without its own values of project variables (`argv`
    /// among them).
    fn without_project_variables(&mut self) {
        if let Some(project) = &mut self.active_project {
            project.variables.clear();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    pub version: String,
    pub protocol: u32,
    pub pid: u32,
    /// Seconds since the Unix epoch.
    pub started_at: u64,
    pub data_dir: String,
    pub log_dir: String,
    pub endpoint: String,
    /// Device backend in use, e.g. `elgato-hid` or `mock`.
    pub backend: String,
    pub profiles: Vec<ProfileInfo>,
    pub active_profile: Option<ProfileInfo>,
    pub active_project: Option<Project>,
    pub devices: Vec<DeviceInfo>,
    pub brightness: u8,
    /// Seconds since the Unix epoch of the last device input, if any. Used
    /// to install updates only while the device is idle.
    pub last_input_at: Option<u64>,
    /// Since protocol 4; older agents are always unlocked.
    #[serde(default)]
    pub security: SecurityState,
    /// How the key is protected, once the database exists.
    #[serde(default)]
    pub protection: Option<ProtectionMode>,
    /// Set while locked.
    #[serde(default)]
    pub lock_reason: Option<LockReason>,
    /// Why the configuration could not be opened automatically, e.g. an
    /// unavailable credential store. Never contains key material.
    #[serde(default)]
    pub security_problem: Option<String>,
    /// The agent is reading or creating the system key; the credential
    /// store may be showing a prompt.
    #[serde(default)]
    pub waiting_for_key_store: bool,
    /// Whether this computer's screen lock can be detected (for automatic
    /// locking).
    #[serde(default)]
    pub screen_lock_detection: bool,
    /// Workflows running in the background. Since protocol 6; `None` from
    /// older agents, which cannot say. Updates and restarts wait for them
    /// or ask before cancelling them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_executions: Option<u32>,
    /// The agent build's distribution record (docs/distribution/README.md,
    /// section 1): who delivered it, its version and target. The app
    /// refuses to work with an agent of another channel (rule R6). `None`
    /// from agents of DeckPilot 0.6.0-alpha.3 and earlier, which were all
    /// GitHub builds. Older apps ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distribution: Option<DistributionRecord>,
    /// The language the agent draws its own texts and plugin texts in, as
    /// the app last set it (`setLocale`, protocol 13). `None` from older
    /// agents and before any app set one: English. Older apps ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// Whether the agent's tray icon exists and can be seen (protocol 22,
    /// DP-TRAY-01). `None` from older agents and for clients before
    /// protocol 22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tray: Option<TrayState>,
}

/// Whether the agent's tray icon (macOS: its menu bar item) exists and is
/// shown, as far as the agent can tell (protocol 22, DP-TRAY-01).
///
/// Without a tray icon the tray's menu is missing, including its "Quit
/// DeckPilot": the app then says so and offers its own way to stop the
/// agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrayState {
    /// The icon was created and is shown: on macOS and Windows once it is
    /// created; on Linux once a `StatusNotifier` host has it registered.
    Shown,
    /// Linux: the icon was created, but no `StatusNotifier` host is on the
    /// session bus (no `org.kde.StatusNotifierWatcher`, or one without a
    /// host), e.g. GNOME without an `AppIndicator` extension. It is most
    /// likely not visible; only a legacy `XEmbed` tray could still show it.
    NoHost,
    /// Linux: the icon was created; whether a host shows it is not known
    /// (no session bus, or the host has not listed it yet).
    HostUnknown,
    /// The icon could not be created (on Linux: the `AppIndicator` library
    /// is missing or cannot be loaded). The agent runs without it.
    Unavailable,
    /// The agent was started without a tray icon (`--headless`).
    Disabled,
    /// A state added by a newer agent.
    #[serde(other)]
    Unknown,
}

impl TrayState {
    /// Whether the tray (and its "Quit DeckPilot") is known to be missing,
    /// so the app explains that and offers its own way to stop the agent.
    /// Not for [`TrayState::Disabled`]: whoever started the agent headless
    /// asked for that.
    pub fn is_missing(self) -> bool {
        matches!(self, Self::NoHost | Self::Unavailable)
    }
}

/// A build's distribution record as it crosses the IPC boundary.
///
/// Plain names rather than the enums of `deckpilot_distribution`, so that a
/// status from a later agent with a channel or format this build does not
/// know still deserializes; [`DistributionRecord::channel`] then returns
/// `None` and the app treats the agent as one of another channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DistributionRecord {
    /// `github`, `apt`, `mac_app_store`, ...
    pub distribution_channel: String,
    /// `github_release`, `external_package_manager`, `store_managed`, `none`.
    pub update_provider: String,
    /// `None` where the build cannot know it (a GitHub agent for Windows or
    /// Linux; the bundler records the format in the app only).
    #[serde(default)]
    pub package_format: Option<String>,
    /// `stable`, `beta` or `alpha`.
    pub release_channel: String,
    pub application_version: String,
    /// `macos`, `windows` or `linux`.
    pub platform: String,
    /// `aarch64` or `x86_64`.
    pub architecture: String,
    /// A debug build's `DECKPILOT_DISTRIBUTION_OVERRIDE` is in effect.
    #[serde(default)]
    pub development_override: bool,
}

impl DistributionRecord {
    /// The record of `distribution`.
    pub fn of(distribution: &deckpilot_distribution::Distribution) -> Self {
        Self {
            distribution_channel: distribution.distribution_channel().name().to_owned(),
            update_provider: distribution.update_provider().name().to_owned(),
            package_format: distribution
                .package_format()
                .map(|format| format.name().to_owned()),
            release_channel: distribution.release_channel().name().to_owned(),
            application_version: distribution.application_version().to_owned(),
            platform: distribution.platform().name().to_owned(),
            architecture: distribution.architecture().name().to_owned(),
            development_override: distribution.is_development_override(),
        }
    }

    /// The record of this build (`deckpilot_distribution::current`).
    pub fn current() -> Self {
        Self::of(deckpilot_distribution::current())
    }

    /// The channel, if this build knows its name.
    pub fn channel(&self) -> Option<deckpilot_distribution::DistributionChannel> {
        self.distribution_channel.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A status as an agent of DeckPilot 0.6.0-alpha.3 sends it: every
    /// field of that release, no distribution record.
    const PREVIOUS_STATUS: &str = r#"{
        "version": "0.6.0-alpha.3", "protocol": 10, "pid": 42, "startedAt": 1,
        "dataDir": "/d", "logDir": "/d/logs", "endpoint": "/d/agent.sock",
        "backend": "mock", "profiles": [], "activeProfile": null,
        "activeProject": null, "devices": [], "brightness": 60,
        "lastInputAt": null, "security": "unlocked", "protection": null,
        "lockReason": null, "securityProblem": null,
        "waitingForKeyStore": false, "screenLockDetection": false,
        "runningExecutions": 0
    }"#;

    #[test]
    fn the_distribution_record_is_optional_both_ways() {
        // Fields an older app reads.
        #[derive(Debug, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct PreviousAgentStatus {
            version: String,
            running_executions: Option<u32>,
            security: SecurityState,
        }

        // An older agent: no record.
        let previous: AgentStatus = serde_json::from_str(PREVIOUS_STATUS).unwrap();
        assert_eq!(previous.distribution, None);
        // Without a record nothing is sent: older agents' status unchanged.
        let json = serde_json::to_value(&previous).unwrap();
        assert!(json.get("distribution").is_none(), "{json}");

        // This agent: the record of its build.
        let mut current = previous.clone();
        current.distribution = Some(DistributionRecord::current());
        let json = serde_json::to_value(&current).unwrap();
        let record = &json["distribution"];
        assert_eq!(
            record["distributionChannel"],
            deckpilot_distribution::current()
                .distribution_channel()
                .name()
        );
        assert_eq!(record["applicationVersion"], env!("CARGO_PKG_VERSION"));
        let back: AgentStatus = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back, current);
        assert_eq!(
            back.distribution.unwrap().channel(),
            Some(deckpilot_distribution::current().distribution_channel())
        );

        // An older app reads the new status. Its type is this struct
        // without the field, and serde skips fields a type does not
        // declare as long as it does not deny unknown fields, which
        // `AgentStatus` must never do: the previous fields alone, with the
        // record present, read as before.
        let mut without = json.clone();
        without.as_object_mut().unwrap().remove("distribution");
        assert_eq!(
            serde_json::from_value::<AgentStatus>(without).unwrap(),
            previous
        );
        let old: PreviousAgentStatus = serde_json::from_value(json).unwrap();
        assert_eq!(old.version, previous.version);
        assert_eq!(old.running_executions, Some(0));
        assert_eq!(old.security, SecurityState::Unlocked);
    }

    #[test]
    fn a_record_from_a_later_agent_with_unknown_names_still_deserializes() {
        let mut json: serde_json::Value = serde_json::from_str(PREVIOUS_STATUS).unwrap();
        json["distribution"] = serde_json::json!({
            "distributionChannel": "snap",
            "updateProvider": "store_managed",
            "releaseChannel": "stable",
            "applicationVersion": "9.0.0",
            "platform": "linux",
            "architecture": "riscv64",
            "futureField": true
        });
        let status: AgentStatus = serde_json::from_value(json).unwrap();
        let record = status.distribution.unwrap();
        assert_eq!(record.distribution_channel, "snap");
        assert_eq!(record.channel(), None);
        assert_eq!(record.package_format, None);
        assert!(!record.development_override);
    }

    #[test]
    fn the_shutdown_reason_is_compatible_both_ways() {
        // The event as clients built before the field know it.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "camelCase")]
        enum PreviousEvent {
            ShowWindow,
            ShuttingDown,
        }
        // Without a reason the event is what every agent sent before.
        let plain = AgentEvent::ShuttingDown { reason: None };
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::json!({ "type": "shuttingDown" })
        );
        let old: AgentEvent = serde_json::from_str(r#"{"type":"shuttingDown"}"#).unwrap();
        assert_eq!(old, plain);
        // With one: newer clients read it, unknown reasons included.
        let quit = AgentEvent::ShuttingDown {
            reason: Some(ShutdownReason::Quit),
        };
        let json = serde_json::to_string(&quit).unwrap();
        assert_eq!(json, r#"{"type":"shuttingDown","reason":"quit"}"#);
        assert_eq!(serde_json::from_str::<AgentEvent>(&json).unwrap(), quit);
        let future: AgentEvent =
            serde_json::from_str(r#"{"type":"shuttingDown","reason":"reboot"}"#).unwrap();
        assert_eq!(
            future,
            AgentEvent::ShuttingDown {
                reason: Some(ShutdownReason::Other)
            }
        );
        // Clients built before the field (a unit variant) ignore it.
        assert_eq!(
            serde_json::from_str::<PreviousEvent>(&json).unwrap(),
            PreviousEvent::ShuttingDown
        );
        // Every client receives it, whatever its protocol.
        assert_eq!(quit.clone().for_protocol(1), Some(quit));
    }

    #[test]
    fn only_quitting_closes_the_apps() {
        assert!(ShutdownReason::closes_apps(Some(ShutdownReason::Quit)));
        for reason in [
            None,
            Some(ShutdownReason::Update),
            Some(ShutdownReason::Requested),
            Some(ShutdownReason::Signal),
            Some(ShutdownReason::Other),
        ] {
            assert!(!ShutdownReason::closes_apps(reason), "{reason:?}");
        }
    }

    #[test]
    fn window_identifiers_are_restricted() {
        assert!(is_window_id("security.unlock"));
        assert!(is_window_id("workflows.execution-summary"));
        for bad in [
            "",
            "security",
            ".unlock",
            "security.",
            "Security.Unlock",
            "a.b/../c",
            "x.<script>",
        ] {
            assert!(!is_window_id(bad), "{bad}");
        }
        assert!(!is_window_id(&format!("a.{}", "b".repeat(64))));
        let request = Request::RequestWindow {
            window: "../../etc".into(),
        };
        assert!(request.validate().is_err());
    }

    #[test]
    fn messages_use_tagged_json() {
        let hello = ClientMessage::Hello {
            protocol: 1,
            token: "t".into(),
            client: ClientKind::Desktop,
        };
        assert_eq!(
            serde_json::to_string(&hello).unwrap(),
            r#"{"type":"hello","protocol":1,"token":"t","client":"desktop"}"#
        );
        let request: ClientMessage = serde_json::from_str(
            r#"{"type":"request","id":7,"request":{"type":"cycleProject","direction":"next"}}"#,
        )
        .unwrap();
        assert_eq!(
            request,
            ClientMessage::Request {
                id: 7,
                request: Request::CycleProject {
                    direction: CycleDirection::Next
                }
            }
        );
    }

    #[test]
    fn rejects_unknown_and_invalid_requests() {
        assert!(serde_json::from_str::<Request>(r#"{"type":"formatDisk"}"#).is_err());
        assert!(
            serde_json::from_str::<Request>(r#"{"type":"setBrightness","percent":300}"#).is_err()
        );
        assert!(Request::SetBrightness { percent: 101 }.validate().is_err());
        assert!(Request::SetBrightness { percent: 100 }.validate().is_ok());
        assert!(Request::GetStatus.validate().is_ok());
        let list = |limit| Request::ListExecutions {
            workflow: None,
            limit,
        };
        assert!(list(None).validate().is_ok());
        assert!(list(Some(MAX_EXECUTION_LIST)).validate().is_ok());
        assert!(list(Some(0)).validate().is_err());
        assert!(list(Some(MAX_EXECUTION_LIST + 1)).validate().is_err());
    }

    #[test]
    fn variables_need_protocol_7() {
        let profile = ProfileId::new();
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "previewReferences",
            "context": {"profile": profile},
            "items": [{"reference": "shared.projects.favorite", "expected": {"type": "project"}}],
        }))
        .unwrap();
        assert_eq!(request.since_protocol(), 7);
        assert_eq!(request.name(), "previewReferences");
        let list: Request = serde_json::from_value(serde_json::json!({
            "type": "listVariables",
            "context": {"profile": profile, "projectSource": "execution"},
        }))
        .unwrap();
        let Request::ListVariables { context, filter } = &list else {
            panic!("listVariables");
        };
        assert_eq!(context.project_source, ProjectSource::Execution);
        assert_eq!(**filter, CatalogFilter::default());
        assert_eq!(list.since_protocol(), 7);
        let too_many = Request::PreviewReferences {
            context: Box::new(ResolutionContext::preview(profile)),
            items: vec![
                PreviewItem {
                    reference: "system.platform".into(),
                    expected: None,
                };
                MAX_PREVIEW_ITEMS + 1
            ],
        };
        assert!(too_many.validate().is_err());

        for (event, name) in [
            (
                AgentEvent::ProjectChanged {
                    profile,
                    project: None,
                    source: ProjectSource::Application,
                    plugin: None,
                },
                "projectChanged",
            ),
            (AgentEvent::ProfileChanged { profile }, "profileChanged"),
            (
                AgentEvent::SharedVariablesChanged {
                    keys: vec!["projects.favorite".into()],
                },
                "sharedVariablesChanged",
            ),
            (
                AgentEvent::ResourceBindingsChanged,
                "resourceBindingsChanged",
            ),
            (
                AgentEvent::DeviceContextChanged { device: None },
                "deviceContextChanged",
            ),
            (
                AgentEvent::ExecutionContextChanged {
                    execution: ExecutionId::new(),
                    project: None,
                },
                "executionContextChanged",
            ),
        ] {
            assert_eq!(event.since_protocol(), 7);
            let json = serde_json::to_value(&event).unwrap();
            assert_eq!(json["type"], name);
            assert_eq!(serde_json::from_value::<AgentEvent>(json).unwrap(), event);
            work_session_confirmation_is_protocol_27(profile);
        }
        assert!(
            Capability::of_protocol(6)
                .iter()
                .all(|c| *c != Capability::Variables)
        );
        assert!(Capability::of_protocol(7).contains(&Capability::Variables));
        assert_eq!(
            serde_json::to_value(Capability::Variables).unwrap(),
            "variables"
        );
    }

    #[allow(clippy::too_many_lines)] // Every request and the event.
    #[test]
    fn the_work_session_needs_protocol_8() {
        use crate::work_session::{ElapsedFormat, WorkSessionSettings};
        use deckpilot_core::work_session::WorkSessionSnapshot;
        let profile = ProfileId::new();
        let session = WorkSessionId::new();
        for (json, name) in [
            (
                serde_json::json!({"type": "getWorkSession"}),
                "getWorkSession",
            ),
            (
                serde_json::json!({"type": "listWorkSessions", "limit": 20, "before": 5}),
                "listWorkSessions",
            ),
            (
                serde_json::json!({"type": "getWorkSessionSettings", "profile": profile}),
                "getWorkSessionSettings",
            ),
            (
                serde_json::json!({"type": "saveWorkSessionSettings", "settings": {
                    "profile": profile, "startWorkflow": null, "verificationWorkflow": null,
                    "approvalTtlSeconds": 600, "reviewGapSeconds": 900, "elapsedFormat": "seconds",
                }}),
                "saveWorkSessionSettings",
            ),
            (
                serde_json::json!({"type": "resolveWorkSessionReview",
                                   "session": session, "review": 4, "count": false}),
                "resolveWorkSessionReview",
            ),
            (
                serde_json::json!({"type": "clearWorkSessionNotices", "session": null}),
                "clearWorkSessionNotices",
            ),
            (
                serde_json::json!({"type": "clearWorkSessionNotices"}),
                "clearWorkSessionNotices",
            ),
        ] {
            let request: Request = serde_json::from_value(json.clone()).expect(name);
            assert_eq!(request.since_protocol(), 8, "{name}");
            assert_eq!(request.name(), name);
            assert!(request.validate().is_ok(), "{name}");
        }
        let save: Request = serde_json::from_value(serde_json::json!({
            "type": "saveWorkSessionSettings", "settings": {
                "profile": profile, "approvalTtlSeconds": 600, "reviewGapSeconds": 900,
                "elapsedFormat": "seconds",
            }
        }))
        .unwrap();
        assert_eq!(
            save,
            Request::SaveWorkSessionSettings {
                settings: Box::new(WorkSessionSettings {
                    profile,
                    start_workflow: None,
                    verification_workflow: None,
                    approval_ttl_seconds: 600,
                    review_gap_seconds: 900,
                    elapsed_format: ElapsedFormat::Seconds,
                    confirm_window_ms: None,
                    count_from: None,
                    verify_gesture: None,
                    updated_at_ms: None,
                })
            }
        );
        // A save without the settings of protocol 27 (an older app's) is
        // a protocol 8 request; with any of them it needs 27.
        assert_eq!(save.since_protocol(), 8);
        let with = |change: &dyn Fn(&mut WorkSessionSettings)| {
            let Request::SaveWorkSessionSettings { settings } = save.clone() else {
                unreachable!()
            };
            let mut settings = *settings;
            change(&mut settings);
            Request::SaveWorkSessionSettings {
                settings: Box::new(settings),
            }
        };
        for request in [
            with(&|s| s.confirm_window_ms = Some(5_000)),
            with(&|s| s.count_from = Some(deckpilot_core::work_session::CountFrom::Started)),
            with(&|s| {
                s.verify_gesture = Some(deckpilot_core::work_session::VerifyGesture::DoubleClick);
            }),
        ] {
            assert_eq!(request.since_protocol(), 27, "{request:?}");
        }
        // There is no way to operate a session (D11).
        for operation in [
            "startWorkSession",
            "verifyWorkSession",
            "finishWorkSession",
            "stopWorkSession",
        ] {
            assert!(
                serde_json::from_value::<Request>(serde_json::json!({"type": operation})).is_err(),
                "{operation}"
            );
        }
        let list = |limit| Request::ListWorkSessions {
            limit,
            before: None,
        };
        assert!(list(1).validate().is_ok());
        assert!(
            list(crate::work_session::MAX_WORK_SESSION_LIST)
                .validate()
                .is_ok()
        );
        assert!(list(0).validate().is_err());
        assert!(
            list(crate::work_session::MAX_WORK_SESSION_LIST + 1)
                .validate()
                .is_err()
        );

        let event = AgentEvent::WorkSessionChanged {
            snapshot: Box::new(WorkSessionSnapshot::idle(42)),
        };
        assert_eq!(event.since_protocol(), 8);
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type": "workSessionChanged",
                               "snapshot": {"state": "idle", "elapsedMs": 0, "asOfMs": 42}})
        );
        assert_eq!(serde_json::from_value::<AgentEvent>(json).unwrap(), event);
        assert!(!Capability::of_protocol(7).contains(&Capability::WorkSession));
        assert!(Capability::of_protocol(8).contains(&Capability::WorkSession));
        assert_eq!(
            serde_json::to_value(Capability::WorkSession).unwrap(),
            "workSession"
        );
    }

    #[test]
    fn clients_before_protocol_10_see_nothing_of_plugins() {
        use deckpilot_core::variables::{
            CatalogEntry, ReferenceAvailability, VariableGroup, VariableOwner, VariableRef,
            VariableType,
        };
        let entry = |module: &str| {
            let module = deckpilot_core::ModuleId::new(module).unwrap();
            CatalogEntry {
                reference: VariableRef::parse("projects.current.key").unwrap(),
                label: "A value".into(),
                description: String::new(),
                group: VariableGroup::Module,
                value_type: VariableType::String,
                scope: None,
                module: Some(module.clone()),
                sensitive: false,
                dynamic: false,
                availability: ReferenceAvailability::Available,
                owner: Some(VariableOwner::Module { module }),
                read_only: true,
                deprecated: None,
                declared_scope: None,
                members: Vec::new(),
                map_keys: Vec::new(),
                members_only: false,
                member_of: None,
            }
        };
        let builtin = entry("projects");
        let plugin = entry("acme.hello-weather");
        let owned_only = CatalogEntry {
            module: None,
            ..plugin.clone()
        };
        let response = Response::Variables {
            entries: vec![builtin.clone(), plugin, owned_only],
        };
        assert_eq!(response.clone().for_protocol(10), response);
        assert_eq!(
            response.for_protocol(9),
            Response::Variables {
                entries: vec![builtin]
            }
        );
        // Answers without plugin data pass unchanged.
        assert_eq!(Response::Ok.for_protocol(9), Response::Ok);
    }

    #[test]
    fn clients_before_protocol_10_see_no_plugin_variables() {
        use deckpilot_core::variables::{ReferencePreview, ReferenceStatus};
        let preview = |reference: &str, status: ReferenceStatus| ReferencePreview {
            reference: reference.into(),
            status,
        };
        let unavailable = ReferenceStatus::Unavailable {
            owner: "acme.hello-weather".into(),
        };
        let previews = Response::ReferencePreviews {
            previews: vec![
                preview("plugins.acme.helloWeather.temperature", unavailable.clone()),
                preview("projects.current.key", unavailable.clone()),
            ],
        };
        assert_eq!(previews.clone().for_protocol(10), previews);
        let Response::ReferencePreviews { previews: old } = previews.for_protocol(9) else {
            panic!("previews")
        };
        // A plugin variable is not a reference, as before protocol 10;
        // a built-in one keeps its status.
        assert!(
            matches!(&old[0].status, ReferenceStatus::Invalid { message }
                if message.contains("is not a reference")),
            "{old:?}"
        );
        assert_eq!(old[1].status, unavailable);

        let changed = AgentEvent::SharedVariablesChanged {
            keys: vec![
                "plugins.acme.helloWeather.temperature".into(),
                "shared.team.name".into(),
            ],
        };
        assert_eq!(changed.clone().for_protocol(10), Some(changed.clone()));
        assert_eq!(
            changed.for_protocol(9),
            Some(AgentEvent::SharedVariablesChanged {
                keys: vec!["shared.team.name".into()]
            })
        );
        let only_plugins = AgentEvent::SharedVariablesChanged {
            keys: vec!["plugins.acme.helloWeather.temperature".into()],
        };
        assert_eq!(only_plugins.for_protocol(9), None);
        assert_eq!(
            AgentEvent::ShowWindow.for_protocol(9),
            Some(AgentEvent::ShowWindow)
        );
        assert_eq!(
            AgentEvent::SharedVariablesChanged { keys: vec![] }.for_protocol(6),
            None
        );
    }

    #[test]
    fn key_states_need_protocol_11() {
        assert!(!Capability::of_protocol(10).contains(&Capability::KeyStates));
        assert!(Capability::of_protocol(11).contains(&Capability::KeyStates));
        assert_eq!(
            serde_json::to_value(Capability::KeyStates).unwrap(),
            "keyStates"
        );
        let profile = ProfileId::new();
        let action = ActionInstanceId::new();
        let watch = Request::WatchKeyStates {
            profile,
            actions: vec![action],
        };
        assert_eq!(watch.since_protocol(), 11);
        assert_eq!(watch.name(), "watchKeyStates");
        assert!(watch.validate().is_ok());
        let too_many = Request::WatchKeyStates {
            profile,
            actions: (0..=MAX_WATCHED_KEYS)
                .map(|_| ActionInstanceId::new())
                .collect(),
        };
        assert!(too_many.validate().is_err());
        // The answer and the changes as they travel.
        let entry = KeyStateEntry {
            action,
            snapshot: deckpilot_core::StateSnapshot::Ready {
                state: deckpilot_core::ButtonState::new().with_detail("23%"),
            },
        };
        let answer = serde_json::to_value(Response::KeyStates {
            live: true,
            states: vec![entry.clone()],
        })
        .unwrap();
        assert_eq!(answer["type"], "keyStates");
        assert_eq!(answer["states"][0]["snapshot"]["type"], "ready");
        assert_eq!(answer["states"][0]["snapshot"]["state"]["detail"], "23%");
        let message = ServerMessage::KeyStates {
            states: vec![entry],
        };
        let text = serde_json::to_string(&message).unwrap();
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&text).unwrap(),
            message
        );
    }

    /// `setCallsBackToWork` on the wire, and its times checked at the
    /// boundaries of their ranges.
    #[test]
    fn back_to_work_is_set_in_range_only() {
        use crate::calls::{BackToWork, BackToWorkMode};
        let set = |mode| Request::SetCallsBackToWork {
            model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
            back: BackToWork {
                mode,
                ..BackToWork::default()
            },
        };
        let json =
            serde_json::to_value(set(BackToWorkMode::CompletionOrMax { max_seconds: 60 })).unwrap();
        assert_eq!(json["type"], "setCallsBackToWork");
        assert_eq!(
            json["back"],
            serde_json::json!({
                "mode": { "kind": "completionOrMax", "maxSeconds": 60 },
                "onFailure": "resume",
                "onCancel": "stay",
                "allDevices": false,
            })
        );
        let timer = serde_json::to_value(set(BackToWorkMode::Timer { seconds: 20 })).unwrap();
        assert_eq!(
            timer["back"]["mode"],
            serde_json::json!({"kind": "timer", "seconds": 20})
        );
        for (seconds, ok) in [
            (4, false),
            (5, true),
            (600, true),
            (601, false),
            (u32::MAX, false),
        ] {
            assert_eq!(
                set(BackToWorkMode::Timer { seconds }).validate().is_ok(),
                ok,
                "timer {seconds}"
            );
        }
        for (max_seconds, ok) in [
            (9, false),
            (10, true),
            (1800, true),
            (1801, false),
            (u32::MAX, false),
        ] {
            assert_eq!(
                set(BackToWorkMode::CompletionOrMax { max_seconds })
                    .validate()
                    .is_ok(),
                ok,
                "maximum {max_seconds}"
            );
        }
        assert!(set(BackToWorkMode::Completion).validate().is_ok());
    }

    /// Protocol 18: structured variables reach only clients that know
    /// them; an older client gets `json` without members, no member
    /// entries, a redacted preview and the nearest older reasons.
    #[test]
    #[allow(clippy::too_many_lines)] // one response of each kind
    fn structured_variables_need_protocol_18() {
        use deckpilot_core::variables::{
            CatalogEntry, CatalogMember, DisplayText, MissingReason, ReferenceAvailability,
            ReferencePreview, ReferenceStatus, Shape, UnresolvedReason, UnresolvedReference,
            ValueSource, VariableGroup, VariableRef, VariableType,
        };
        assert!(!Capability::of_protocol(17).contains(&Capability::StructuredVariables));
        assert!(Capability::of_protocol(18).contains(&Capability::StructuredVariables));
        assert_eq!(
            serde_json::to_value(Capability::StructuredVariables).unwrap(),
            "structuredVariables"
        );
        let map = VariableType::Map {
            of: Shape::Repository,
        };
        let entry = |reference: &str, value_type, member_of: Option<&str>| CatalogEntry {
            reference: VariableRef::parse(reference).unwrap(),
            label: reference.into(),
            description: String::new(),
            group: VariableGroup::Module,
            value_type,
            scope: None,
            module: None,
            sensitive: false,
            dynamic: true,
            availability: ReferenceAvailability::Available,
            owner: None,
            read_only: true,
            deprecated: None,
            declared_scope: None,
            members: if member_of.is_none() {
                CatalogMember::of(Shape::Repository)
            } else {
                Vec::new()
            },
            map_keys: Vec::new(),
            members_only: false,
            member_of: member_of.map(str::to_owned),
        };
        let repositories = "projects.current.repositories";
        let variables = Response::Variables {
            entries: vec![
                // The configuration catalog's form: members and keys once.
                CatalogEntry {
                    map_keys: vec!["cms".into(), "api".into()],
                    ..entry(repositories, map, None)
                },
                // The title picker's: for its members only.
                CatalogEntry {
                    map_keys: vec!["cms".into()],
                    members_only: true,
                    ..entry("projects.current.repository", map, None)
                },
                // Never sent by an agent; a client composes it.
                entry(
                    "projects.current.repositories.cms.name",
                    VariableType::String,
                    Some(repositories),
                ),
            ],
        };
        let json = serde_json::to_value(variables.clone().for_protocol(18)).unwrap();
        assert_eq!(
            json["entries"][0]["valueType"],
            serde_json::json!({"type": "map", "of": "repository"})
        );
        assert_eq!(json["entries"][0]["members"][0]["path"], "id");
        assert_eq!(
            json["entries"][0]["mapKeys"],
            serde_json::json!(["cms", "api"])
        );
        assert!(json["entries"][0].get("membersOnly").is_none());
        assert_eq!(json["entries"][1]["membersOnly"], true);
        assert_eq!(json["entries"][2]["memberOf"], repositories);
        let Response::Variables { entries } = variables.for_protocol(17) else {
            panic!("variables");
        };
        // Protocol 17: the map as JSON, without members or keys; the
        // members-only entry and the member entry left out.
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].value_type, VariableType::Json);
        assert_eq!(entries[0].members, Vec::new());
        let json = serde_json::to_value(&entries[0]).unwrap();
        for field in ["members", "mapKeys", "membersOnly", "memberOf"] {
            assert!(json.get(field).is_none(), "{field}");
        }

        let previews = Response::ReferencePreviews {
            previews: vec![
                ReferencePreview {
                    reference: repositories.into(),
                    status: ReferenceStatus::Structured {
                        value_type: map,
                        entries: 2,
                        source: ValueSource::System,
                    },
                },
                ReferencePreview {
                    reference: "projects.current.repository.name".into(),
                    status: ReferenceStatus::Missing {
                        reason: MissingReason::NoDefaultRepository,
                    },
                },
            ],
        };
        let Response::ReferencePreviews { previews } = previews.for_protocol(17) else {
            panic!("previews");
        };
        assert_eq!(
            previews[0].status,
            ReferenceStatus::Redacted {
                value_type: VariableType::Json,
                source: ValueSource::System,
            }
        );
        assert_eq!(
            previews[1].status,
            ReferenceStatus::Missing {
                reason: MissingReason::NoValue
            }
        );

        let shown = Response::DisplayTemplates {
            texts: vec![crate::display_templates::ResolvedDisplayTemplate {
                template: "{{ projects.current.repositories.web.name }}".into(),
                display: DisplayText {
                    text: "-".into(),
                    unresolved: vec![UnresolvedReference {
                        reference: "projects.current.repositories.web.name".into(),
                        reason: UnresolvedReason::Missing {
                            missing: MissingReason::RepositoryNotInProject,
                        },
                    }],
                    ..DisplayText::default()
                },
            }],
        };
        let Response::DisplayTemplates { texts } = shown.clone().for_protocol(17) else {
            panic!("texts");
        };
        assert_eq!(
            texts[0].display.unresolved[0].reason,
            UnresolvedReason::Missing {
                missing: MissingReason::NoValue
            }
        );
        assert_eq!(shown.clone().for_protocol(18), shown);
    }

    /// A layout of an agent before the call pages (no `pages`, no `back`)
    /// reads as none of either.
    #[test]
    fn a_calls_layout_without_pages_or_back_reads_as_none() {
        let layout: crate::calls::CallsLayout = serde_json::from_value(serde_json::json!({
            "model": "elgato.streamdeck.mk2",
            "layout": "0b6f3f3e-6c51-4d0e-9a55-2f1f0c1d9a01",
            "name": "Calls",
            "edited": false,
            "templateVersion": "1.0.0",
        }))
        .unwrap();
        assert_eq!(layout.pages.len(), 0);
        assert_eq!(layout.back, None);
        let json = serde_json::to_value(&layout).unwrap();
        assert!(json.get("back").is_none(), "no back key: {json}");
    }

    #[test]
    fn calls_need_protocol_19() {
        assert!(!Capability::of_protocol(18).contains(&Capability::Calls));
        assert!(Capability::of_protocol(19).contains(&Capability::Calls));
        assert_eq!(serde_json::to_value(Capability::Calls).unwrap(), "calls");
        for request in [
            Request::GetCallsStatus,
            Request::SetCallsOverlay {
                device: DeviceId {
                    model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
                    serial: "A".into(),
                },
                on: false,
            },
            Request::RestoreCallsLayout {
                model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
                copy_name: "Rozmowy (moja wersja)".into(),
            },
            Request::SetCallsBackToWork {
                model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
                back: crate::calls::BackToWork::default(),
            },
        ] {
            assert_eq!(request.since_protocol(), 19);
            request.validate().unwrap();
        }
        let event = AgentEvent::CallsChanged {
            status: Box::default(),
        };
        assert!(event.desktop_only());
        assert!(!AgentEvent::ShowWindow.desktop_only());
        assert!(event.clone().for_protocol(18).is_none());
        assert!(event.for_protocol(19).is_some());
    }

    /// The Calls requests refuse a bad copy name and an over-long serial.
    #[test]
    fn calls_requests_refuse_bad_names_and_serials() {
        let json = serde_json::to_value(Request::RestoreCallsLayout {
            model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
            copy_name: "Mine".into(),
        })
        .unwrap();
        assert_eq!(json["type"], "restoreCallsLayout");
        assert_eq!(json["copyName"], "Mine");
        for bad in [
            "",
            "   ",
            &"x".repeat(crate::calls::MAX_COPY_NAME + 1),
            "a\nb",
            "\u{202E}x",
            "\0",
            "a\u{2066}b",
            "a\u{200B}b",
            "a\u{2028}b",
            "\u{FEFF}x",
        ] {
            assert!(
                Request::RestoreCallsLayout {
                    model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
                    copy_name: bad.into(),
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Request::SetCallsOverlay {
                device: DeviceId {
                    model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
                    serial: "x".repeat(crate::calls::MAX_SERIAL + 1),
                },
                on: true,
            }
            .validate()
            .is_err()
        );
        assert!(crate::calls::valid_copy_name("  Rozmowy (moja wersja)  "));
    }

    /// The Calls status and each device's entry carry no private text: no
    /// title, participant or process, and a preview only as its page kind.
    #[test]
    fn calls_status_and_device_entries_carry_no_private_text() {
        // The status names no title, participant or process.
        let status = serde_json::to_value(crate::calls::CallsStatus::default()).unwrap();
        let keys: Vec<&String> = status.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "controls",
                "devices",
                "installed",
                "layouts",
                "revision",
                "state"
            ]
        );
        // Nor does a device's entry: with a preview it adds only the page
        // kind, without one the field is left out.
        let entry = |preview| crate::calls::CallsDevice {
            device: deckpilot_device::DeviceId {
                model: deckpilot_device::DeviceModelId::new("elgato.mk2"),
                serial: "A1".into(),
            },
            overlay: true,
            shown: false,
            suspended: false,
            preview,
        };
        let keys = |value: serde_json::Value| -> Vec<String> {
            value.as_object().unwrap().keys().cloned().collect()
        };
        let with = serde_json::to_value(entry(Some(crate::calls::CallsPageKind::Active))).unwrap();
        assert_eq!(
            keys(with.clone()),
            ["device", "overlay", "preview", "shown", "suspended"]
        );
        assert_eq!(with["preview"], "active");
        assert_eq!(keys(with["device"].clone()), ["model", "serial"]);
        let without = serde_json::to_value(entry(None)).unwrap();
        assert_eq!(
            keys(without.clone()),
            ["device", "overlay", "shown", "suspended"]
        );
        // An entry from an agent without the field reads as no preview.
        let old: crate::calls::CallsDevice = serde_json::from_value(without).unwrap();
        assert_eq!(old, entry(None));
    }

    #[test]
    fn the_variable_registry_needs_protocol_9() {
        use deckpilot_core::variables::{
            CatalogEntry, Deprecation, ReferenceAvailability, ReferencePreview, ReferenceStatus,
            SystemVariable, VariableGroup, VariableId, VariableOwner, VariableRef, VariableType,
        };
        assert!(!Capability::of_protocol(8).contains(&Capability::VariableRegistry));
        assert!(Capability::of_protocol(9).contains(&Capability::VariableRegistry));
        assert_eq!(
            serde_json::to_value(Capability::VariableRegistry).unwrap(),
            "variableRegistry"
        );
        assert_eq!(PROTOCOL_VERSION, 28);
        let projects = deckpilot_core::ModuleId::new("projects").unwrap();
        let legacy = CatalogEntry {
            reference: VariableRef::System(SystemVariable::ProjectCurrentKey),
            label: "Project key".into(),
            description: String::new(),
            group: VariableGroup::System,
            value_type: VariableType::String,
            scope: None,
            module: Some(projects.clone()),
            sensitive: false,
            dynamic: true,
            availability: ReferenceAvailability::Unavailable,
            owner: Some(VariableOwner::Module {
                module: projects.clone(),
            }),
            read_only: true,
            deprecated: Some(Deprecation {
                canonical: VariableId::new("projects.current.key").unwrap(),
                since: "0.6.0".into(),
            }),
            declared_scope: Some(deckpilot_core::variables::DeclaredScope::Project),
            members: Vec::new(),
            map_keys: Vec::new(),
            members_only: false,
            member_of: None,
        };
        let canonical = CatalogEntry {
            reference: VariableRef::parse("projects.current.key").unwrap(),
            group: VariableGroup::Module,
            deprecated: None,
            ..legacy.clone()
        };
        let response = Response::Variables {
            entries: vec![legacy.clone(), canonical.clone()],
        };
        // Protocol 9 clients get everything.
        assert_eq!(response.clone().for_protocol(9), response);
        // Older clients get the catalog they knew: no module root they could
        // not parse, no registry metadata, `notInContext` for `unavailable`.
        let Response::Variables { entries } = response.for_protocol(8) else {
            panic!("variables");
        };
        assert_eq!(entries.len(), 1);
        let old = serde_json::to_value(&entries[0]).unwrap();
        assert_eq!(old["reference"], "system.project.current.key");
        assert_eq!(old["availability"], "notInContext");
        for field in ["owner", "readOnly", "deprecated", "declaredScope"] {
            assert!(old.get(field).is_none(), "{field}");
        }
        let previews = Response::ReferencePreviews {
            previews: vec![ReferencePreview {
                reference: "system.project.current.key".into(),
                status: ReferenceStatus::Unavailable {
                    owner: "projects".into(),
                },
            }],
        };
        let Response::ReferencePreviews { previews: old } = previews.clone().for_protocol(7) else {
            panic!("previews");
        };
        assert_eq!(old[0].status, ReferenceStatus::PermissionDenied);
        assert_eq!(previews.clone().for_protocol(9), previews);
    }

    #[test]
    fn older_clients_never_see_new_effects() {
        let project = ProjectId::new();
        let result = ActionResult::success("switched")
            .with_effect(ContextEffect::SelectProject { project })
            .with_effect(ContextEffect::CycleProject {
                direction: CycleDirection::Next,
                wrap_around: true,
            });
        let response = Response::ActionResult {
            result: result.clone(),
        };
        let Response::ActionResult { result: old } = response.clone().for_protocol(6) else {
            panic!("an action result");
        };
        assert_eq!(old.effects, vec![ContextEffect::SelectProject { project }]);
        assert_eq!(
            response.clone().for_protocol(7),
            Response::ActionResult { result }
        );
        assert_eq!(Response::Ok.for_protocol(1), Response::Ok);
    }

    /// The descriptor is an additive field: older agents send none, and
    /// older clients ignore it.
    #[test]
    fn device_info_descriptor_is_optional_both_ways() {
        let old = serde_json::json!({
            "id": {"model": "elgato.streamdeck.mk2", "serial": "A1"},
            "modelName": "Stream Deck MK.2",
            "state": "connected",
            "layout": {"type": "missing"},
            "page": null,
            "source": "elgato-hid",
        });
        let info: DeviceInfo = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(info.descriptor, None);
        assert_eq!(serde_json::to_value(&info).unwrap(), old);

        let catalog = deckpilot_device::ModelCatalog::builtin();
        let descriptor = catalog
            .describe(
                &info.id,
                Some(deckpilot_device::DriverInfo {
                    id: "elgato-hid".into(),
                    version: "0.6.0".into(),
                }),
            )
            .unwrap();
        let new = DeviceInfo {
            descriptor: Some(descriptor),
            ..info
        };
        let json = serde_json::to_value(&new).unwrap();
        assert_eq!(json["descriptor"]["vendorId"], "elgato");
        assert_eq!(json["descriptor"]["driver"]["id"], "elgato-hid");
        assert_eq!(serde_json::from_value::<DeviceInfo>(json).unwrap(), new);
    }

    fn device(
        serial: &str,
        state: ConnectionState,
        availability: DeviceAvailability,
    ) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId {
                model: deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2"),
                serial: serial.into(),
            },
            model_name: "Stream Deck MK.2".into(),
            state,
            layout: deckpilot_core::LayoutStatus::Missing,
            page: None,
            source: "elgato-hid".into(),
            descriptor: None,
            previous_layout: None,
            page_id: None,
            availability: Some(availability),
            never_opened: false,
        }
    }

    #[test]
    fn device_states_need_protocol_21() {
        assert!(!Capability::of_protocol(20).contains(&Capability::DeviceStates));
        assert!(Capability::of_protocol(21).contains(&Capability::DeviceStates));
        assert_eq!(
            serde_json::to_value(Capability::DeviceStates).unwrap(),
            "deviceStates"
        );
        let connected = device(
            "A",
            ConnectionState::Connected,
            DeviceAvailability::Connected,
        );
        let gone = device(
            "B",
            ConnectionState::Disconnected,
            DeviceAvailability::NotConnected,
        );
        let denied = DeviceInfo {
            never_opened: true,
            ..device(
                "C",
                ConnectionState::Disconnected,
                DeviceAvailability::PermissionDenied,
            )
        };
        let devices = vec![connected.clone(), gone.clone(), denied.clone()];

        // Protocol 21 gets everything.
        let response = Response::Devices {
            devices: devices.clone(),
        };
        assert_eq!(response.clone().for_protocol(21), response);
        let json = serde_json::to_value(&denied).unwrap();
        assert_eq!(json["availability"], "permissionDenied");
        assert_eq!(json["state"], "disconnected");
        assert!(json.get("neverOpened").is_none(), "agent-side only");

        // Protocol 20: the devices it knew, without the field.
        let old = |info: DeviceInfo| DeviceInfo {
            availability: None,
            ..info
        };
        assert_eq!(
            response.for_protocol(20),
            Response::Devices {
                devices: vec![old(connected.clone()), old(gone.clone())],
            }
        );
        let json = serde_json::to_value(old(gone.clone())).unwrap();
        assert!(json.get("availability").is_none());

        let status = |devices: Vec<DeviceInfo>| {
            let mut status: AgentStatus = serde_json::from_str(PREVIOUS_STATUS).unwrap();
            status.devices = devices;
            Box::new(status)
        };
        let event = AgentEvent::State {
            status: status(devices.clone()),
        };
        assert_eq!(event.clone().for_protocol(21), Some(event.clone()));
        assert_eq!(
            event.for_protocol(19),
            Some(AgentEvent::State {
                status: status(vec![old(connected.clone()), old(gone.clone())]),
            })
        );
        let response = Response::Status {
            status: status(devices),
        };
        assert_eq!(
            response.for_protocol(4),
            Response::Status {
                status: status(vec![old(connected), old(gone)]),
            }
        );
    }

    #[test]
    fn terminal_sessions_need_protocol_23() {
        use crate::terminal::{SecureText, TerminalSize, TerminalStart};
        assert!(!Capability::of_protocol(22).contains(&Capability::Terminal));
        assert!(Capability::of_protocol(23).contains(&Capability::Terminal));
        assert_eq!(
            serde_json::to_value(Capability::Terminal).unwrap(),
            "terminal"
        );
        let start = Request::StartTerminal {
            start: Box::new(TerminalStart {
                program: "bonprix".into(),
                args: vec!["start".into()],
                cwd: None,
                env: std::collections::BTreeMap::new(),
                size: TerminalSize::default(),
                title: None,
            }),
        };
        let requests = [
            start,
            Request::ListTerminals,
            Request::AttachTerminal { session: 1 },
            Request::DetachTerminal { session: 1 },
            Request::TerminalInput {
                session: 1,
                data: "TAK\r".into(),
            },
            Request::TerminalSecureInput {
                session: 1,
                data: SecureText::new("hunter2"),
            },
            Request::ResizeTerminal {
                session: 1,
                size: TerminalSize {
                    cols: 120,
                    rows: 40,
                },
            },
            Request::InterruptTerminal { session: 1 },
            Request::TerminateTerminal { session: 1 },
            Request::CloseTerminal { session: 1 },
            Request::ResolveTerminalProgram {
                program: "bonprix".into(),
            },
        ];
        for request in &requests {
            assert_eq!(request.since_protocol(), 23, "{}", request.name());
            assert!(request.validate().is_ok(), "{}", request.name());
            let json = serde_json::to_value(request).unwrap();
            let back: Request = serde_json::from_value(json).unwrap();
            assert_eq!(&back, request);
        }
        // The secret is on the wire (to the agent) but never in Debug.
        let debug = format!("{:?}", requests[5]);
        assert!(!debug.contains("hunter2"), "{debug}");
        let too_big = Request::TerminalInput {
            session: 1,
            data: "x".repeat(crate::terminal::MAX_INPUT + 1),
        };
        assert!(too_big.validate().is_err());
        let bad_size = Request::ResizeTerminal {
            session: 1,
            size: TerminalSize { cols: 0, rows: 0 },
        };
        assert!(bad_size.validate().is_err());
        // The event is for desktop clients of protocol 23 only.
        let event = AgentEvent::TerminalsChanged {
            sessions: Vec::new(),
        };
        assert!(event.desktop_only());
        assert!(event.clone().for_protocol(22).is_none());
        assert!(event.for_protocol(23).is_some());
    }

    #[test]
    fn interactive_workflows_need_protocol_24() {
        use deckpilot_core::{ExecutionState, ExecutionSummary};
        assert!(!Capability::of_protocol(23).contains(&Capability::InteractiveWorkflows));
        assert!(Capability::of_protocol(24).contains(&Capability::InteractiveWorkflows));
        assert_eq!(
            serde_json::to_value(Capability::InteractiveWorkflows).unwrap(),
            "interactiveWorkflows"
        );
        assert_eq!(Request::ListPendingInteractions.since_protocol(), 24);
        let answer: Request = serde_json::from_value(serde_json::json!({
            "type": "answerInteraction",
            "execution": ExecutionId::new().to_string(),
            "node": "attended",
            "answer": { "type": "yesNo", "value": true }
        }))
        .unwrap();
        assert_eq!(answer.since_protocol(), 24);
        assert_eq!(answer.name(), "answerInteraction");

        // The event is for desktop clients of protocol 24 only.
        let changed = AgentEvent::PendingInteractionsChanged { execution: None };
        assert!(changed.desktop_only());
        assert_eq!(changed.clone().for_protocol(23), None);
        assert_eq!(changed.clone().for_protocol(24), Some(changed));

        // Older clients see a paused run as running.
        let workflow = deckpilot_core::Workflow::new("Daily Scrum");
        let profile = deckpilot_core::Profile::new("Work");
        let mut record = deckpilot_core::ExecutionRecord::start(
            ExecutionId::new(),
            &workflow,
            &profile,
            deckpilot_core::ExecutionTrigger::App,
            1,
        );
        record.pause(Vec::new());
        let summary: ExecutionSummary = record.summary.clone();
        let list = Response::Executions {
            executions: vec![summary.clone()],
        };
        let Response::Executions { executions } = list.clone().for_protocol(23) else {
            panic!()
        };
        assert_eq!(executions[0].state, ExecutionState::Running);
        let Response::Executions { executions } = list.for_protocol(24) else {
            panic!()
        };
        assert_eq!(executions[0].state, ExecutionState::Waiting);
        let event = AgentEvent::ExecutionFinished { execution: summary };
        let Some(AgentEvent::ExecutionFinished { execution }) = event.for_protocol(5) else {
            panic!()
        };
        assert_eq!(execution.state, ExecutionState::Running);
    }

    #[test]
    fn the_tray_status_needs_protocol_22() {
        assert!(!Capability::of_protocol(21).contains(&Capability::TrayStatus));
        assert!(Capability::of_protocol(22).contains(&Capability::TrayStatus));
        assert_eq!(
            serde_json::to_value(Capability::TrayStatus).unwrap(),
            "trayStatus"
        );
        let status = |tray: Option<TrayState>| {
            let mut status: AgentStatus = serde_json::from_str(PREVIOUS_STATUS).unwrap();
            status.tray = tray;
            Box::new(status)
        };
        let gone = DeviceInfo {
            never_opened: true,
            ..device("C", ConnectionState::Disconnected, DeviceAvailability::Busy)
        };

        // Protocol 22 gets the field, in getStatus and in state events.
        let response = Response::Status {
            status: status(Some(TrayState::NoHost)),
        };
        assert_eq!(response.clone().for_protocol(22), response);
        let Response::Status { status: sent } = &response else {
            unreachable!()
        };
        assert_eq!(serde_json::to_value(sent).unwrap()["tray"], "noHost");
        let event = AgentEvent::State {
            status: status(Some(TrayState::Unavailable)),
        };
        assert_eq!(event.clone().for_protocol(22), Some(event.clone()));

        // Protocol 21: no field, devices unchanged.
        let mut with_device = status(Some(TrayState::Shown));
        with_device.devices = vec![gone.clone()];
        let mut expected = with_device.clone();
        expected.tray = None;
        assert_eq!(
            AgentEvent::State {
                status: with_device.clone()
            }
            .for_protocol(21),
            Some(AgentEvent::State {
                status: expected.clone()
            })
        );
        assert_eq!(
            Response::Status {
                status: with_device.clone()
            }
            .for_protocol(21),
            Response::Status { status: expected }
        );
        let json = serde_json::to_value(&*status(None)).unwrap();
        assert!(json.get("tray").is_none());

        // Protocol 20: neither the tray nor the device states.
        let mut old = with_device.clone();
        old.tray = None;
        old.devices = Vec::new();
        assert_eq!(
            AgentEvent::State {
                status: with_device.clone()
            }
            .for_protocol(20),
            Some(AgentEvent::State {
                status: old.clone()
            })
        );
        assert_eq!(
            Response::Status {
                status: with_device
            }
            .for_protocol(20),
            Response::Status { status: old }
        );
    }

    #[test]
    fn tray_states_read_from_any_agent() {
        // An older agent sends no field.
        let previous: AgentStatus = serde_json::from_str(PREVIOUS_STATUS).unwrap();
        assert_eq!(previous.tray, None);
        for (json, state) in [
            ("shown", TrayState::Shown),
            ("noHost", TrayState::NoHost),
            ("hostUnknown", TrayState::HostUnknown),
            ("unavailable", TrayState::Unavailable),
            ("disabled", TrayState::Disabled),
            // A state of a newer agent.
            ("hiddenByPolicy", TrayState::Unknown),
        ] {
            assert_eq!(
                serde_json::from_value::<TrayState>(json.into()).unwrap(),
                state
            );
        }
        assert!(TrayState::NoHost.is_missing());
        assert!(TrayState::Unavailable.is_missing());
        for state in [
            TrayState::Shown,
            TrayState::HostUnknown,
            TrayState::Disabled,
            TrayState::Unknown,
        ] {
            assert!(!state.is_missing(), "{state:?}");
        }
    }

    #[test]
    fn an_older_agent_sends_no_availability_and_a_newer_state_reads_as_unknown() {
        let json = serde_json::json!({
            "id": {"model": "elgato.streamdeck.mk2", "serial": "A"},
            "modelName": "Stream Deck MK.2",
            "state": "disconnected",
            "layout": {"type": "missing"},
            "page": null,
            "source": "elgato-hid"
        });
        let info: DeviceInfo = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(info.availability, None);
        let mut newer = json;
        newer["availability"] = "somethingNew".into();
        let info: DeviceInfo = serde_json::from_value(newer).unwrap();
        assert_eq!(info.availability, Some(DeviceAvailability::Unknown));
    }

    #[test]
    fn the_previous_layout_of_a_device_is_optional() {
        let json = serde_json::json!({
            "id": {"model": "elgato.streamdeck.mk2", "serial": "A"},
            "modelName": "Stream Deck MK.2",
            "state": "connected",
            "layout": {"type": "missing"},
            "page": null,
            "source": "mock"
        });
        // From an agent before shared layouts.
        let info: DeviceInfo = serde_json::from_value(json).unwrap();
        assert_eq!(info.previous_layout, None);
        assert!(
            serde_json::to_value(&info)
                .unwrap()
                .get("previousLayout")
                .is_none()
        );
        let layout = LayoutId::new();
        let with = DeviceInfo {
            previous_layout: Some(layout),
            ..info
        };
        assert_eq!(
            serde_json::to_value(&with).unwrap()["previousLayout"],
            layout.to_string()
        );
    }

    #[test]
    fn execution_events_need_protocol_5() {
        let event = AgentEvent::ExecutionProgress {
            execution: ExecutionId::new(),
            event: ExecutionEvent::NodeStarted {
                node: deckpilot_core::graph::NodeId::new("build").unwrap(),
            },
            completed: 0,
            total: 3,
        };
        assert_eq!(event.since_protocol(), 5);
        assert_eq!(AgentEvent::ShowWindow.since_protocol(), 1);
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "executionProgress");
        assert_eq!(json["event"]["type"], "nodeStarted");
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one case per request
    fn plugins_need_protocol_10() {
        use crate::plugins::{PluginInstallSource, PluginStage, PluginState};
        assert!(!Capability::of_protocol(9).contains(&Capability::Plugins));
        assert!(Capability::of_protocol(10).contains(&Capability::Plugins));
        assert_eq!(
            serde_json::to_value(Capability::Plugins).unwrap(),
            "plugins"
        );
        for (json, name) in [
            (
                serde_json::json!({"type": "getPluginRuntime"}),
                "getPluginRuntime",
            ),
            (serde_json::json!({"type": "listPlugins"}), "listPlugins"),
            (
                serde_json::json!({"type": "getPlugin", "plugin": "acme.hello-weather"}),
                "getPlugin",
            ),
            (
                serde_json::json!({"type": "listAvailablePlugins"}),
                "listAvailablePlugins",
            ),
            (
                serde_json::json!({"type": "installPlugin",
                    "source": {"type": "registry", "plugin": "acme.hello-weather"},
                    "consent": ["network:api.open-meteo.com"]}),
                "installPlugin",
            ),
            (
                serde_json::json!({"type": "installPlugin",
                    "source": {"type": "file", "path": "/tmp/a.dpplugin"}}),
                "installPlugin",
            ),
            (
                serde_json::json!({"type": "enablePlugin", "plugin": "acme.x", "consent": []}),
                "enablePlugin",
            ),
            (
                serde_json::json!({"type": "disablePlugin", "plugin": "acme.x"}),
                "disablePlugin",
            ),
            (
                serde_json::json!({"type": "grantPluginPermissions", "plugin": "acme.x",
                    "permissions": ["notifications"]}),
                "grantPluginPermissions",
            ),
            (
                serde_json::json!({"type": "revokePluginPermission", "plugin": "acme.x",
                    "permission": "notifications"}),
                "revokePluginPermission",
            ),
            (
                serde_json::json!({"type": "updatePlugin", "plugin": "acme.x"}),
                "updatePlugin",
            ),
            (
                serde_json::json!({"type": "approvePluginUpdate", "plugin": "acme.x",
                    "consent": ["notifications"]}),
                "approvePluginUpdate",
            ),
            (
                serde_json::json!({"type": "declinePluginUpdate", "plugin": "acme.x"}),
                "declinePluginUpdate",
            ),
            (
                serde_json::json!({"type": "rollbackPlugin", "plugin": "acme.x"}),
                "rollbackPlugin",
            ),
            (
                serde_json::json!({"type": "uninstallPlugin", "plugin": "acme.x"}),
                "uninstallPlugin",
            ),
            (
                serde_json::json!({"type": "invokePluginAction", "plugin": "acme.x",
                    "action": "greet", "params": {"name": "Ada", "count": 2}}),
                "invokePluginAction",
            ),
        ] {
            let request: Request = serde_json::from_value(json).unwrap();
            assert_eq!(request.since_protocol(), 10, "{name}");
            assert_eq!(request.name(), name);
            request.validate().unwrap();
        }
        assert_eq!(
            Request::SubscribePluginEvents {
                migrations: false,
                features: Vec::new(),
            }
            .since_protocol(),
            10
        );
        let message = ServerMessage::PluginEvent {
            event: crate::plugins::PluginEvent::Progress {
                plugin: "acme.x".into(),
                operation: crate::plugins::PluginOperation::Install,
                stage: PluginStage::Verifying,
                message: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&message).unwrap(),
            serde_json::json!({"type": "pluginEvent", "event": {"type": "progress",
                "plugin": "acme.x", "operation": "install", "stage": "verifying"}})
        );
        let changed: crate::plugins::PluginEvent =
            serde_json::from_value(serde_json::json!({"type": "changed", "plugin": "acme.x",
                "state": "enabled"}))
            .unwrap();
        assert_eq!(
            changed,
            crate::plugins::PluginEvent::Changed {
                plugin: "acme.x".into(),
                state: Some(PluginState::Enabled)
            }
        );
        // Bounds are checked before the agent sees a request.
        let long = "a".repeat(crate::plugins::MAX_PLUGIN_TEXT + 1);
        for bad in [
            Request::GetPlugin {
                plugin: long.clone(),
            },
            Request::GetPlugin {
                plugin: "acme x".into(),
            },
            Request::GetPluginPaged {
                plugin: "acme x".into(),
            },
            Request::GetPluginActions {
                plugin: long.clone(),
                from: 0,
            },
            Request::GetPluginActions {
                plugin: "acme.x".into(),
                from: crate::plugins::MAX_ACTION_INDEX + 1,
            },
            Request::GetPluginIcon {
                plugin: "acme.x".into(),
                offset: crate::plugins::MAX_ICON_BYTES as u64 + 1,
                navigation: None,
                asset: None,
            },
            Request::GetPluginIcon {
                plugin: "acme.x".into(),
                offset: 0,
                navigation: Some(crate::plugins::NavigationIconRef {
                    entry: "two words".into(),
                    theme: crate::plugins::NavigationIconTheme::Dark,
                }),
                asset: None,
            },
            Request::EnablePlugin {
                plugin: "acme.x".into(),
                consent: vec![String::new()],
            },
            Request::EnablePlugin {
                plugin: "acme.x".into(),
                consent: vec!["notifications".into(); crate::plugins::MAX_CONSENT_KEYS + 1],
            },
            Request::InstallPlugin {
                source: PluginInstallSource::File {
                    path: String::new(),
                },
                consent: vec![],
            },
            Request::InvokePluginAction {
                plugin: "acme.x".into(),
                action: "greet".into(),
                params: (0..=crate::plugins::MAX_ACTION_PARAMS)
                    .map(|i| (format!("p{i}"), serde_json::Value::Null))
                    .collect(),
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn error_reasons_are_optional_both_ways() {
        // A client of protocol 9 has no `reason` field and ignores it.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Protocol9Error {
            code: ErrorCode,
            message: String,
        }
        // An older agent's error parses; one without a reason serializes as
        // before, so older clients read it unchanged.
        let old: IpcError = serde_json::from_str(r#"{"code":"failed","message":"m"}"#).unwrap();
        assert_eq!(old, IpcError::new(ErrorCode::Failed, "m"));
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"code":"failed","message":"m"}"#
        );
        let new = IpcError::new(ErrorCode::Unsupported, "no plugins")
            .with_reason(crate::plugins::reason::PLUGINS_UNAVAILABLE);
        let json = serde_json::to_value(&new).unwrap();
        assert_eq!(json["reason"], "pluginsUnavailable");
        serde_json::from_value::<Protocol9Error>(json).unwrap();
    }

    #[test]
    fn plugin_data_requests_are_additive_and_never_show_a_secret() {
        use crate::plugins::{PluginRetention, PluginSecret};
        // `uninstallPlugin` without `keep` keeps its original form.
        let old = r#"{"type":"uninstallPlugin","plugin":"acme.x"}"#;
        let parsed: Request = serde_json::from_str(old).unwrap();
        assert_eq!(
            parsed,
            Request::UninstallPlugin {
                plugin: "acme.x".into(),
                keep: PluginRetention::default()
            }
        );
        assert_eq!(serde_json::to_string(&parsed).unwrap(), old);
        let keeping: Request = serde_json::from_str(
            r#"{"type":"uninstallPlugin","plugin":"acme.x","keep":{"credentials":true}}"#,
        )
        .unwrap();
        assert!(matches!(
            keeping,
            Request::UninstallPlugin {
                keep: PluginRetention {
                    credentials: true,
                    settings: false
                },
                ..
            }
        ));
        let set = Request::SetPluginCredential {
            plugin: "acme.x".into(),
            key: "token".into(),
            secret: PluginSecret::new("s3cret-value"),
        };
        assert_eq!(set.since_protocol(), 10);
        set.validate().unwrap();
        assert!(!format!("{set:?}").contains("s3cret-value"));
        let empty = Request::SetPluginCredential {
            plugin: "acme.x".into(),
            key: "token".into(),
            secret: PluginSecret::new(""),
        };
        assert!(empty.validate().is_err());
        let too_many = Request::SetPluginSettings {
            plugin: "acme.x".into(),
            values: (0..=crate::plugins::MAX_SETTINGS_VALUES)
                .map(|i| (format!("s{i}"), serde_json::Value::Null))
                .collect(),
        };
        assert!(too_many.validate().is_err());
        for request in [
            Request::ListKnownPlugins,
            Request::GetPluginSettings {
                plugin: "acme.x".into(),
            },
            Request::ListPluginCredentials {
                plugin: "acme.x".into(),
            },
        ] {
            assert_eq!(request.since_protocol(), 10);
        }
    }

    #[test]
    fn subscribing_to_migration_events_is_additive() {
        // The request an app before migration events sends, and what an
        // app that does not ask for them still sends, are the original.
        let plain = Request::SubscribePluginEvents {
            migrations: false,
            features: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::json!({"type": "subscribePluginEvents"})
        );
        let parsed: Request =
            serde_json::from_value(serde_json::json!({"type": "subscribePluginEvents"})).unwrap();
        assert_eq!(parsed, plain);
        let with = Request::SubscribePluginEvents {
            migrations: true,
            features: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&with).unwrap(),
            serde_json::json!({"type": "subscribePluginEvents", "migrations": true})
        );
        assert_eq!(with.name(), "subscribePluginEvents");
        assert_eq!(with.since_protocol(), 10);
        // Only connections that asked receive migration events.
        let event = crate::plugins::PluginEvent::MigrationChanged {
            module: "github".into(),
            plugin: "deckpilot.github".into(),
            phase: crate::plugins::MigrationPhase::AwaitingConsent,
        };
        assert!(!event.delivered(false, true));
        assert!(event.delivered(true, false));
        let changed = crate::plugins::PluginEvent::Changed {
            plugin: "acme.x".into(),
            state: None,
        };
        assert!(changed.delivered(false, false));
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"type": "migrationChanged", "module": "github",
                "plugin": "deckpilot.github", "phase": "awaitingConsent"})
        );
    }

    #[test]
    fn plugin_dialogs_are_protocol_12_and_announced() {
        use crate::plugin_dialogs::{AppCancelReason, DialogAnswer, DialogCloseReason, FEATURE};
        assert_eq!(FEATURE, crate::plugins::feature::PLUGIN_DIALOGS);
        assert!(!Capability::of_protocol(11).contains(&Capability::PluginDialogs));
        assert!(Capability::of_protocol(12).contains(&Capability::PluginDialogs));
        assert_eq!(
            serde_json::to_value(Capability::PluginDialogs).unwrap(),
            "pluginDialogs"
        );

        // The announcement is an optional addition to the protocol 10
        // subscription: an agent of protocol 11 ignores it.
        let announcing = Request::SubscribePluginEvents {
            migrations: false,
            features: vec![FEATURE.into()],
        };
        assert_eq!(
            serde_json::to_value(&announcing).unwrap(),
            serde_json::json!({"type": "subscribePluginEvents", "features": ["pluginDialogs"]})
        );
        assert_eq!(announcing.since_protocol(), 10);

        let answer: Request = serde_json::from_value(serde_json::json!({
            "type": "answerPluginDialog", "dialog": "9f2c41", "plugin": "acme.repo",
            "answer": {"outcome": "cancelled"}
        }))
        .unwrap();
        assert_eq!(answer.since_protocol(), 12);
        assert_eq!(answer.name(), "answerPluginDialog");
        assert!(answer.validate().is_ok());
        assert!(matches!(
            &answer,
            Request::AnswerPluginDialog {
                answer: DialogAnswer::Cancelled {
                    reason: AppCancelReason::User
                },
                ..
            }
        ));
        let bad = Request::AnswerPluginDialog {
            dialog: "x/../y".into(),
            plugin: "acme.repo".into(),
            answer: DialogAnswer::Cancelled {
                reason: AppCancelReason::User,
            },
        };
        assert!(bad.validate().is_err());

        // Dialog events reach only connections that announced the feature.
        let closed = crate::plugins::PluginEvent::DialogClosed {
            dialog: "9f2c41".into(),
            plugin: "acme.repo".into(),
            reason: DialogCloseReason::PluginStopped,
        };
        assert!(!closed.delivered(true, false));
        assert!(closed.delivered(false, true));
        assert_eq!(
            serde_json::to_value(&closed).unwrap(),
            serde_json::json!({"type": "dialogClosed", "dialog": "9f2c41",
                "plugin": "acme.repo", "reason": "pluginStopped"})
        );
    }

    #[test]
    fn live_preview_is_protocol_16() {
        use crate::live_preview::{EditorNavigation, LayoutPatch, LivePreviewEvent};
        assert!(!Capability::of_protocol(15).contains(&Capability::LivePreview));
        assert!(Capability::of_protocol(16).contains(&Capability::LivePreview));
        assert_eq!(
            serde_json::to_value(Capability::LivePreview).unwrap(),
            "livePreview"
        );
        let device = DeviceId {
            model: deckpilot_device::DeviceModelId::new("elgato.stream-deck-mk2"),
            serial: "MOCK-1".into(),
        };
        let layout = LayoutId::new();
        let requests = [
            Request::BeginLivePreview {
                device: device.clone(),
                profile: ProfileId::new(),
                layout,
                navigation: None,
            },
            Request::ApplyLivePreview {
                session: 1,
                revision: 2,
                part: Box::default(),
                last: true,
            },
            Request::NavigateLivePreview {
                session: 1,
                navigation: EditorNavigation::LayoutBack,
            },
            Request::EndLivePreview { session: 1 },
            Request::InspectMockDevice {
                device: device.clone(),
            },
        ];
        for request in &requests {
            assert_eq!(request.since_protocol(), 16, "{}", request.name());
            assert!(request.validate().is_ok(), "{}", request.name());
            let json = serde_json::to_value(request).unwrap();
            assert_eq!(&serde_json::from_value::<Request>(json).unwrap(), request);
        }
        let names: Vec<String> = requests.iter().map(Request::name).collect();
        assert_eq!(
            names,
            [
                "beginLivePreview",
                "applyLivePreview",
                "navigateLivePreview",
                "endLivePreview",
                "inspectMockDevice"
            ]
        );
        // `navigation` and `last` are left out when absent.
        let begin = serde_json::to_value(&requests[0]).unwrap();
        assert!(begin.get("navigation").is_none());
        let apply = serde_json::to_value(Request::ApplyLivePreview {
            session: 1,
            revision: 2,
            part: Box::new(LayoutPatch::default()),
            last: false,
        })
        .unwrap();
        assert!(apply.get("last").is_none());
        // Bounds.
        let empty = Request::NavigateLivePreview {
            session: 1,
            navigation: EditorNavigation::Show {
                layout,
                stack: Vec::new(),
            },
        };
        assert!(empty.validate().is_err());
        let deep = Request::NavigateLivePreview {
            session: 1,
            navigation: EditorNavigation::Show {
                layout,
                stack: vec![PageId::new(); crate::live_preview::MAX_STACK + 1],
            },
        };
        assert!(deep.validate().is_err());
        let no_serial = Request::InspectMockDevice {
            device: DeviceId {
                serial: String::new(),
                ..device
            },
        };
        assert!(no_serial.validate().is_err());
        let message = ServerMessage::LivePreview {
            event: LivePreviewEvent::Ended {
                session: 4,
                reason: crate::live_preview::EndReason::Replaced,
            },
        };
        assert_eq!(
            serde_json::to_value(&message).unwrap(),
            serde_json::json!({"type": "livePreview",
                "event": {"type": "ended", "session": 4, "reason": "replaced"}})
        );
    }

    #[test]
    fn restoring_a_bundled_plugin_is_protocol_15() {
        assert!(!Capability::of_protocol(14).contains(&Capability::RestoreBundled));
        assert!(Capability::of_protocol(15).contains(&Capability::RestoreBundled));
        assert_eq!(
            serde_json::to_value(Capability::RestoreBundled).unwrap(),
            "restoreBundled"
        );
        let wire = serde_json::json!({"type": "restoreBundledPlugin",
            "plugin": "deckpilot.notifications"});
        let request: Request = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            request,
            Request::RestoreBundledPlugin {
                plugin: "deckpilot.notifications".into()
            }
        );
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
        assert_eq!(request.since_protocol(), 15);
        assert_eq!(request.name(), "restoreBundledPlugin");
        assert!(request.validate().is_ok());
        let empty = Request::RestoreBundledPlugin {
            plugin: String::new(),
        };
        assert!(empty.validate().is_err());
        // `restorable` is left out when false, so known plugins of other
        // agents read as before.
        let known = plugins::KnownPlugin {
            id: "deckpilot.notifications".into(),
            name: "Notifications".into(),
            publisher: "deckpilot".into(),
            namespace: "plugins.deckpilot.notifications".into(),
            last_version: "1.0.0".into(),
            installed: false,
            first_seen_at: 1,
            last_seen_at: 2,
            restorable: false,
        };
        let json = serde_json::to_value(&known).unwrap();
        assert!(json.get("restorable").is_none());
        let read: plugins::KnownPlugin = serde_json::from_value(json).unwrap();
        assert!(!read.restorable);
        let restorable = plugins::KnownPlugin {
            restorable: true,
            ..known
        };
        assert_eq!(
            serde_json::to_value(&restorable).unwrap()["restorable"],
            true
        );
    }

    #[test]
    fn the_bundled_catalog_is_a_feature_of_protocol_10() {
        let list: Request =
            serde_json::from_value(serde_json::json!({"type": "listBundledPlugins"})).unwrap();
        assert_eq!(list, Request::ListBundledPlugins);
        assert_eq!(list.since_protocol(), 10);
        let wire = serde_json::json!({"type": "installBundledPlugin",
            "plugin": "deckpilot.projects"});
        let install: Request = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            install,
            Request::InstallBundledPlugin {
                plugin: "deckpilot.projects".into()
            }
        );
        assert_eq!(serde_json::to_value(&install).unwrap(), wire);
        assert_eq!(install.since_protocol(), 10);
        assert_eq!(install.name(), "installBundledPlugin");
        assert!(install.validate().is_ok());
        assert!(
            Request::InstallBundledPlugin {
                plugin: String::new()
            }
            .validate()
            .is_err()
        );
        let entry = plugins::BundledPlugin {
            id: "deckpilot.projects".into(),
            version: "0.1.1".into(),
            class: plugins::BundledClass::Migration,
            status: plugins::BundledStatus::Available,
            reason: None,
            installed_version: None,
            installable: true,
            listing: None,
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"id": "deckpilot.projects", "version": "0.1.1",
                "class": "migration", "status": "available", "installable": true})
        );
        // A status of a newer agent reads as unknown, not as an error.
        let newer: plugins::BundledPlugin = serde_json::from_value(serde_json::json!({
            "id": "deckpilot.projects", "version": "0.1.1", "class": "default",
            "status": "somethingNew"}))
        .unwrap();
        assert_eq!(newer.status, plugins::BundledStatus::Unknown);
        assert!(!newer.installable);
    }

    #[test]
    fn simulated_presses_are_protocol_14() {
        use crate::simulation::{PressKind, SimulationOutcome};
        assert!(!Capability::of_protocol(13).contains(&Capability::SimulateInput));
        assert!(Capability::of_protocol(14).contains(&Capability::SimulateInput));
        assert_eq!(
            serde_json::to_value(Capability::SimulateInput).unwrap(),
            "simulateInput"
        );
        let device = serde_json::json!({"model": "elgato.stream-deck-mk2", "serial": "MOCK-1"});
        let (profile, layout, page) = (ProfileId::new(), LayoutId::new(), PageId::new());
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "simulatePress", "device": device, "profile": profile, "layout": layout,
            "page": page, "control": {"kind": "key", "index": 3}, "kind": "double"
        }))
        .unwrap();
        let Request::SimulatePress {
            kind, confirmed, ..
        } = &request
        else {
            panic!("{request:?}");
        };
        assert_eq!((*kind, *confirmed), (PressKind::Double, false));
        assert_eq!(request.since_protocol(), 14);
        assert_eq!(request.name(), "simulatePress");
        assert!(request.validate().is_ok());
        // `confirmed` is left out when false, so the request stays minimal.
        assert!(
            serde_json::to_value(&request)
                .unwrap()
                .get("confirmed")
                .is_none()
        );
        let mut empty = serde_json::to_value(&request).unwrap();
        empty["device"]["serial"] = "".into();
        let empty: Request = serde_json::from_value(empty).unwrap();
        assert!(empty.validate().is_err());
        let answer = Response::SimulatedPress {
            outcome: SimulationOutcome::Ran {
                dispatched: vec![crate::simulation::SimulatedTrigger::Click],
            },
        };
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            serde_json::json!({"type": "simulatedPress",
                "outcome": {"status": "ran", "dispatched": ["click"]}})
        );
        // The older mock-only injection is unchanged.
        let inject: Request = serde_json::from_value(serde_json::json!({
            "type": "simulateInput", "device": device,
            "control": {"kind": "key", "index": 0}, "input": {"type": "press"}
        }))
        .unwrap();
        assert_eq!(inject.since_protocol(), 1);
    }

    #[test]
    fn the_locale_is_protocol_13_and_only_a_tag() {
        assert!(!Capability::of_protocol(12).contains(&Capability::Locale));
        assert!(Capability::of_protocol(13).contains(&Capability::Locale));
        assert_eq!(serde_json::to_value(Capability::Locale).unwrap(), "locale");
        let request: Request =
            serde_json::from_value(serde_json::json!({"type": "setLocale", "locale": "pl-PL"}))
                .unwrap();
        assert_eq!(request.since_protocol(), 13);
        assert_eq!(request.name(), "setLocale");
        assert!(request.validate().is_ok());
        for good in ["en", "pl", "pl-PL", "pl_PL", "zh-Hant-TW", "es-419"] {
            assert!(is_locale_tag(good), "{good}");
        }
        for bad in [
            "",
            "p",
            "polish",
            "pl-",
            "en-US-u-ca-x",
            "pl PL",
            "../en",
            "pl.UTF-8",
            "pl-PL-PL-PL",
            "en-US-POSIX",
        ] {
            assert!(!is_locale_tag(bad), "{bad}");
            assert!(
                Request::SetLocale { locale: bad.into() }
                    .validate()
                    .is_err(),
                "{bad}"
            );
        }
        // An older agent's status has no locale; the field is optional.
        let status: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/agent-0.5.0-2-status.json"))
                .unwrap();
        let status: AgentStatus = serde_json::from_value(status).unwrap();
        assert_eq!(status.locale, None);
        assert!(
            serde_json::to_value(&status)
                .unwrap()
                .get("locale")
                .is_none()
        );
        assert_eq!(crate::plugins::feature::LOCALE, "locale");
    }

    #[test]
    fn user_origin_requests_are_bounded() {
        // User-entered origins (G2).
        for (json, name) in [
            (
                serde_json::json!({"type": "grantPluginUserOrigin", "plugin": "acme.forge",
                    "setting": "apiUrl", "origin": "https://ghe.example.com/api/v3"}),
                "grantPluginUserOrigin",
            ),
            (
                serde_json::json!({"type": "grantPluginUserOrigin", "plugin": "acme.forge",
                    "setting": "apiUrl", "origin": "https://10.0.0.5",
                    "privateNetwork": true}),
                "grantPluginUserOrigin",
            ),
            (
                serde_json::json!({"type": "revokePluginUserOrigin", "plugin": "acme.forge",
                    "setting": "apiUrl"}),
                "revokePluginUserOrigin",
            ),
        ] {
            let request: Request = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(request.since_protocol(), 10, "{name}");
            assert_eq!(request.name(), name);
            request.validate().unwrap();
            assert_eq!(serde_json::to_value(&request).unwrap(), json);
        }
        let grant = |setting: &str, origin: &str| {
            Request::GrantPluginUserOrigin {
                plugin: "acme.forge".into(),
                setting: setting.into(),
                origin: origin.into(),
                private_network: false,
            }
            .validate()
        };
        assert!(grant("apiUrl", "").is_err());
        assert!(grant("apiUrl", "https://ghe.example.com/a b").is_err());
        assert!(grant("apiUrl", &format!("https://{}", "a".repeat(2048))).is_err());
        assert!(grant("api url", "https://ghe.example.com").is_err());
        assert!(grant("", "https://ghe.example.com").is_err());
        // The private network is never assumed.
        let parsed: Request = serde_json::from_value(serde_json::json!({
            "type": "grantPluginUserOrigin", "plugin": "acme.forge", "setting": "apiUrl",
            "origin": "https://10.0.0.5"
        }))
        .unwrap();
        assert!(matches!(
            parsed,
            Request::GrantPluginUserOrigin {
                private_network: false,
                ..
            }
        ));
    }

    #[test]
    fn module_migration_requests_are_bounded() {
        for (json, name) in [
            (
                serde_json::json!({"type": "listModuleMigrations"}),
                "listModuleMigrations",
            ),
            (
                serde_json::json!({"type": "decideModuleMigration", "module": "github",
                    "approve": ["credentials:token"], "decline": ["network:10.0.0.1"]}),
                "decideModuleMigration",
            ),
            (
                serde_json::json!({"type": "retryModuleMigration", "module": "github"}),
                "retryModuleMigration",
            ),
        ] {
            let request: Request = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(request.since_protocol(), 10, "{name}");
            assert_eq!(request.name(), name);
            request.validate().unwrap();
            assert_eq!(serde_json::to_value(&request).unwrap(), json);
        }
        let decide = |module: &str, approve: &[&str], decline: &[&str]| {
            Request::DecideModuleMigration {
                module: module.into(),
                approve: approve.iter().map(|s| (*s).to_owned()).collect(),
                decline: decline.iter().map(|s| (*s).to_owned()).collect(),
            }
            .validate()
        };
        // Approving one item only is a decision too.
        decide("github", &["credentials:token"], &[]).unwrap();
        assert!(decide("github", &[], &[]).is_err(), "nothing decided");
        assert!(
            decide("github", &["credentials:token"], &["credentials:token"]).is_err(),
            "both"
        );
        assert!(
            decide("deckpilot.github", &["x"], &[]).is_err(),
            "a plugin id"
        );
        assert!(decide("", &["x"], &[]).is_err());
        assert!(decide(&"m".repeat(65), &["x"], &[]).is_err());
        assert!(decide("github", &["has space"], &[]).is_err());
        let many: Vec<String> = (0..=crate::plugins::MAX_MIGRATION_ITEMS)
            .map(|i| format!("k{i}"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(decide("github", &many, &[]).is_err());
        assert!(
            Request::RetryModuleMigration {
                module: "Git Hub".into()
            }
            .validate()
            .is_err()
        );
    }

    /// Every answer that can carry a variable's value or type, with an
    /// `argv` in each place it can be: below protocol 25 none of them
    /// carries `argv` any more (a client of 24 does not know the tag), and
    /// the new reasons are `noValue`. The answers are found by the types
    /// they hold (`CatalogEntry`, `ReferenceStatus`, `DisplayText`, a
    /// `Project` with its own values); no other answer or event holds a
    /// `VariableValue` or a `VariableType`.
    #[test]
    #[allow(clippy::too_many_lines)] // Every answer that can hold a value, one by one.
    fn no_answer_carries_argv_to_a_client_before_protocol_25() {
        use deckpilot_core::variables::project_variables::ProjectVariableKey;
        use deckpilot_core::variables::{
            CatalogEntry, DisplayText, MissingReason, ReferenceAvailability, ReferencePreview,
            ReferenceStatus, UnresolvedReason, UnresolvedReference, ValueSource, VariableGroup,
            VariableRef, VariableType, VariableValue,
        };
        let argv = VariableValue::Argv(vec!["bonprix".into(), "status".into()]);
        let mut project =
            deckpilot_core::Project::new(deckpilot_core::ProjectKey::new("FRG").unwrap(), "FRG");
        project
            .variables
            .insert(ProjectVariableKey::new("command").unwrap(), argv.clone());
        let preview = |status| ReferencePreview {
            reference: "projects.current.command".into(),
            status,
        };
        let mut status: Box<AgentStatus> = Box::new(serde_json::from_str(PREVIOUS_STATUS).unwrap());
        status.active_project = Some(project.clone());
        let responses = [
            Response::Variables {
                entries: vec![CatalogEntry {
                    reference: VariableRef::parse("projects.current.command").unwrap(),
                    label: "Command".into(),
                    description: String::new(),
                    group: VariableGroup::Project,
                    value_type: VariableType::Argv,
                    scope: None,
                    module: None,
                    sensitive: false,
                    dynamic: true,
                    availability: ReferenceAvailability::Available,
                    owner: None,
                    read_only: true,
                    deprecated: None,
                    declared_scope: None,
                    members: Vec::new(),
                    map_keys: Vec::new(),
                    members_only: false,
                    member_of: None,
                }],
            },
            Response::ReferencePreviews {
                previews: vec![
                    preview(ReferenceStatus::Resolved {
                        value: argv.clone(),
                        source: ValueSource::Default,
                    }),
                    preview(ReferenceStatus::Redacted {
                        value_type: VariableType::Argv,
                        source: ValueSource::Default,
                    }),
                    preview(ReferenceStatus::TypeMismatch {
                        found: VariableType::Argv,
                    }),
                    preview(ReferenceStatus::Missing {
                        reason: MissingReason::RequiredWithoutValue,
                    }),
                    preview(ReferenceStatus::Missing {
                        reason: MissingReason::InvalidValue,
                    }),
                ],
            },
            Response::DisplayTemplates {
                texts: vec![crate::display_templates::ResolvedDisplayTemplate {
                    template: "{{ projects.current.command }}".into(),
                    display: DisplayText {
                        text: "-".into(),
                        unresolved: vec![
                            UnresolvedReference {
                                reference: "projects.current.command".into(),
                                reason: UnresolvedReason::NotText {
                                    found: VariableType::Argv,
                                },
                            },
                            UnresolvedReference {
                                reference: "projects.current.token".into(),
                                reason: UnresolvedReason::Missing {
                                    missing: MissingReason::RequiredWithoutValue,
                                },
                            },
                        ],
                        ..DisplayText::default()
                    },
                }],
            },
            Response::ActiveProject {
                project: Some(project.clone()),
            },
            Response::Status {
                status: status.clone(),
            },
        ];
        for response in responses {
            let current = serde_json::to_string(&response.clone().for_protocol(25)).unwrap();
            assert!(
                current.contains("argv") || current.contains("requiredWithoutValue"),
                "{current}"
            );
            let old = serde_json::to_string(&response.for_protocol(24)).unwrap();
            for new in ["\"argv\"", "requiredWithoutValue", "invalidValue"] {
                assert!(!old.contains(new), "{new} reaches protocol 24: {old}");
            }
            // An older client reads it.
            let _: Response = serde_json::from_str(&old).unwrap();
        }
        // The same status in a state event.
        let event = AgentEvent::State { status };
        let current = serde_json::to_string(&event.clone().for_protocol(25).unwrap()).unwrap();
        assert!(current.contains("\"argv\""), "{current}");
        let old = serde_json::to_string(&event.for_protocol(24).unwrap()).unwrap();
        assert!(!old.contains("\"argv\""), "{old}");
    }

    /// Protocol 27: an older peer gets the settings and the snapshot
    /// exactly as it knew them, and a newer one everything.
    fn work_session_confirmation_is_protocol_27(profile: ProfileId) {
        use crate::work_session::{ElapsedFormat, WorkSessionSettings};
        use deckpilot_core::work_session::{
            CompletedSession, ConfirmationWindow, CountFrom, VerifyGesture, WorkSessionSnapshot,
            WorkSessionState,
        };
        assert_eq!(Capability::WorkSessionConfirmation.since_protocol(), 27);
        assert!(!Capability::of_protocol(26).contains(&Capability::WorkSessionConfirmation));
        assert!(Capability::of_protocol(27).contains(&Capability::WorkSessionConfirmation));
        let settings = WorkSessionSettings {
            profile,
            start_workflow: None,
            verification_workflow: None,
            approval_ttl_seconds: 600,
            review_gap_seconds: 900,
            elapsed_format: ElapsedFormat::Minutes,
            confirm_window_ms: Some(7_000),
            count_from: Some(CountFrom::Press),
            verify_gesture: Some(VerifyGesture::LongPress),
            updated_at_ms: Some(5),
        };
        let answer = Response::WorkSessionSettings {
            settings: Box::new(settings.clone()),
        };
        let json = |response: &Response| serde_json::to_value(response).unwrap();
        assert_eq!(
            json(&answer.clone().for_protocol(27))["settings"]["confirmWindowMs"],
            7_000
        );
        let old = json(&answer.clone().for_protocol(26));
        assert_eq!(
            old["settings"],
            serde_json::json!({
                "profile": profile, "startWorkflow": null, "verificationWorkflow": null,
                "approvalTtlSeconds": 600, "reviewGapSeconds": 900,
                "elapsedFormat": "minutes", "updatedAtMs": 5,
            })
        );
        let mut snapshot = WorkSessionSnapshot::idle(42);
        snapshot.state = WorkSessionState::ReadyToFinish;
        snapshot.counting = true;
        snapshot.waiting = true;
        snapshot.confirmation = Some(ConfirmationWindow {
            approval: deckpilot_core::VerificationId::new(),
            opened_at_ms: 40,
            deadline_ms: 5_040,
            window_ms: 5_000,
        });
        snapshot.completed = Some(CompletedSession {
            session: deckpilot_core::WorkSessionId::new(),
            elapsed_ms: 1,
            stopped_at_ms: 2,
        });
        let answer = Response::WorkSession {
            snapshot: Box::new(snapshot.clone()),
        };
        let new = json(&answer.clone().for_protocol(27));
        for field in ["counting", "confirmation", "completed", "waiting"] {
            assert!(new["snapshot"].get(field).is_some(), "{field}");
        }
        assert_eq!(
            json(&answer.for_protocol(26))["snapshot"],
            serde_json::json!({"state": "readyToFinish", "elapsedMs": 0, "asOfMs": 42})
        );
        let event = AgentEvent::WorkSessionChanged {
            snapshot: Box::new(snapshot),
        };
        let Some(AgentEvent::WorkSessionChanged { snapshot: old }) = event.clone().for_protocol(26)
        else {
            panic!("an older client still gets the event");
        };
        assert_eq!(
            (old.counting, old.confirmation, old.completed, old.waiting),
            (false, None, None, false)
        );
        let Some(AgentEvent::WorkSessionChanged { snapshot: new }) = event.for_protocol(27) else {
            panic!("the event");
        };
        assert!(new.counting && new.confirmation.is_some());
        // What a protocol 26 client sends still decodes, without the new
        // settings (the agent keeps what is stored).
        let old_save: Request = serde_json::from_value(serde_json::json!({
            "type": "saveWorkSessionSettings", "settings": {
                "profile": profile, "approvalTtlSeconds": 600, "reviewGapSeconds": 900,
            }
        }))
        .unwrap();
        let Request::SaveWorkSessionSettings { settings } = old_save else {
            panic!("save");
        };
        assert!(!settings.has_confirmation_settings());
    }

    /// Protocol 28: a client of 27 or older cannot parse the
    /// `workflow.trigger.…` references, so its catalog leaves them out (and
    /// still decodes), a preview of one is `invalid` as before, and the
    /// reason `noTriggerKey` is `noValue`; a client of 28 gets everything.
    #[test]
    fn the_trigger_context_needs_protocol_28() {
        use deckpilot_core::variables::{
            CatalogEntry, MissingReason, ReferenceAvailability, ReferencePreview, ReferenceStatus,
            SystemVariable, VariableGroup, VariableRef, VariableType,
        };
        assert_eq!(PROTOCOL_VERSION, 28);
        assert_eq!(Capability::TriggerContext.since_protocol(), 28);
        assert!(!Capability::of_protocol(27).contains(&Capability::TriggerContext));
        assert!(Capability::of_protocol(28).contains(&Capability::TriggerContext));
        assert_eq!(
            serde_json::to_value(Capability::TriggerContext).unwrap(),
            "triggerContext"
        );
        let entry = |variable: SystemVariable| CatalogEntry {
            reference: VariableRef::System(variable),
            label: variable.path().into(),
            description: String::new(),
            group: VariableGroup::Workflow,
            value_type: VariableType::String,
            scope: None,
            module: None,
            sensitive: false,
            dynamic: true,
            availability: ReferenceAvailability::RuntimeOnly,
            owner: None,
            read_only: true,
            deprecated: None,
            declared_scope: None,
            members: Vec::new(),
            map_keys: Vec::new(),
            members_only: false,
            member_of: None,
        };
        let catalog = Response::Variables {
            entries: [SystemVariable::WorkflowExecutionId]
                .into_iter()
                .chain(SystemVariable::TRIGGER)
                .map(entry)
                .collect(),
        };
        let Response::Variables { entries } = catalog.clone().for_protocol(28) else {
            panic!()
        };
        assert_eq!(entries.len(), 1 + SystemVariable::TRIGGER.len());
        let old = catalog.for_protocol(27);
        let Response::Variables { entries } = &old else {
            panic!()
        };
        assert_eq!(
            entries
                .iter()
                .map(|e| e.reference.to_string())
                .collect::<Vec<_>>(),
            ["workflow.execution.id"]
        );
        let wire = serde_json::to_string(&old).unwrap();
        assert!(!wire.contains("workflow.trigger"), "{wire}");

        let previews = Response::ReferencePreviews {
            previews: vec![
                ReferencePreview {
                    reference: " workflow.trigger.key.id ".into(),
                    status: ReferenceStatus::UnavailableUntilRuntime,
                },
                ReferencePreview {
                    reference: "shared.team.name".into(),
                    status: ReferenceStatus::Missing {
                        reason: MissingReason::NoTriggerKey,
                    },
                },
            ],
        };
        assert_eq!(previews.clone().for_protocol(28), previews);
        let Response::ReferencePreviews { previews: old } = previews.for_protocol(27) else {
            panic!()
        };
        assert!(
            matches!(&old[0].status, ReferenceStatus::Invalid { message } if message.contains("workflow.trigger.key.id")),
            "{old:?}"
        );
        assert_eq!(
            old[1].status,
            ReferenceStatus::Missing {
                reason: MissingReason::NoValue
            }
        );
    }

    /// Protocol 26: a client of 25 or older cannot parse `workflow.state`,
    /// `workflow.revision` or a `workflow.vars.<key>` spelling (grammar
    /// revision 3), so its catalog leaves the first two out (and still
    /// decodes), and a preview of any of them is `invalid`, as its own
    /// agent answered; a client of 26 or 27 gets them, without the
    /// trigger context.
    #[test]
    fn the_run_state_and_revision_need_protocol_26() {
        use deckpilot_core::variables::{
            CatalogEntry, DECISION_WORKFLOWS_PROTOCOL, ReferenceAvailability, ReferencePreview,
            ReferenceStatus, SystemVariable, VariableGroup, VariableRef,
        };
        assert_eq!(DECISION_WORKFLOWS_PROTOCOL, 26);
        assert_eq!(crate::workflows::WORKFLOW_DECISIONS_PROTOCOL, 26);
        for variable in [
            SystemVariable::WorkflowState,
            SystemVariable::WorkflowRevision,
        ] {
            assert_eq!(variable.since_protocol(), 26, "{variable:?}");
        }
        let entry = |variable: SystemVariable| CatalogEntry {
            reference: VariableRef::System(variable),
            label: variable.path().into(),
            description: String::new(),
            group: VariableGroup::Workflow,
            value_type: variable.value_type(),
            scope: None,
            module: None,
            sensitive: false,
            dynamic: true,
            availability: ReferenceAvailability::RuntimeOnly,
            owner: None,
            read_only: true,
            deprecated: None,
            declared_scope: None,
            members: Vec::new(),
            map_keys: Vec::new(),
            members_only: false,
            member_of: None,
        };
        let catalog = Response::Variables {
            entries: [
                SystemVariable::WorkflowExecutionId,
                SystemVariable::WorkflowState,
                SystemVariable::WorkflowRevision,
                SystemVariable::TriggerType,
            ]
            .into_iter()
            .map(entry)
            .collect(),
        };
        let listed = |protocol: u32| {
            let old = catalog.clone().for_protocol(protocol);
            // What an older client receives still decodes.
            let wire = serde_json::to_string(&old).unwrap();
            assert_eq!(serde_json::from_str::<Response>(&wire).unwrap(), old);
            let Response::Variables { entries } = old else {
                panic!()
            };
            entries
                .iter()
                .map(|e| e.reference.to_string())
                .collect::<Vec<_>>()
        };
        let current = [
            "workflow.execution.id",
            "workflow.state",
            "workflow.revision",
        ];
        assert_eq!(listed(28).len(), 4);
        assert_eq!(listed(27), current);
        assert_eq!(listed(26), current);
        assert_eq!(listed(25), ["workflow.execution.id"]);
        assert_eq!(listed(24), ["workflow.execution.id"]);
        assert_eq!(listed(8), ["workflow.execution.id"]);
        let wire = serde_json::to_string(&catalog.clone().for_protocol(25)).unwrap();
        assert!(!wire.contains("workflow.state"), "{wire}");
        assert!(!wire.contains("workflow.revision"), "{wire}");

        let runtime = |reference: &str| ReferencePreview {
            reference: reference.into(),
            status: ReferenceStatus::UnavailableUntilRuntime,
        };
        let previews = Response::ReferencePreviews {
            previews: vec![
                runtime(" workflow.state "),
                runtime("workflow.revision"),
                runtime("workflow.vars.ticket"),
                runtime("steps.vars.output.ticket"),
                runtime("workflow.execution.id"),
            ],
        };
        assert_eq!(previews.clone().for_protocol(28), previews);
        assert_eq!(previews.clone().for_protocol(27), previews);
        assert_eq!(previews.clone().for_protocol(26), previews);
        let Response::ReferencePreviews { previews: old } = previews.for_protocol(25) else {
            panic!()
        };
        for (preview, name) in old[..3].iter().zip([
            "workflow.state",
            "workflow.revision",
            "workflow.vars.ticket",
        ]) {
            assert!(
                matches!(&preview.status, ReferenceStatus::Invalid { message } if message.contains(&format!("`{name}`"))),
                "{old:?}"
            );
        }
        assert_eq!(old[3].status, ReferenceStatus::UnavailableUntilRuntime);
        assert_eq!(old[4].status, ReferenceStatus::UnavailableUntilRuntime);
    }
}
