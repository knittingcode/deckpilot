//! The resolution pipeline: how configured parameters become the literal
//! values a handler receives.
//!
//! Every way an action runs (a key press, a workflow node, a trigger, an
//! inline invocation) goes through [`resolve_parameters`] (see
//! `docs/action-architecture.md`, section 7):
//!
//! 1. the definition comes from the registry and the configured values from
//!    the instance, the node's overrides and mappings, or the inline
//!    invocation (done by the caller, [`crate::Engine`]);
//! 2. the [`ResolutionContext`] is captured once per run of the action;
//! 3. every [`ParameterValue::Reference`] and [`ParameterValue::Template`] is
//!    resolved through a [`ContextResolver`]: core and module variables
//!    (`system.`, `workflow.`, module namespaces and the legacy aliases)
//!    through the [`VariableRegistry`] from the explicit context, `shared.`
//!    through the injected [`VariableResolver`], `steps.` from the run's
//!    outputs;
//! 4. each reference is bound to its parameter's kind ([`bind`]) and the
//!    result is validated by [`crate::ActionType::normalize`];
//! 5. values of sensitive variables are collected in a [`Redactor`] that
//!    removes them from the handler's message, data and progress.
//!
//! Resolved values are never expanded again: a value that looks like a
//! reference is text, so references cannot form cycles.

use std::collections::BTreeMap;

use deckpilot_device::DeviceId;

use crate::graph::NodeId;
use crate::variables::{
    ExpressionPart, LiveState, MissingReason, ProjectSource, ReferenceError, Resolution,
    ResolutionContext, ResolutionPhase, SystemVariable, ValueSource, VariableEnvironment,
    VariableRef, VariableRegistry, VariableResolver, VariableValue, bind, parse_expression,
};
use crate::{
    ActionParameters, ActionResult, ActionType, ExecutionId, MachineConfig, Os, ParameterKind,
    ParameterValue, Profile, ProjectId, WorkflowId,
};

/// Replaces values that must not be shown.
pub const REDACTED: &str = "[redacted]";

/// Where an action was started from, beyond the profile and the project:
/// what the context of its references is built from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Invocation {
    /// The device whose control started it.
    pub device: Option<DeviceId>,
    /// The workflow it runs in.
    pub workflow: Option<WorkflowId>,
    /// The run it belongs to.
    pub execution: Option<ExecutionId>,
    /// What started the run (a key, a gesture, the app, a workflow and its
    /// cause). `None` when the caller did not say: such a run counts as
    /// not started by the user.
    pub origin: Option<crate::RunOrigin>,
    /// Where the action runs ([`crate::contexts`]): a key's press or a
    /// gesture (by the binding's trigger), a Multi Action step, a workflow
    /// node. `None` for a run from the app or a plugin's Test run, which is
    /// never checked.
    pub context: Option<crate::ActionContext>,
    /// The workflow revision the run started on (`workflow.revision`).
    pub revision: Option<u32>,
    /// A test run's mocks and settings ([`crate::graph::test_mode`]):
    /// nodes that act are mocked or skipped.
    pub test: Option<crate::graph::test_mode::TestMode>,
    /// What started the run, captured when it started
    /// (`workflow.trigger.…`). `None`: derived from [`Invocation::origin`]
    /// when the context is made, without a control.
    pub trigger: Option<crate::TriggerContext>,
}

impl Invocation {
    #[must_use]
    pub fn from_device(device: DeviceId) -> Self {
        Self {
            device: Some(device),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_workflow(self, workflow: WorkflowId) -> Self {
        Self {
            workflow: Some(workflow),
            ..self
        }
    }

    #[must_use]
    pub fn with_execution(self, execution: Option<ExecutionId>) -> Self {
        Self { execution, ..self }
    }

    /// The same invocation, running in `context`.
    #[must_use]
    pub fn with_context(self, context: crate::ActionContext) -> Self {
        Self {
            context: Some(context),
            ..self
        }
    }

    /// The same invocation, started by `origin`.
    #[must_use]
    pub fn with_origin(self, origin: crate::RunOrigin) -> Self {
        Self {
            origin: Some(origin),
            ..self
        }
    }

    /// The same invocation, started as `trigger` says. A control's device
    /// becomes the invocation's device when it has none, so
    /// `system.device.current.id` is the triggering device's in a run a
    /// key started.
    #[must_use]
    pub fn with_trigger(self, trigger: Option<crate::TriggerContext>) -> Self {
        let device = self
            .device
            .or_else(|| trigger.as_ref().and_then(|t| t.device().cloned()));
        Self {
            device,
            trigger,
            ..self
        }
    }

    /// What started the run: the captured trigger, else the kind its
    /// origin says, without a control; `None` when neither is known.
    pub fn trigger_context(&self) -> Option<crate::TriggerContext> {
        self.trigger.clone().or_else(|| {
            self.origin.map(|origin| {
                crate::TriggerContext::without_key(crate::TriggerType::of_origin(origin))
            })
        })
    }

    /// The same invocation with its trigger settled
    /// ([`Invocation::trigger_context`]), so that a workflow's nodes and
    /// the sub-workflows it calls all read the same one.
    #[must_use]
    pub fn settled(self) -> Self {
        let trigger = self.trigger_context();
        self.with_trigger(trigger)
    }

    /// The context of an action that runs now, with `project` as its
    /// project. Inside a workflow the project is the run's own, which may
    /// differ from the application's active project.
    pub fn context(&self, profile: &Profile, project: Option<ProjectId>) -> ResolutionContext {
        let source = if self.workflow.is_some() {
            ProjectSource::Execution
        } else {
            ProjectSource::Application
        };
        ResolutionContext {
            profile: profile.id,
            project,
            project_source: source,
            device: self.device.clone(),
            workflow: self.workflow,
            execution: self.execution,
            phase: ResolutionPhase::Execution,
            business_state: None,
            revision: None,
            trigger: self.trigger_context(),
        }
    }
}

/// Outputs of the nodes of a run, by node and key.
pub trait StepOutputs: Sync {
    fn output(&self, node: &NodeId, key: &str) -> Option<&str>;

    /// Whether the output is sensitive (a sensitive answer, input or
    /// action output): resolved like a sensitive variable.
    fn sensitive(&self, _node: &NodeId, _key: &str) -> bool {
        false
    }
}

impl StepOutputs for BTreeMap<NodeId, BTreeMap<String, String>> {
    fn output(&self, node: &NodeId, key: &str) -> Option<&str> {
        self.get(node)?.get(key).map(String::as_str)
    }
}

/// A [`VariableResolver`] that knows no shared variables, for engines
/// without a variable store.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSharedVariables;

impl VariableResolver for NoSharedVariables {
    fn resolve(&self, reference: &VariableRef, _context: &ResolutionContext) -> Resolution {
        match reference {
            VariableRef::Shared(_) => Resolution::Missing(MissingReason::UnknownVariable),
            // Only shared variables are asked for (see `ContextResolver`).
            VariableRef::Step(_) | VariableRef::System(_) | VariableRef::Module(_) => {
                Resolution::UnavailableUntilRuntime
            }
        }
    }
}

/// The value of a system variable in `context`, taken from `profile` (the
/// profile the context names) and this computer. The project is the
/// context's, never the application's active project in its place: a
/// preview of a run's project is unavailable until the run.
///
/// The core's variables are resolved with this by the
/// [`VariableRegistry`]. Project values here are those of the legacy
/// `system.project.current.…` ids, which the registry resolves through the
/// projects module instead; work session variables are not in the context
/// and have no value here.
pub fn system_value(
    variable: SystemVariable,
    profile: &Profile,
    os: Os,
    context: &ResolutionContext,
) -> Resolution {
    if context.profile != profile.id {
        return Resolution::Missing(MissingReason::OtherProfile);
    }
    let preview = context.phase == ResolutionPhase::Preview;
    let value = |value: VariableValue| Resolution::Value {
        value,
        source: ValueSource::System,
        sensitive: false,
    };
    match variable {
        SystemVariable::ProjectCurrentId
        | SystemVariable::ProjectCurrentKey
        | SystemVariable::ProjectCurrentName => {
            if preview && context.project_source == ProjectSource::Execution {
                return Resolution::UnavailableUntilRuntime;
            }
            let Some(id) = context.project else {
                return Resolution::Missing(MissingReason::NoProject);
            };
            let Some(project) = profile.project(id) else {
                return Resolution::Missing(MissingReason::OtherProfile);
            };
            value(match variable {
                SystemVariable::ProjectCurrentId => VariableValue::ProjectId(project.id),
                SystemVariable::ProjectCurrentKey => VariableValue::String(project.key.to_string()),
                _ => VariableValue::String(project.name.clone()),
            })
        }
        SystemVariable::ProfileCurrentId => value(VariableValue::ProfileId(profile.id)),
        SystemVariable::ProfileCurrentName => value(VariableValue::String(profile.name.clone())),
        SystemVariable::DeviceCurrentId => match &context.device {
            Some(device) => value(VariableValue::String(device.to_string())),
            None => Resolution::Missing(MissingReason::NoDevice),
        },
        SystemVariable::Platform => value(VariableValue::String(platform_name(os).to_owned())),
        SystemVariable::WorkflowId => match context.workflow {
            Some(workflow) => value(VariableValue::String(workflow.to_string())),
            None => Resolution::Missing(MissingReason::NoWorkflow),
        },
        SystemVariable::WorkflowExecutionId => match context.execution {
            _ if preview => Resolution::UnavailableUntilRuntime,
            Some(execution) => value(VariableValue::String(execution.to_string())),
            None => Resolution::Missing(MissingReason::NoExecution),
        },
        SystemVariable::WorkflowState => match &context.business_state {
            _ if preview => Resolution::UnavailableUntilRuntime,
            Some(state) => value(VariableValue::String(state.clone())),
            None => Resolution::Missing(MissingReason::NoValue),
        },
        SystemVariable::WorkflowRevision => match context.revision {
            _ if preview => Resolution::UnavailableUntilRuntime,
            Some(revision) => value(VariableValue::Integer(i64::from(revision))),
            None => Resolution::Missing(MissingReason::NoValue),
        },
        SystemVariable::WorkSessionId
        | SystemVariable::WorkSessionState
        | SystemVariable::WorkSessionStartedAt
        | SystemVariable::WorkSessionElapsedSeconds
        | SystemVariable::WorkSessionProjectId
        | SystemVariable::WorkSessionCanFinish => Resolution::Missing(MissingReason::NoValue),
        SystemVariable::TriggerType
        | SystemVariable::TriggerGesture
        | SystemVariable::TriggerKeyId
        | SystemVariable::TriggerKeyIndex
        | SystemVariable::TriggerDeviceId
        | SystemVariable::TriggerDeviceModel
        | SystemVariable::TriggerPageId
        | SystemVariable::TriggerLayoutId
        | SystemVariable::TriggerProfileId => trigger_value(variable, context),
    }
}

/// The value of a `workflow.trigger.…` variable in `context`: only while
/// something runs. `workflow.trigger.type` has a value in every run whose
/// start is known; a key field is missing (`noTriggerKey`) in a run no
/// device's control started, so an action that needs it fails before it
/// does anything, as with any other missing variable.
pub fn trigger_value(variable: SystemVariable, context: &ResolutionContext) -> Resolution {
    if context.phase == ResolutionPhase::Preview {
        return Resolution::UnavailableUntilRuntime;
    }
    let value = |value: VariableValue| Resolution::Value {
        value,
        source: ValueSource::System,
        sensitive: false,
    };
    let text = |text: String| value(VariableValue::String(text));
    let Some(trigger) = &context.trigger else {
        return Resolution::Missing(MissingReason::NoValue);
    };
    if variable == SystemVariable::TriggerType {
        return text(trigger.kind.as_str().to_owned());
    }
    let Some(key) = &trigger.key else {
        return Resolution::Missing(MissingReason::NoTriggerKey);
    };
    match variable {
        SystemVariable::TriggerGesture => key
            .gesture
            .map_or(Resolution::Missing(MissingReason::NoValue), |gesture| {
                text(gesture.as_str().to_owned())
            }),
        SystemVariable::TriggerKeyId => text(key.key_id()),
        SystemVariable::TriggerKeyIndex => value(VariableValue::Integer(i64::from(key.index()))),
        SystemVariable::TriggerDeviceId => text(key.device.to_string()),
        SystemVariable::TriggerDeviceModel => text(key.device.model.as_str().to_owned()),
        SystemVariable::TriggerPageId => text(key.page.to_string()),
        SystemVariable::TriggerLayoutId => text(key.layout.to_string()),
        SystemVariable::TriggerProfileId => value(VariableValue::ProfileId(key.profile)),
        _ => Resolution::Missing(MissingReason::UnknownVariable),
    }
}

/// `system.platform` of `os`.
pub fn platform_name(os: Os) -> &'static str {
    match os {
        Os::Linux => "linux",
        Os::MacOs => "macOs",
        Os::Windows => "windows",
        Os::Other => "other",
    }
}

/// A shared value that names a project or profile outside `profile` is
/// treated as missing, so values never cross profiles even if a store
/// returned one.
pub fn confine_to_profile(resolution: Resolution, profile: &Profile) -> Resolution {
    match &resolution {
        Resolution::Value {
            value: VariableValue::ProjectId(id),
            ..
        } if profile.project(*id).is_none() => Resolution::Missing(MissingReason::OtherProfile),
        Resolution::Value {
            value: VariableValue::ProfileId(id),
            ..
        } if *id != profile.id => Resolution::Missing(MissingReason::OtherProfile),
        _ => resolution,
    }
}

/// Resolves every root for an action that runs in `profile`: core and
/// module variables (and the legacy aliases of module variables) through
/// `registry`, shared variables through `shared`, node outputs from
/// `outputs`. This one resolver serves key presses, workflow nodes,
/// triggers, inline invocations, parameter overrides and previews.
#[derive(Clone, Copy)]
pub struct ContextResolver<'a> {
    pub profile: &'a Profile,
    pub os: Os,
    pub shared: &'a dyn VariableResolver,
    /// The outputs of the run so far; `None` outside a workflow run.
    pub outputs: Option<&'a dyn StepOutputs>,
    /// The core's and the modules' variables.
    pub registry: &'a VariableRegistry,
    /// Live values outside the context, such as the work session.
    pub live: &'a dyn LiveState,
    /// This computer's resource bindings: the folders of repositories.
    pub machine: Option<&'a MachineConfig>,
    /// Whether the values may carry this computer's folder paths
    /// ([`crate::variables::Member::private_path`]). `false` for key
    /// titles and for the parameters of a plugin that may not see paths
    /// (`resources:paths`): their repositories' `path` is `null`.
    pub private_paths: bool,
}

impl ContextResolver<'_> {
    /// The same resolver for a reader that may (`true`) or may not see
    /// this computer's folder paths.
    #[must_use]
    pub fn with_private_paths(self, private_paths: bool) -> Self {
        Self {
            private_paths,
            ..self
        }
    }
}

impl std::fmt::Debug for ContextResolver<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextResolver")
            .field("profile", &self.profile.id)
            .finish_non_exhaustive()
    }
}

impl VariableResolver for ContextResolver<'_> {
    fn resolve(&self, reference: &VariableRef, context: &ResolutionContext) -> Resolution {
        if context.profile != self.profile.id {
            return Resolution::Missing(MissingReason::OtherProfile);
        }
        match reference {
            // Core and module variables, and the legacy ids of module
            // variables: computed when asked (never cached); a project of
            // another profile is missing. Legacy ids resolve as they always
            // did, whatever the state of the module that owns them now.
            VariableRef::System(_) | VariableRef::Module(_) => {
                let environment = VariableEnvironment {
                    context,
                    profile: self.profile,
                    os: self.os,
                    live: self.live,
                    machine: self.machine,
                    private_paths: self.private_paths,
                };
                let resolution = match reference {
                    VariableRef::System(variable) => {
                        self.registry.resolve_legacy(*variable, &environment)
                    }
                    VariableRef::Module(id) => self.registry.resolve(id, &environment),
                    VariableRef::Shared(_) | VariableRef::Step(_) => {
                        Resolution::Missing(MissingReason::UnknownVariable)
                    }
                };
                confine_to_profile(resolution, self.profile)
            }
            VariableRef::Shared(_) => {
                confine_to_profile(self.shared.resolve(reference, context), self.profile)
            }
            VariableRef::Step(_) if context.phase == ResolutionPhase::Preview => {
                Resolution::UnavailableUntilRuntime
            }
            VariableRef::Step(step) => match self.outputs {
                None => Resolution::UnavailableUntilRuntime,
                Some(outputs) => outputs.output(&step.node, &step.output).map_or(
                    Resolution::Missing(MissingReason::NoOutput),
                    |text| Resolution::Value {
                        value: VariableValue::String(text.to_owned()),
                        source: ValueSource::StepOutput {
                            node: step.node.clone(),
                        },
                        sensitive: outputs.sensitive(&step.node, &step.output),
                    },
                ),
            },
        }
    }
}

/// Every string inside `json`, for [`Redactor::add_value`].
fn add_strings(redactor: &mut Redactor, json: &serde_json::Value) {
    match json {
        serde_json::Value::String(text) => redactor.add(text),
        serde_json::Value::Object(members) => {
            members.values().for_each(|v| add_strings(redactor, v));
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| add_strings(redactor, v)),
        _ => {}
    }
}

/// Removes the values of sensitive variables from text that is shown,
/// logged or stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Redactor {
    /// Longest first, so that a value containing another is removed whole.
    secrets: Vec<String>,
}

impl Redactor {
    /// Adds a value to remove. Empty text is ignored.
    pub fn add(&mut self, secret: &str) {
        if secret.is_empty() || self.secrets.iter().any(|s| s == secret) {
            return;
        }
        self.secrets.push(secret.to_owned());
        self.secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    }

    /// Adds what `value` looks like as text.
    pub fn add_value(&mut self, value: &VariableValue) {
        match value {
            VariableValue::Resource(_) | VariableValue::SecretRef(_) => {}
            VariableValue::Object(_) | VariableValue::Map(_) => {
                if let Some(json) = value.structured_json() {
                    self.add(&json.to_string());
                    add_strings(self, &json);
                }
            }
            VariableValue::Json(json) => {
                self.add(&json.to_string());
                if let Some(text) = json.as_str() {
                    self.add(text);
                }
            }
            other => {
                if let Some(text) = other.render_text() {
                    self.add(&text);
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    pub fn redact(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for secret in &self.secrets {
            if text.contains(secret.as_str()) {
                text = text.replace(secret.as_str(), REDACTED);
            }
        }
        text
    }

    /// The result without sensitive values in its message, data or code.
    pub fn redact_result(&self, mut result: ActionResult) -> ActionResult {
        if self.is_empty() {
            return result;
        }
        result.message = self.redact(&result.message);
        for value in result.data.values_mut() {
            *value = self.redact(value);
        }
        result.code = result.code.map(|code| self.redact(&code));
        result
    }
}

/// Parameters with every reference resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// Normalized literals only.
    pub parameters: ActionParameters,
    /// The sensitive values that went into them.
    pub redactor: Redactor,
    /// Where each configured or defaulted value came from.
    pub provenance: Provenances,
}

/// Where a resolved parameter value came from. Only a [`Literal`] is a
/// value the user wrote into the configuration as it reaches the handler;
/// what may only act on a value the user typed (a plugin's
/// `url.openParam`, plugin API 1.9, or `connection` parameter) accepts
/// nothing else, and so never a [`Node`] value.
///
/// Internal to a run: never stored or sent to the app.
///
/// [`Literal`]: Provenance::Literal
/// [`Node`]: Provenance::Node
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Provenance {
    /// Written as it is in the instance or in a binding's overrides.
    Literal,
    /// The parameter's default from the action's definition.
    Default,
    /// A template expanded with variables.
    Template,
    /// A reference to a variable.
    Reference,
    /// A workflow node's mapped value: a mapping from another node's
    /// output or a variable produced it ([`Provenances::mapped`]). A value
    /// written in the node itself is not one.
    Mapped,
    /// Written as it is in a workflow node's own overrides
    /// ([`Provenances::written_in_node`]). Not [`Provenance::Literal`]:
    /// only a handler that says so takes it for the user's own value
    /// (`terminal.run`, `docs/terminal.md`); every other one treats it
    /// as it treats a mapped value.
    Node,
}

/// What went into a parameter filled by a reference or a template, for
/// handlers that must know more than [`Provenance`] says (`terminal.run`,
/// `docs/terminal.md`). Never a value: only what kind of values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Interpolation {
    /// A value of a sensitive variable went into it.
    pub sensitive: bool,
    /// A node's output (`steps.…`, `workflow.vars.…`) went into it.
    pub node_output: bool,
    /// Every value stands alone: a whole-value reference, or a template in
    /// which each reference is a whole line by itself (spaces around it
    /// aside), so no value was joined with written text or another value.
    pub whole_items: bool,
    /// The references (as written, without braces) whose value is empty or
    /// only spaces: an item that would vanish from a one-per-line
    /// parameter, so that the next one takes its place. Never a value.
    pub empty_values: Vec<String>,
}

/// The [`Provenance`] of each parameter by key; a key it does not name
/// has none (for example a value the handler filled in itself).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenances {
    sources: BTreeMap<String, Provenance>,
    interpolations: BTreeMap<String, Interpolation>,
}

impl Provenances {
    /// Where the value of `key` came from.
    pub fn get(&self, key: &str) -> Option<Provenance> {
        self.sources.get(key).copied()
    }

    /// What went into `key`, when a reference or a template filled it.
    pub fn interpolation(&self, key: &str) -> Option<&Interpolation> {
        self.interpolations.get(key)
    }

    /// The same with what went into `key` (tests and callers that resolve
    /// on their own).
    #[must_use]
    pub fn with_interpolation(mut self, key: &str, interpolation: Interpolation) -> Self {
        self.interpolations.insert(key.to_owned(), interpolation);
        self
    }

    /// Whether the value of `key` is one the user wrote as it is in the
    /// instance or a binding's overrides. A value written in a workflow
    /// node ([`Provenance::Node`]) is not.
    pub fn is_literal(&self, key: &str) -> bool {
        self.get(key) == Some(Provenance::Literal)
    }

    /// The provenance of each key, as given.
    pub fn from_entries(entries: impl IntoIterator<Item = (String, Provenance)>) -> Self {
        Self {
            sources: entries.into_iter().collect(),
            interpolations: BTreeMap::new(),
        }
    }

    /// The same with a sensitive value known to be in each of `keys` (a
    /// workflow node's mapped values, [`Interpolation::sensitive`]).
    #[must_use]
    pub fn sensitive<'k>(mut self, keys: impl IntoIterator<Item = &'k String>) -> Self {
        for key in keys {
            self.interpolations
                .entry(key.clone())
                .or_default()
                .sensitive = true;
        }
        self
    }

    /// The same with each of `keys` that resolution found written as it is
    /// ([`Provenance::Literal`]) as [`Provenance::Node`]: the values
    /// written in a workflow node's own overrides. A default, a template or
    /// a reference keeps its provenance.
    #[must_use]
    pub fn written_in_node<'k>(mut self, keys: impl IntoIterator<Item = &'k String>) -> Self {
        for key in keys {
            if let Some(source) = self.sources.get_mut(key)
                && *source == Provenance::Literal
            {
                *source = Provenance::Node;
            }
        }
        self
    }

    /// The same with each of `keys` as [`Provenance::Mapped`]: the
    /// parameters a workflow node's mappings filled. The values written in
    /// the node itself are not among them.
    #[must_use]
    pub fn mapped<'k>(mut self, keys: impl IntoIterator<Item = &'k String>) -> Self {
        for key in keys {
            self.sources.insert(key.clone(), Provenance::Mapped);
        }
        self
    }
}

/// Why the parameters could not be resolved. The message names parameters
/// and references and never contains a sensitive value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolutionFailure {
    References(Vec<ReferenceError>),
    /// The resolved values do not fit the schema (ranges, lengths,
    /// choices); sensitive values are redacted from the messages.
    Invalid(Vec<String>),
    /// Required parameters have no value (`missing`, their keys in the
    /// schema's order): the action needs configuration
    /// ([`crate::completeness`]). `other` holds any further problems,
    /// redacted.
    Incomplete {
        missing: Vec<String>,
        other: Vec<String>,
    },
}

impl ResolutionFailure {
    /// The failed result of the action.
    pub fn into_result(self) -> ActionResult {
        match self {
            Self::References(errors) => {
                let code = errors
                    .first()
                    .map_or("reference-missing", ReferenceError::code);
                let message: Vec<String> = errors.iter().map(ToString::to_string).collect();
                ActionResult::error(code, message.join("; "))
            }
            Self::Invalid(details) => {
                ActionResult::failure(format!("invalid configuration: {}", details.join("; ")))
            }
            Self::Incomplete { missing, other } => {
                let mut problems: Vec<String> = missing
                    .iter()
                    .map(|key| format!("parameter `{key}` is required"))
                    .collect();
                problems.extend(other);
                ActionResult::error(
                    crate::CONFIGURATION_INCOMPLETE,
                    format!("configuration incomplete: {}", problems.join("; ")),
                )
                .with_data("missing", missing.join(","))
            }
        }
    }
}

/// Resolves the references of `configured` (already overlaid: instance,
/// overrides, mappings) for an action of `definition`, then validates and
/// normalizes the result. Literal values are left exactly as they are.
pub fn resolve_parameters(
    definition: &ActionType,
    configured: &ActionParameters,
    resolver: &dyn VariableResolver,
    context: &ResolutionContext,
    profile: &Profile,
) -> Result<Resolved, ResolutionFailure> {
    // Completeness first, on the configured values (a reference counts as
    // a value until it is resolved): an action that needs configuration
    // resolves nothing and never reaches its handler.
    let missing = definition.missing(configured);
    if !missing.is_empty() {
        return Err(ResolutionFailure::Incomplete {
            missing,
            other: Vec::new(),
        });
    }
    let mut redactor = Redactor::default();
    let mut errors = Vec::new();
    let mut literal = configured.clone();
    // Defaults may be references too; resolve what normalize would fill.
    let mut values: Vec<(String, ParameterValue, bool)> = configured
        .iter()
        .map(|(key, value)| (key.clone(), value.clone(), false))
        .collect();
    for spec in &definition.parameters {
        if configured.get(&spec.key).is_none()
            && let Some(default) = &spec.default
        {
            values.push((spec.key.clone(), default.clone(), true));
        }
    }
    let mut provenance = Provenances::default();
    for (key, value, default) in values {
        let source = match &value {
            _ if default => Provenance::Default,
            ParameterValue::Reference(_) => Provenance::Reference,
            ParameterValue::Template(_) => Provenance::Template,
            _ => Provenance::Literal,
        };
        provenance.sources.insert(key.clone(), source);
        if value.is_literal() {
            continue;
        }
        // Unknown parameters are reported by normalize.
        let Some(spec) = definition.parameters.iter().find(|spec| spec.key == key) else {
            continue;
        };
        // Which script runs is the user's choice, never a value's: a
        // reference or template never fills a script parameter, wherever
        // it came from (an import, a stored document, an older editor).
        if spec.kind == ParameterKind::Script {
            return Err(ResolutionFailure::Invalid(vec![format!(
                "parameter `{key}` names a script: only a script chosen for the action can fill it"
            )]));
        }
        let mut interpolation = Interpolation::default();
        let outcome = match &value {
            ParameterValue::Reference(reference) => {
                interpolation.whole_items = true;
                resolve_reference(
                    &key,
                    &spec.kind,
                    reference,
                    resolver,
                    context,
                    profile,
                    &mut redactor,
                    &mut interpolation,
                )
            }
            ParameterValue::Template(template) => render_template(
                &key,
                &spec.kind,
                template,
                resolver,
                context,
                &mut redactor,
                &mut interpolation,
            ),
            _ => unreachable!("literal values are skipped"),
        };
        provenance.interpolations.insert(key.clone(), interpolation);
        match outcome {
            Ok(value) => literal = literal.with(key, value),
            Err(mut problems) => errors.append(&mut problems),
        }
    }
    if !errors.is_empty() {
        return Err(ResolutionFailure::References(errors));
    }
    // A reference or template that resolved to nothing leaves a required
    // parameter without a value: incomplete as well.
    let parameters = definition.normalize(&literal).map_err(|problems| {
        let (missing, other): (Vec<_>, Vec<_>) = problems
            .iter()
            .partition(|problem| matches!(problem, crate::ParameterError::Missing(_)));
        let other: Vec<String> = other
            .iter()
            .map(|problem| redactor.redact(&problem.to_string()))
            .collect();
        if missing.is_empty() {
            ResolutionFailure::Invalid(other)
        } else {
            ResolutionFailure::Incomplete {
                missing: missing.iter().map(|p| p.key().to_owned()).collect(),
                other,
            }
        }
    })?;
    debug_assert!(parameters.is_resolved());
    Ok(Resolved {
        parameters,
        redactor,
        provenance,
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_reference(
    key: &str,
    kind: &ParameterKind,
    reference: &VariableRef,
    resolver: &dyn VariableResolver,
    context: &ResolutionContext,
    profile: &Profile,
    redactor: &mut Redactor,
    interpolation: &mut Interpolation,
) -> Result<ParameterValue, Vec<ReferenceError>> {
    let resolution = resolver.resolve(reference, context);
    interpolation.node_output |= matches!(reference, VariableRef::Step(_));
    if let Resolution::Value {
        value, sensitive, ..
    } = &resolution
        && *sensitive
    {
        interpolation.sensitive = true;
        redactor.add_value(value);
    }
    // Node outputs are text, converted to the parameter's kind as mapped
    // values are.
    if let (
        VariableRef::Step(_),
        Resolution::Value {
            value: VariableValue::String(text),
            ..
        },
    ) = (reference, &resolution)
        && let Some(value) = convert_output(kind, text, profile)
    {
        return Ok(value);
    }
    // One item per line: a value's line break would add items (decision
    // OD-6). An `argv` value fills it item by item and has none in them.
    let one_per_line = matches!(kind, ParameterKind::Lines { .. })
        && !matches!(
            &resolution,
            Resolution::Value {
                value: VariableValue::Argv(_),
                ..
            }
        );
    // An empty item (an empty text, or an empty item of an `argv` value)
    // would vanish from a one-per-line parameter.
    let empty = match &resolution {
        Resolution::Value {
            value: VariableValue::Argv(items),
            ..
        } => items.is_empty() || items.iter().any(|item| item.trim().is_empty()),
        _ => false,
    };
    let value = bind(key, kind, reference, resolution).map_err(|error| vec![error])?;
    if one_per_line
        && let ParameterValue::Text(text) = &value
        && has_line_break(text)
    {
        return Err(vec![line_break(key, reference)]);
    }
    if empty || matches!(&value, ParameterValue::Text(text) if text.trim().is_empty()) {
        interpolation.empty_values.push(reference.to_string());
    }
    Ok(value)
}

/// `template` with each line that is one reference and spaces around it
/// reduced to the reference (decision of 0.19.1, `docs/terminal.md`).
fn trim_stand_alone(template: &str) -> String {
    template
        .split('\n')
        .map(|line| {
            let inner = line.trim();
            match parse_expression(inner).as_deref() {
                Ok([ExpressionPart::Reference(_)]) => inner,
                _ => line,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether every reference of `template` is a line by itself (spaces
/// around it aside): one item of a one-per-line parameter each, never
/// joined with written text or another reference.
fn references_stand_alone(template: &str) -> bool {
    template.lines().all(|line| {
        let Ok(parts) = parse_expression(line.trim()) else {
            return false;
        };
        let references = parts
            .iter()
            .filter(|part| matches!(part, ExpressionPart::Reference(_)))
            .count();
        references == 0 || (references == 1 && parts.len() == 1)
    })
}

/// A line break or NUL, which would split a value into several items of a
/// one-per-line parameter.
pub(crate) fn has_line_break(text: &str) -> bool {
    text.contains(['\n', '\r', '\0'])
}

fn line_break(key: &str, reference: &VariableRef) -> ReferenceError {
    ReferenceError {
        parameter: Some(key.to_owned()),
        reference: reference.to_string(),
        problem: crate::variables::ReferenceProblem::LineBreak,
    }
}

/// A node output (text) as a value of `kind`, like a mapped value;
/// `None` if it cannot be converted (reported as a type mismatch).
fn convert_output(kind: &ParameterKind, text: &str, profile: &Profile) -> Option<ParameterValue> {
    Some(match kind {
        ParameterKind::Integer { .. } => ParameterValue::Integer(text.trim().parse().ok()?),
        ParameterKind::Boolean => match text.trim() {
            "true" => ParameterValue::Boolean(true),
            "false" => ParameterValue::Boolean(false),
            _ => return None,
        },
        ParameterKind::Project => ParameterValue::Project(
            profile
                .projects
                .iter()
                .find(|p| p.key.as_str() == text.trim())?
                .id,
        ),
        // A script is chosen by the user, never by a reference's value.
        ParameterKind::Resource { .. } | ParameterKind::Script => return None,
        ParameterKind::Choice { .. } => ParameterValue::Choice(text.to_owned()),
        ParameterKind::Text { .. }
        | ParameterKind::Lines { .. }
        | ParameterKind::Pairs { .. }
        | ParameterKind::Code { .. }
        | ParameterKind::Credential => ParameterValue::Text(text.to_owned()),
    })
}

fn render_template(
    key: &str,
    kind: &ParameterKind,
    template: &str,
    resolver: &dyn VariableResolver,
    context: &ResolutionContext,
    redactor: &mut Redactor,
    interpolation: &mut Interpolation,
) -> Result<ParameterValue, Vec<ReferenceError>> {
    let text_kind = ParameterKind::Text {
        multiline: true,
        max_length: None,
    };
    // A reference alone on a line of a one-per-line parameter is that
    // item: the spaces written around it are not part of it.
    let trimmed;
    let template = if matches!(kind, ParameterKind::Lines { .. }) {
        trimmed = trim_stand_alone(template);
        trimmed.as_str()
    } else {
        template
    };
    let Ok(parts) = parse_expression(template) else {
        // Validated by normalize: let it report the template.
        return Ok(ParameterValue::Template(template.to_owned()));
    };
    interpolation.whole_items = references_stand_alone(template);
    let mut text = String::new();
    let mut errors = Vec::new();
    for part in parts {
        match part {
            ExpressionPart::Text(literal) => text.push_str(&literal),
            ExpressionPart::Reference(reference) => {
                let resolution = resolver.resolve(&reference, context);
                interpolation.node_output |= matches!(reference, VariableRef::Step(_));
                if let Resolution::Value {
                    value, sensitive, ..
                } = &resolution
                    && *sensitive
                {
                    interpolation.sensitive = true;
                    redactor.add_value(value);
                }
                match bind(key, &text_kind, &reference, resolution) {
                    // One item per line: a value's line break would add
                    // items nobody wrote (decision OD-6).
                    // Nor a path: a line break never belongs in one.
                    Ok(ParameterValue::Text(rendered))
                        if matches!(
                            kind,
                            ParameterKind::Lines { .. }
                                | ParameterKind::Resource {
                                    local_path: true,
                                    ..
                                }
                        ) && has_line_break(&rendered) =>
                    {
                        errors.push(line_break(key, &reference));
                    }
                    Ok(ParameterValue::Text(rendered)) => {
                        if rendered.trim().is_empty() {
                            interpolation.empty_values.push(reference.to_string());
                        }
                        text.push_str(&rendered);
                    }
                    Ok(_) => unreachable!("a text parameter receives text"),
                    Err(error) => errors.push(error),
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(ParameterValue::Text(text))
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests;
