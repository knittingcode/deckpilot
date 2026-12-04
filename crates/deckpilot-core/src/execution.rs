//! Execution context handed to action handlers and the results they return.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    Capability, MachineConfig, MachineResourceBinding, Profile, Project, ProjectId, ResolveError,
    ResourceKind, ResourceRef,
};

/// Read-only view of everything an action may depend on at execution time.
///
/// Handlers never mutate state directly. Changes to the runtime context are
/// requested through [`ContextEffect`]s in the returned [`ActionResult`], which
/// keeps handlers deterministic and easy to test.
///
/// Access is limited by the [`Capability`]s of the module that provides the
/// handler: [`ExecutionContext::profile`] and [`ExecutionContext::project`]
/// require [`Capability::ProfileRead`], and [`ExecutionContext::resolve`]
/// requires [`Capability::MachineResources`]. The
/// [`ActionRegistry`](crate::ActionRegistry) applies the limits before it calls
/// a module's handler.
#[derive(Debug, Clone, Copy)]
pub struct ExecutionContext<'a> {
    profile: &'a Profile,
    project: Option<&'a Project>,
    machine: &'a MachineConfig,
    /// `None` means unrestricted (the core itself and trusted handlers).
    capabilities: Option<&'a BTreeSet<Capability>>,
    /// Cancellation and progress, when the action runs in a workflow.
    control: Option<&'a ExecutionControl<'a>>,
    /// Credentials stored on this computer.
    credentials: Option<&'a dyn crate::CredentialSource>,
    /// Shows notifications.
    notifier: Option<&'a dyn crate::notify::Notifier>,
    /// Starts terminal sessions.
    terminals: Option<&'a dyn crate::terminal::TerminalLauncher>,
    /// Starts and stops key effects (`docs/key-effects.md`).
    key_effects: Option<EffectSink<'a>>,
    /// The user's own key appearance profiles.
    effect_profiles: Option<ProfileSource<'a>>,
    /// Injected services and the context references are resolved in.
    dependencies: Option<(
        crate::variables::ExecutionDependencies<'a>,
        &'a crate::variables::ResolutionContext,
    )>,
    /// What started the run, when the caller said.
    origin: Option<RunOrigin>,
    /// Where each parameter value came from, when the engine resolved
    /// them ([`crate::resolution::Provenances`]).
    provenance: Option<&'a crate::resolution::Provenances>,
}

/// The key effects an [`ExecutionContext`] hands out.
#[derive(Clone, Copy)]
struct EffectSink<'a>(&'a dyn crate::key_effects::KeyEffects);

impl fmt::Debug for EffectSink<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyEffects")
    }
}

/// The user's effect profiles an [`ExecutionContext`] hands out.
#[derive(Clone, Copy)]
struct ProfileSource<'a>(&'a dyn crate::key_effects::EffectProfiles);

impl fmt::Debug for ProfileSource<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EffectProfiles")
    }
}

/// What started the run an action belongs to: the user directly (a key, a
/// gesture, the app), or a workflow and what started that. Actions that
/// may only act on the user's direct request (a plugin's `url.open`) read
/// it through [`ExecutionContext::origin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RunOrigin {
    /// A key, dial or touch control of a device, pressed.
    Key,
    /// A recognized gesture (double press, long press…) on a control.
    Gesture,
    /// The app: the editor or the Action Library.
    App,
    /// A plugin's own page in the app, trying one of its actions.
    Test,
    /// A node of a workflow run, started by `cause`.
    Workflow { cause: WorkflowCause },
    /// A press the configuration app simulated on a device's control
    /// (`simulatePress`, `docs/editor-navigation-and-simulation.md`). It
    /// runs the key's binding as a press would, but it is **not** user
    /// initiated: the user asked the app, not the device, so what may
    /// only act on a direct request (plugin dialogs, `url.open`) stays
    /// refused, and no permission is granted by it.
    Simulated,
}

/// What started a workflow run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowCause {
    /// The user: a key, a gesture or the app.
    User,
    /// One of the workflow's schedules.
    Schedule,
    /// A lifecycle event (a device connected, the project changed…).
    Event,
    /// The agent started (the `agentStarted` lifecycle event).
    Startup,
    /// A work session's start or end-verification workflow.
    WorkSession,
    /// A press the configuration app simulated (`simulatePress`); not the
    /// user's direct request. Older readers see [`Self::Other`].
    Simulated,
    /// Something else.
    #[serde(other)]
    Other,
}

impl WorkflowCause {
    /// The cause of a run recorded with `trigger` (and, for lifecycle
    /// events, `detail`, the event's name).
    pub fn of(trigger: crate::ExecutionTrigger, detail: Option<&str>) -> Self {
        use crate::ExecutionTrigger as T;
        match trigger {
            // A test run is started by the user in the editor.
            T::App | T::Device | T::Test => Self::User,
            T::Schedule => Self::Schedule,
            T::Lifecycle
                if detail == Some(crate::trigger::LifecycleEvent::AgentStarted.as_str()) =>
            {
                Self::Startup
            }
            T::Lifecycle | T::Event => Self::Event,
            T::WorkSession => Self::WorkSession,
            T::Simulated => Self::Simulated,
            T::Other => Self::Other,
        }
    }
}

impl RunOrigin {
    /// Whether the user started the run directly: a key, a gesture, the
    /// app, or a workflow the user started. Never a schedule, an event,
    /// the agent's start, a work session or a simulated press.
    pub fn is_user_initiated(self) -> bool {
        match self {
            Self::Key | Self::Gesture | Self::App | Self::Test => true,
            Self::Simulated => false,
            Self::Workflow { cause } => cause == WorkflowCause::User,
        }
    }
}

/// What kind of thing started a run, as its references read it
/// (`workflow.trigger.type`, `docs/variables.md`). Unlike [`RunOrigin`],
/// which says whether the user asked, this says how the run was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TriggerType {
    /// A press or release of a device's control (a raw edge).
    Key,
    /// A recognized gesture (click, double click, long press) on a control.
    Gesture,
    /// A press the configuration app simulated on a device's control.
    Simulated,
    /// The configuration app (Run, the Action Library).
    App,
    /// One of the workflow's schedules.
    Schedule,
    /// A lifecycle event (the agent started, a device connected…).
    Lifecycle,
    /// An event trigger (`calls.callEnded`, …).
    Event,
    /// A work session's start or end-verification workflow.
    WorkSession,
    /// A test run from the editor.
    Test,
    /// Something else, or a kind this version does not know.
    #[serde(other)]
    Other,
}

impl TriggerType {
    /// The value of `workflow.trigger.type`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Gesture => "gesture",
            Self::Simulated => "simulated",
            Self::App => "app",
            Self::Schedule => "schedule",
            Self::Lifecycle => "lifecycle",
            Self::Event => "event",
            Self::WorkSession => "workSession",
            Self::Test => "test",
            Self::Other => "other",
        }
    }

    /// The kind of a run recorded with `trigger`, when no control started
    /// it. A run recorded as started by a device without a captured key
    /// is a `key` run without key fields.
    pub fn of(trigger: crate::ExecutionTrigger) -> Self {
        use crate::ExecutionTrigger as T;
        match trigger {
            T::App => Self::App,
            T::Device => Self::Key,
            T::Schedule => Self::Schedule,
            T::Lifecycle => Self::Lifecycle,
            T::WorkSession => Self::WorkSession,
            T::Simulated => Self::Simulated,
            T::Event => Self::Event,
            T::Test => Self::Test,
            T::Other => Self::Other,
        }
    }

    /// The kind of a run started by `origin`; a workflow node inherits
    /// what started its run (its cause).
    pub fn of_origin(origin: RunOrigin) -> Self {
        match origin {
            RunOrigin::Key => Self::Key,
            RunOrigin::Gesture => Self::Gesture,
            RunOrigin::App => Self::App,
            RunOrigin::Test => Self::Test,
            RunOrigin::Simulated => Self::Simulated,
            RunOrigin::Workflow { cause } => match cause {
                WorkflowCause::User => Self::App,
                WorkflowCause::Schedule => Self::Schedule,
                WorkflowCause::Event => Self::Event,
                WorkflowCause::Startup => Self::Lifecycle,
                WorkflowCause::WorkSession => Self::WorkSession,
                WorkflowCause::Simulated => Self::Simulated,
                WorkflowCause::Other => Self::Other,
            },
        }
    }
}

/// Which input of the triggering control started the run
/// (`workflow.trigger.gesture`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TriggerGesture {
    /// A raw press edge.
    Press,
    /// A raw release edge.
    Release,
    Click,
    DoubleClick,
    LongPress,
}

impl TriggerGesture {
    /// The value of `workflow.trigger.gesture`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Release => "release",
            Self::Click => "click",
            Self::DoubleClick => "doubleClick",
            Self::LongPress => "longPress",
        }
    }

    /// The gesture of a raw input: a press or a release; none for a
    /// rotation or a touch.
    pub fn of_input(input: deckpilot_device::ControlInput) -> Option<Self> {
        match input {
            deckpilot_device::ControlInput::Press => Some(Self::Press),
            deckpilot_device::ControlInput::Release => Some(Self::Release),
            _ => None,
        }
    }
}

impl From<crate::gesture::Gesture> for TriggerGesture {
    fn from(gesture: crate::gesture::Gesture) -> Self {
        match gesture {
            crate::gesture::Gesture::Click => Self::Click,
            crate::gesture::Gesture::DoubleClick => Self::DoubleClick,
            crate::gesture::Gesture::LongPress => Self::LongPress,
        }
    }
}

/// The control that started a run, and where it was, captured when its
/// input was dispatched and never resolved again: a later page, layout or
/// profile change does not move it to another key, and identical
/// positions on two devices are two different keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerKey {
    pub device: deckpilot_device::DeviceId,
    pub control: deckpilot_device::ControlId,
    pub profile: crate::ProfileId,
    pub layout: crate::LayoutId,
    pub page: crate::PageId,
    /// The input: a raw edge or a gesture; none for a rotation or a touch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gesture: Option<TriggerGesture>,
}

/// The prefix of a key's id ([`TriggerKey::key_id`]), versioned so the
/// format can change without misreading older ids.
pub const KEY_ID_PREFIX: &str = "dk1:";

impl TriggerKey {
    /// The key's opaque id (`workflow.trigger.key.id`):
    /// `dk1:<device>/<layout>/<page>/<control-kind>-<index>`, where
    /// `<device>` is `<model>#<serial>` with `%` and `/` escaped as `%25`
    /// and `%2F`, and `<control-kind>` is `key`, `encoder` or `touchZone`.
    /// Users never write it: actions read it back with
    /// [`TriggerKey::parse_key_id`].
    pub fn key_id(&self) -> String {
        let device = self
            .device
            .to_string()
            .replace('%', "%25")
            .replace('/', "%2F");
        let (kind, index) = control_parts(self.control);
        format!(
            "{KEY_ID_PREFIX}{device}/{}/{}/{kind}-{index}",
            self.layout, self.page
        )
    }

    /// The device, layout, page and control a [`TriggerKey::key_id`]
    /// names; `None` for any other text.
    pub fn parse_key_id(
        text: &str,
    ) -> Option<(
        deckpilot_device::DeviceId,
        crate::LayoutId,
        crate::PageId,
        deckpilot_device::ControlId,
    )> {
        let rest = text.strip_prefix(KEY_ID_PREFIX)?;
        let mut parts = rest.split('/');
        let (device, layout, page, control) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let device = device.replace("%2F", "/").replace("%25", "%");
        let (model, serial) = device.split_once('#')?;
        if model.is_empty() {
            return None;
        }
        let device = deckpilot_device::DeviceId {
            model: deckpilot_device::DeviceModelId::new(model),
            serial: serial.to_owned(),
        };
        let (kind, index) = control.split_once('-')?;
        let control = match kind {
            "key" => deckpilot_device::ControlId::Key {
                index: index.parse().ok()?,
            },
            "encoder" => deckpilot_device::ControlId::Encoder {
                index: index.parse().ok()?,
            },
            "touchZone" => deckpilot_device::ControlId::TouchZone {
                index: index.parse().ok()?,
            },
            _ => return None,
        };
        Some((device, layout.parse().ok()?, page.parse().ok()?, control))
    }

    /// The control's index among the controls of its kind
    /// (`workflow.trigger.key.index`).
    pub fn index(&self) -> u16 {
        control_parts(self.control).1
    }
}

fn control_parts(control: deckpilot_device::ControlId) -> (&'static str, u16) {
    match control {
        deckpilot_device::ControlId::Key { index } => ("key", index),
        deckpilot_device::ControlId::Encoder { index } => ("encoder", u16::from(index)),
        deckpilot_device::ControlId::TouchZone { index } => ("touchZone", u16::from(index)),
    }
}

/// What started a run (`workflow.trigger.…`, `docs/variables.md`): its
/// kind, and for a run a device's control started, that control and where
/// it was. Captured once, when the input is dispatched or the run starts,
/// and frozen for the run: its sub-workflows inherit it, a paused run
/// keeps it across a restart, and concurrent runs each have their own.
/// Ids only: never an input, an output or a value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerContext {
    #[serde(rename = "type")]
    pub kind: TriggerType,
    /// The control, for a run a device's control started; `None` for every
    /// other run, whose key fields are then missing (`noTriggerKey`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<TriggerKey>,
}

impl TriggerContext {
    /// A run no control started: of `kind`, without key fields.
    pub fn without_key(kind: TriggerType) -> Self {
        Self { kind, key: None }
    }

    /// A run recorded with `trigger`, without a captured control.
    pub fn of(trigger: crate::ExecutionTrigger) -> Self {
        Self::without_key(TriggerType::of(trigger))
    }

    /// A run `key`'s input started, as `origin` (a key's raw edge, a
    /// gesture, a simulated press).
    pub fn from_key(origin: RunOrigin, key: TriggerKey) -> Self {
        Self {
            kind: TriggerType::of_origin(origin),
            key: Some(key),
        }
    }

    /// The device of the triggering control, if a control started the run.
    pub fn device(&self) -> Option<&deckpilot_device::DeviceId> {
        self.key.as_ref().map(|key| &key.device)
    }
}

/// How the workflow run an action belongs to is going, for actions that
/// report on it. Node ids and counts only: no messages or outputs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub workflow: Option<crate::WorkflowId>,
    /// The workflow's name when the run started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    pub elapsed_ms: u64,
    pub succeeded: u32,
    pub failed: u32,
    pub skipped: u32,
    pub cancelled: u32,
    /// Ids of the nodes that failed so far.
    pub failed_nodes: Vec<String>,
}

/// Progress a running action reports, shown on its workflow node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// 0–100, when the action knows how far it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// Short and safe to show: no secrets, no raw output.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

/// What the engine hands an action that runs as a workflow node: the token
/// that is cancelled when the run is cancelled or the attempt's timeout
/// passes, and a way to report progress.
pub struct ExecutionControl<'a> {
    pub(crate) cancel: &'a crate::CancellationToken,
    pub(crate) progress: &'a (dyn Fn(Progress) + Sync),
    pub(crate) summary: Option<RunSummary>,
}

impl<'a> ExecutionControl<'a> {
    pub fn new(
        cancel: &'a crate::CancellationToken,
        progress: &'a (dyn Fn(Progress) + Sync),
    ) -> Self {
        Self {
            cancel,
            progress,
            summary: None,
        }
    }

    /// With how the run is going when the attempt starts.
    #[must_use]
    pub fn with_summary(self, summary: RunSummary) -> Self {
        Self {
            summary: Some(summary),
            ..self
        }
    }
}

impl fmt::Debug for ExecutionControl<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutionControl")
            .field("cancel", self.cancel)
            .finish_non_exhaustive()
    }
}

impl<'a> ExecutionContext<'a> {
    /// An unrestricted context. Restrictions are added when dispatching.
    pub fn new(
        profile: &'a Profile,
        project: Option<&'a Project>,
        machine: &'a MachineConfig,
    ) -> Self {
        Self {
            profile,
            project,
            machine,
            capabilities: None,
            control: None,
            credentials: None,
            notifier: None,
            terminals: None,
            key_effects: None,
            effect_profiles: None,
            dependencies: None,
            origin: None,
            provenance: None,
        }
    }

    /// The same context, for a run started by `origin` (`None`: unknown,
    /// which counts as not started by the user).
    #[must_use]
    pub fn with_origin(self, origin: Option<RunOrigin>) -> Self {
        Self { origin, ..self }
    }

    /// What started the run, if the caller said.
    pub fn origin(&self) -> Option<RunOrigin> {
        self.origin
    }

    /// The same context, whose parameters came from where `provenance`
    /// says.
    #[must_use]
    pub fn with_provenance(self, provenance: &'a crate::resolution::Provenances) -> Self {
        Self {
            provenance: Some(provenance),
            ..self
        }
    }

    /// Where the parameter values came from; `None` when the caller did not
    /// say, which counts as no value being literal.
    pub fn provenance(&self) -> Option<&'a crate::resolution::Provenances> {
        self.provenance
    }

    /// The same context with the services of an execution, handed over
    /// explicitly, and the context its references are resolved in. Also
    /// sets the credential source to the one in `dependencies`.
    #[must_use]
    pub fn with_dependencies(
        self,
        dependencies: crate::variables::ExecutionDependencies<'a>,
        context: &'a crate::variables::ResolutionContext,
    ) -> Self {
        Self {
            credentials: Some(dependencies.credentials),
            dependencies: Some((dependencies, context)),
            ..self
        }
    }

    /// The context the action's references are resolved in, if the engine
    /// provided one.
    pub fn resolution_context(&self) -> Option<&'a crate::variables::ResolutionContext> {
        self.dependencies.map(|(_, context)| context)
    }

    /// The value of a variable in the action's context, with the module's
    /// [`Capability::VariablesRead`]. Without injected services every
    /// reference is unavailable.
    pub fn variable(
        &self,
        reference: &crate::variables::VariableRef,
    ) -> Result<crate::variables::Resolution, CapabilityDenied> {
        self.require(Capability::VariablesRead)?;
        Ok(match self.dependencies {
            Some((dependencies, context)) => dependencies.variables.resolve(reference, context),
            None => crate::variables::Resolution::UnavailableUntilRuntime,
        })
    }

    /// The device whose control started the action, if any.
    pub fn device(&self) -> Option<deckpilot_device::DeviceId> {
        let (dependencies, context) = self.dependencies?;
        context
            .device
            .clone()
            .or_else(|| dependencies.device.current_device())
    }

    /// What started the run the action belongs to (`workflow.trigger.…`),
    /// with the triggering control when a device's control started it;
    /// `None` when the caller did not say.
    pub fn trigger(&self) -> Option<&'a TriggerContext> {
        self.dependencies
            .and_then(|(_, context)| context.trigger.as_ref())
    }

    /// The application's active project of the action's profile, which may
    /// differ from [`ExecutionContext::project`] inside a workflow run.
    /// Requires [`Capability::ProfileRead`].
    pub fn application_project(&self) -> Result<Option<ProjectId>, CapabilityDenied> {
        self.require(Capability::ProfileRead)?;
        Ok(self
            .dependencies
            .and_then(|(dependencies, _)| dependencies.projects.active_project(self.profile.id)))
    }

    /// The same context with a way to show notifications.
    #[must_use]
    pub fn with_notifier(self, notifier: &'a dyn crate::notify::Notifier) -> Self {
        Self {
            notifier: Some(notifier),
            ..self
        }
    }

    /// The same context with a way to start terminal sessions.
    #[must_use]
    pub fn with_terminals(self, terminals: &'a dyn crate::terminal::TerminalLauncher) -> Self {
        Self {
            terminals: Some(terminals),
            ..self
        }
    }

    /// The same context with a way to start and stop key effects.
    #[must_use]
    pub fn with_key_effects(self, effects: &'a dyn crate::key_effects::KeyEffects) -> Self {
        Self {
            key_effects: Some(EffectSink(effects)),
            ..self
        }
    }

    /// Starts and stops key effects (`docs/key-effects.md`), with the
    /// module's [`Capability::KeyEffects`]: `None` where there are none
    /// (outside the agent). Callers resolve their targets with
    /// [`ExecutionContext::trigger_key`] first: the sink knows no run.
    pub fn key_effects(
        &self,
    ) -> Result<Option<&'a dyn crate::key_effects::KeyEffects>, CapabilityDenied> {
        self.require(Capability::KeyEffects)?;
        Ok(self.key_effects.map(|sink| sink.0))
    }

    /// The same context with the user's own key appearance profiles.
    #[must_use]
    pub fn with_effect_profiles(
        self,
        profiles: &'a dyn crate::key_effects::EffectProfiles,
    ) -> Self {
        Self {
            effect_profiles: Some(ProfileSource(profiles)),
            ..self
        }
    }

    /// The key appearance profile `text` names: a built-in one, or one of
    /// the user's own where the engine has them (the agent).
    pub fn effect_profile(
        &self,
        text: &str,
    ) -> Result<crate::key_effects::EffectProfile, crate::key_effects::ProfileLookupError> {
        crate::key_effects::find_profile_in(self.effect_profiles.map(|source| source.0), text)
    }

    /// The key that started the run, where it was when it was pressed
    /// (device, layout, page, control); `None` for a run no key started.
    /// Never another key in its place.
    pub fn trigger_key(&self) -> Option<crate::key_effects::KeyAnchor> {
        crate::key_effects::trigger_anchor(self.trigger())
    }

    /// The run the action belongs to, if it runs in one (a workflow).
    pub fn execution(&self) -> Option<crate::ExecutionId> {
        self.resolution_context()
            .and_then(|context| context.execution)
    }

    /// The workflow the action runs in, if any.
    pub fn workflow(&self) -> Option<crate::WorkflowId> {
        self.resolution_context()
            .and_then(|context| context.workflow)
    }

    /// Starts a terminal session with the module's
    /// [`Capability::ProcessExecution`]: its id, or an error code
    /// ([`crate::terminal::codes`], `not-permitted`) and why.
    pub fn start_terminal(
        &self,
        run: &crate::terminal::TerminalRun,
    ) -> Result<u64, (&'static str, String)> {
        self.require(Capability::ProcessExecution)
            .map_err(|denied| ("not-permitted", denied.to_string()))?;
        self.terminals
            .ok_or((
                crate::terminal::codes::UNAVAILABLE,
                "terminal sessions are not available here".to_owned(),
            ))?
            .start(run)
    }

    /// Shows a notification with the module's
    /// [`Capability::Notifications`]. `Err` says why it could not be shown.
    pub fn notify(
        &self,
        notification: &crate::notify::Notification,
    ) -> Result<crate::notify::Delivery, String> {
        self.require(Capability::Notifications)
            .map_err(|denied| denied.to_string())?;
        self.notifier
            .ok_or_else(|| "notifications are not available".to_owned())?
            .notify(notification)
    }

    /// How the workflow run is going, when the action runs in a workflow
    /// graph.
    pub fn run_summary(&self) -> Option<&'a RunSummary> {
        self.control.and_then(|control| control.summary.as_ref())
    }

    /// The same context with access to stored credentials.
    #[must_use]
    pub fn with_credentials(self, credentials: &'a dyn crate::CredentialSource) -> Self {
        Self {
            credentials: Some(credentials),
            ..self
        }
    }

    /// The secret of a stored credential, with the module's
    /// [`Capability::Credentials`]. Use it only for the request it is
    /// meant for; never put it in a message or an output.
    pub fn credential(
        &self,
        id: &crate::CredentialId,
    ) -> Result<crate::Secret, crate::CredentialError> {
        self.require(Capability::Credentials)
            .map_err(|_| crate::CredentialError::NotPermitted)?;
        self.credentials
            .and_then(|source| source.secret(id))
            .ok_or_else(|| crate::CredentialError::Missing(id.clone()))
    }

    /// The same context with cancellation and progress for a workflow node.
    #[must_use]
    pub fn with_control(self, control: &'a ExecutionControl<'a>) -> Self {
        Self {
            control: Some(control),
            ..self
        }
    }

    /// The token of the running attempt: cancelled when the run is
    /// cancelled or the attempt's timeout passes. `None` outside workflows
    /// (a single action started from a key or the app).
    pub fn cancellation(&self) -> Option<&'a crate::CancellationToken> {
        self.control.map(|control| control.cancel)
    }

    /// Whether the action should stop as soon as it can.
    pub fn is_cancelled(&self) -> bool {
        self.cancellation()
            .is_some_and(crate::CancellationToken::is_cancelled)
    }

    /// Sleeps `duration`, ending early when cancelled; `false` if cancelled.
    /// Actions wait with this instead of `std::thread::sleep`.
    pub fn wait(&self, duration: std::time::Duration) -> bool {
        if let Some(token) = self.cancellation() {
            return token.wait(duration);
        }
        std::thread::sleep(duration);
        true
    }

    /// Reports progress of a long-running action. Ignored outside workflows.
    pub fn report_progress(&self, percent: Option<u8>, message: impl Into<String>) {
        if let Some(control) = self.control {
            (control.progress)(Progress {
                percent: percent.map(|p| p.min(100)),
                message: message.into(),
            });
        }
    }

    /// The same context, limited to `capabilities`.
    #[must_use]
    pub fn restricted(self, capabilities: &'a BTreeSet<Capability>) -> Self {
        Self {
            capabilities: Some(capabilities),
            ..self
        }
    }

    pub fn allows(&self, capability: Capability) -> bool {
        self.capabilities
            .is_none_or(|granted| granted.contains(&capability))
    }

    /// Checks that the module may use `capability`. Modules call this
    /// before doing what the capability covers (opening a page, sending a
    /// request); the core's own helpers such as
    /// [`ExecutionContext::run_process`] check it themselves.
    pub fn permit(&self, capability: Capability) -> Result<(), CapabilityDenied> {
        self.require(capability)
    }

    /// Runs a program to completion with the module's
    /// [`Capability::ProcessExecution`], stopping it when the run is
    /// cancelled, when the node's timeout passes or after `timeout`,
    /// whichever comes first. Output is captured up to `limits`.
    pub fn run_process(
        &self,
        command: std::process::Command,
        timeout: std::time::Duration,
        limits: crate::process::ProcessLimits,
    ) -> Result<crate::process::ProcessOutput, crate::process::ProcessError> {
        self.require(Capability::ProcessExecution)
            .map_err(crate::process::ProcessError::NotPermitted)?;
        let deadline = std::time::Instant::now() + timeout;
        let token = match self.cancellation() {
            Some(token) => token.child_with_deadline(deadline),
            None => crate::CancellationToken::new().child_with_deadline(deadline),
        };
        crate::process::run(command, Some(&token), limits)
    }

    fn require(&self, capability: Capability) -> Result<(), CapabilityDenied> {
        if self.allows(capability) {
            Ok(())
        } else {
            Err(CapabilityDenied(capability))
        }
    }

    /// The profile the action belongs to.
    pub fn profile(&self) -> Result<&'a Profile, CapabilityDenied> {
        self.require(Capability::ProfileRead)?;
        Ok(self.profile)
    }

    /// The active project of the profile, if any.
    pub fn project(&self) -> Result<Option<&'a Project>, CapabilityDenied> {
        self.require(Capability::ProfileRead)?;
        Ok(self.project)
    }

    /// Resolves a resource reference for the active project on this machine.
    pub fn resolve(
        &self,
        reference: &ResourceRef,
        expected: Option<ResourceKind>,
    ) -> Result<&'a MachineResourceBinding, ResolveError> {
        self.require(Capability::MachineResources)
            .map_err(|_| ResolveError::NotPermitted)?;
        self.machine.resolve(reference, self.project, expected)
    }

    /// Resolves the resource that `project` maps to `role`, on this machine.
    /// `project` need not be the active one; callers check that it belongs
    /// to the profile.
    pub fn resolve_project_resource(
        &self,
        project: &Project,
        role: &str,
    ) -> Result<&'a MachineResourceBinding, ResolveError> {
        self.require(Capability::MachineResources)
            .map_err(|_| ResolveError::NotPermitted)?;
        let reference = ResourceRef::ProjectRole {
            role: role.to_owned(),
        };
        self.machine.resolve(&reference, Some(project), None)
    }
}

/// A module tried to use something its manifest does not declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the module is not allowed to {}", .0.description().to_lowercase())]
pub struct CapabilityDenied(pub Capability);

impl From<CapabilityDenied> for ActionResult {
    fn from(denied: CapabilityDenied) -> Self {
        ActionResult::error("not-permitted", denied.to_string())
    }
}

/// A change to the runtime context requested by an action. The engine
/// applies it after checking that the requesting module holds the matching
/// [`Capability`](crate::Capability) and that the target belongs to the
/// active profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ContextEffect {
    SelectProject {
        project: ProjectId,
    },
    /// Moves to the next or previous project of the profile. The engine
    /// steps from the project that is active when it applies the effect,
    /// not from the one the handler saw, so presses handled one after the
    /// other each move exactly one project on. The engine reports the
    /// applied effect as the [`SelectProject`](Self::SelectProject) it
    /// resulted in, so results never carry a cycle that was not applied.
    CycleProject {
        direction: crate::CycleDirection,
        /// Whether stepping past either end continues at the other one.
        #[serde(rename = "wrapAround", default = "wrap_around_default")]
        wrap_around: bool,
    },
}

fn wrap_around_default() -> bool {
    true
}

/// Which profile a [`DeckRequest::SwitchProfile`] activates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileTarget {
    Profile(crate::ProfileId),
    /// The profile after the active one, in the order profiles are listed.
    Next,
    /// The profile before the active one.
    Previous,
}

/// Something an action asks the deck that ran it, or the agent, to do.
///
/// Like a [`ContextEffect`], a request is only asked for: the device
/// runtime moves the pages of the device whose key ran the action, and the
/// agent switches profiles, after the registry checked that the module
/// holds [`Capability::DeckControl`](crate::Capability::DeckControl).
///
/// A request never leaves the process. It is not serialized with the
/// result (so it is not part of IPC answers, events or the execution
/// history), and a plugin, whose results arrive as data, cannot make one.
/// A run that nothing can apply it for (a workflow node) fails instead of
/// reporting a success that did nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckRequest {
    /// Shows the next top-level page of the layout on the device.
    NextPage { wrap_around: bool },
    /// Shows the previous top-level page of the layout on the device.
    PreviousPage { wrap_around: bool },
    /// Shows another layout of the active profile on the device (*Switch
    /// layout*): `layout` must be assigned to the profile and made for the
    /// device's model. `page`: the page to show (the home page when it is
    /// not given or gone). `history`: what happens to the layout left
    /// (see [`crate::LayoutHistory`]). Never switches the profile.
    SwitchLayout {
        layout: crate::LayoutId,
        page: Option<crate::PageId>,
        history: crate::HistoryMode,
    },
    /// Shows the layout the device showed before the current one in this
    /// profile (*Back to previous layout*); nothing when there is none.
    PreviousLayout,
    /// Activates another profile, for every device.
    SwitchProfile {
        target: ProfileTarget,
        wrap_around: bool,
    },
    /// Changes the display brightness of the devices, the setting the app
    /// changes too. `set`: to that level (0-100); otherwise by `step`
    /// percentage points up or down, staying within 0-100.
    Brightness { set: Option<u8>, step: i8 },
    /// Runs a saved action of the profile, as a key bound to it would
    /// (Random Action). The action must not itself pick one.
    RunAction { action: crate::ActionInstanceId },
    /// Starts a workflow of the profile in the background, as a key bound
    /// to it would (Random Action).
    RunWorkflow { workflow: crate::WorkflowId },
    /// Runs the current state of the Multi Action Switch that asked, and
    /// moves it to its next state when the run succeeded (or always, with
    /// `advance_on_failure`). The agent keeps which state is current.
    RunSwitch { advance_on_failure: bool },
    /// *Meeting ended (manual)*: the user says a meeting ended. The agent
    /// reports the event `calls.meetingEnded` (event triggers,
    /// `docs/calls.md`). No call app is told anything.
    MeetingEnded,
}

impl DeckRequest {
    /// Whether the request acts on the device whose control ran the
    /// action, and so cannot be applied without one.
    pub fn needs_device(self) -> bool {
        match self {
            Self::NextPage { .. }
            | Self::PreviousPage { .. }
            | Self::SwitchLayout { .. }
            | Self::PreviousLayout => true,
            Self::SwitchProfile { .. }
            | Self::Brightness { .. }
            | Self::RunAction { .. }
            | Self::RunWorkflow { .. }
            | Self::RunSwitch { .. }
            | Self::MeetingEnded => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionStatus {
    Succeeded,
    Failed,
    /// Not executed because a workflow step condition was not met.
    Skipped,
}

/// Outcome of executing a single action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub status: ActionStatus,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<ContextEffect>,
    /// Structured details of the outcome, e.g. the resolved project and
    /// resource. Keys are camelCase; values are plain text.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub data: BTreeMap<String, String>,
    /// Why a failed action failed, as a stable code from the module's
    /// documented list, e.g. `exit-nonzero` or `resource-unbound`. Shown
    /// with the message and available to workflow conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// What the action asks the deck or the agent to do (see
    /// [`DeckRequest`]). Never serialized; whoever ran the action applies
    /// the request and takes it out. Boxed to keep results small.
    #[serde(skip)]
    pub request: Option<Box<DeckRequest>>,
    /// A terminal session the workflow may wait for, or why none started
    /// (`terminal.run`, [`crate::terminal::TerminalHandoff`]). Never
    /// serialized; only the workflow engine reads it.
    #[serde(skip)]
    pub terminal: Option<Box<crate::terminal::TerminalHandoff>>,
}

impl ActionResult {
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            status: ActionStatus::Succeeded,
            message: message.into(),
            effects: Vec::new(),
            data: BTreeMap::new(),
            code: None,
            request: None,
            terminal: None,
        }
    }

    pub fn skipped(message: impl Into<String>) -> Self {
        Self {
            status: ActionStatus::Skipped,
            message: message.into(),
            effects: Vec::new(),
            data: BTreeMap::new(),
            code: None,
            request: None,
            terminal: None,
        }
    }

    pub fn failure(message: impl Into<String>) -> Self {
        Self {
            status: ActionStatus::Failed,
            message: message.into(),
            effects: Vec::new(),
            data: BTreeMap::new(),
            code: None,
            request: None,
            terminal: None,
        }
    }

    /// A failure with a stable error code.
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
            ..Self::failure(message)
        }
    }

    #[must_use]
    pub fn with_data(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }

    #[must_use]
    pub fn with_effect(mut self, effect: ContextEffect) -> Self {
        self.effects.push(effect);
        self
    }

    #[must_use]
    pub fn with_request(mut self, request: DeckRequest) -> Self {
        self.request = Some(Box::new(request));
        self
    }

    #[must_use]
    pub fn with_terminal(mut self, handoff: crate::terminal::TerminalHandoff) -> Self {
        self.terminal = Some(Box::new(handoff));
        self
    }

    /// The request of the result, if it has one.
    pub fn deck_request(&self) -> Option<DeckRequest> {
        self.request.as_deref().copied()
    }

    pub fn is_success(&self) -> bool {
        self.status == ActionStatus::Succeeded
    }
}
