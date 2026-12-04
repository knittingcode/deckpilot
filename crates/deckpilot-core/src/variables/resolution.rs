//! Resolving references: the explicit context, the injected resolvers, and
//! what a preview or a run makes of the result.
//!
//! A reference is always resolved in an explicit [`ResolutionContext`]. The
//! agent's resolver is the only implementation that sees real data; the
//! configuration app asks it for previews and never resolves anything
//! itself. [`preview`] and [`bind`] are the single places where redaction
//! and type checks happen, for previews and for runs alike.

use std::fmt;

use deckpilot_device::DeviceId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{ScopeKey, VariableDefinition, VariableRef, VariableType, VariableValue};
use crate::graph::NodeId;
use crate::{
    CredentialSource, ExecutionId, MachineConfig, MachineResourceBinding, ParameterKind,
    ParameterValue, ProfileId, Project, ProjectId, ResolveError, ResourceKind, ResourceRef,
    WorkflowId,
};

/// Where the context's project comes from. A preview always says which
/// one it used, so an execution-local project is never silently replaced by
/// the application's active project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectSource {
    /// DeckPilot's active project of the profile.
    #[default]
    Application,
    /// The project context of one workflow run, which may differ from the
    /// active project.
    Execution,
    /// Chosen by whoever asks for a preview.
    Explicit,
}

/// Whether references are resolved for a preview in the editor or for a
/// run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResolutionPhase {
    #[default]
    Preview,
    Execution,
}

/// Everything a reference may depend on. Ids only: resolvers look up the
/// data themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionContext {
    pub profile: ProfileId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default)]
    pub project_source: ProjectSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionId>,
    #[serde(default)]
    pub phase: ResolutionPhase,
    /// The run's business state (`workflow.state`); only a run sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_state: Option<String>,
    /// The workflow revision the run started on (`workflow.revision`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    /// What started the run (`workflow.trigger.…`); only a run sets it,
    /// and it never crosses the wire: a client's preview has none.
    #[serde(skip)]
    pub trigger: Option<crate::TriggerContext>,
}

impl ResolutionContext {
    /// A preview context for `profile` without a project.
    pub fn preview(profile: ProfileId) -> Self {
        Self {
            profile,
            project: None,
            project_source: ProjectSource::Application,
            device: None,
            workflow: None,
            execution: None,
            phase: ResolutionPhase::Preview,
            business_state: None,
            revision: None,
            trigger: None,
        }
    }

    #[must_use]
    pub fn with_project(self, project: Option<ProjectId>, source: ProjectSource) -> Self {
        Self {
            project,
            project_source: source,
            ..self
        }
    }

    #[must_use]
    pub fn with_device(self, device: Option<DeviceId>) -> Self {
        Self { device, ..self }
    }

    #[must_use]
    pub fn with_workflow(self, workflow: WorkflowId) -> Self {
        Self {
            workflow: Some(workflow),
            ..self
        }
    }

    /// The context of a run: project changes inside it stay in the run.
    #[must_use]
    pub fn for_execution(self, execution: ExecutionId) -> Self {
        Self {
            execution: Some(execution),
            phase: ResolutionPhase::Execution,
            ..self
        }
    }
}

/// Where a resolved value came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ValueSource {
    /// A value set at this scope.
    Scope { scope: ScopeKey },
    /// The variable's default.
    Default,
    /// Taken from the context.
    System,
    /// An earlier node of the run.
    StepOutput { node: NodeId },
}

/// Why a reference has no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MissingReason {
    /// No such shared variable.
    UnknownVariable,
    /// Defined, but no scope in the context has a value and there is no
    /// default.
    NoValue,
    NoProject,
    NoDevice,
    NoWorkflow,
    NoExecution,
    /// The node has not produced the output.
    NoOutput,
    /// The value names a project or profile outside the context's profile.
    OtherProfile,
    /// The structured variable has no such member (since protocol 18;
    /// older clients receive `unknownVariable`).
    UnknownMember,
    /// The project in the context has no repository with that key (since
    /// protocol 18; older clients receive `noValue`).
    RepositoryNotInProject,
    /// The project has several repositories and none is the default (since
    /// protocol 18; older clients receive `noValue`).
    NoDefaultRepository,
    /// A required project variable has no value in the project, and no
    /// default (since protocol 25; older clients receive `noValue`).
    RequiredWithoutValue,
    /// The project's value of a project variable (or its default) no
    /// longer fits the variable's type or validation (since protocol 25;
    /// older clients receive `noValue`).
    InvalidValue,
    /// A `workflow.trigger.…` key field in a run no device's control
    /// started (a schedule, an event, the app) (since protocol 28; older
    /// clients receive `noValue`).
    NoTriggerKey,
}

/// The protocol of project variables: the `argv` type and the reasons
/// `requiredWithoutValue` and `invalidValue`.
pub const PROJECT_VARIABLES_PROTOCOL: u32 = 25;

/// The protocol of decision workflows: the grammar revision 3 spellings
/// `workflow.state`, `workflow.revision` and `workflow.vars.<key>`. Older
/// clients cannot read those references, so their catalogs never list
/// them.
pub const DECISION_WORKFLOWS_PROTOCOL: u32 = 26;

/// The protocol of the trigger context: the `workflow.trigger.…` variables
/// and the reason `noTriggerKey`. Older clients cannot read those
/// references, so their catalogs never list them.
pub const TRIGGER_CONTEXT_PROTOCOL: u32 = 28;

impl MissingReason {
    pub fn describe(self) -> &'static str {
        match self {
            Self::UnknownVariable => "no such variable",
            Self::NoValue => "no value is set",
            Self::NoProject => "no project is active",
            Self::NoDevice => "no device is in the context",
            Self::NoWorkflow => "no workflow is in the context",
            Self::NoExecution => "no run is in the context",
            Self::NoOutput => "the node has not produced it",
            Self::OtherProfile => "it belongs to another profile",
            Self::UnknownMember => "it has no such member",
            Self::RepositoryNotInProject => "the project has no repository with that key",
            Self::NoDefaultRepository => "the project has no default repository",
            Self::RequiredWithoutValue => "it is required, and the project has no value",
            Self::InvalidValue => "the project's value does not fit the variable",
            Self::NoTriggerKey => "no device's control started the run",
        }
    }

    /// The reason as a client of `protocol` knows it: the reasons of
    /// structured variables (protocol 18) become the nearest older one.
    #[must_use]
    pub fn for_protocol(self, protocol: u32) -> Self {
        match self {
            Self::UnknownMember if protocol < 18 => Self::UnknownVariable,
            Self::RepositoryNotInProject | Self::NoDefaultRepository if protocol < 18 => {
                Self::NoValue
            }
            Self::RequiredWithoutValue | Self::InvalidValue
                if protocol < PROJECT_VARIABLES_PROTOCOL =>
            {
                Self::NoValue
            }
            Self::NoTriggerKey if protocol < TRIGGER_CONTEXT_PROTOCOL => Self::NoValue,
            other => other,
        }
    }
}

/// What a resolver found for one reference, before type checks and
/// redaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Value {
        value: VariableValue,
        source: ValueSource,
        sensitive: bool,
    },
    /// Exists only while running, e.g. `workflow.execution.id` or a node
    /// output, or the project of a run that has not started.
    UnavailableUntilRuntime,
    Missing(MissingReason),
    /// The caller may not read it.
    PermissionDenied,
    /// Its owner cannot provide it: the module is disabled, not supported
    /// here or not installed. The reference itself is kept as it is.
    Unavailable {
        /// The module id, or the namespace when no module owns it.
        owner: String,
    },
}

/// Resolves references in an explicit context. The agent holds the real
/// implementation; tests use [`super::doubles::MemoryVariables`].
pub trait VariableResolver: Send + Sync {
    fn resolve(&self, reference: &VariableRef, context: &ResolutionContext) -> Resolution;
}

/// The application's active project of a profile: the global selection,
/// not the project context of a run.
pub trait ProjectResolver: Send + Sync {
    fn active_project(&self, profile: ProfileId) -> Option<ProjectId>;
}

/// Machine bindings of logical resources.
pub trait ResourceResolver: Send + Sync {
    fn resolve_resource(
        &self,
        reference: &ResourceRef,
        project: Option<&Project>,
        expected: Option<ResourceKind>,
    ) -> Result<MachineResourceBinding, ResolveError>;
}

impl ResourceResolver for MachineConfig {
    fn resolve_resource(
        &self,
        reference: &ResourceRef,
        project: Option<&Project>,
        expected: Option<ResourceKind>,
    ) -> Result<MachineResourceBinding, ResolveError> {
        self.resolve(reference, project, expected).cloned()
    }
}

/// The device a run was started from, if any.
pub trait DeviceContext: Send + Sync {
    fn current_device(&self) -> Option<DeviceId>;
}

/// The generic descriptor of the device a run was started from: the
/// current device, described by `catalog`. `None` without a device or for
/// a model the catalog does not know.
pub fn current_descriptor(
    device: &dyn DeviceContext,
    catalog: &deckpilot_device::ModelCatalog,
) -> Option<deckpilot_device::DeviceDescriptor> {
    device
        .current_device()
        .and_then(|id| catalog.describe(&id, None))
}

/// The services an execution depends on, handed to it explicitly; there is
/// no global registry of services. Cancellation, progress and permissions
/// stay where they are ([`crate::ExecutionControl`] and the module's
/// capabilities on [`crate::ExecutionContext`]); credential secrets are read
/// through the existing [`CredentialSource`].
#[derive(Clone, Copy)]
pub struct ExecutionDependencies<'a> {
    pub variables: &'a dyn VariableResolver,
    pub projects: &'a dyn ProjectResolver,
    pub resources: &'a dyn ResourceResolver,
    pub credentials: &'a dyn CredentialSource,
    pub device: &'a dyn DeviceContext,
}

impl fmt::Debug for ExecutionDependencies<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutionDependencies")
            .finish_non_exhaustive()
    }
}

/// The value of `definition` in `context`: the value of the most specific
/// scope that has one ([`super::VariableScope::PRECEDENCE`]), else the default.
/// Values at scopes the definition does not allow, or that do not apply to
/// the context, are ignored. Among values of the same scope the first wins;
/// the store keeps at most one per scope key.
pub fn select_value<'a>(
    definition: &'a VariableDefinition,
    values: impl IntoIterator<Item = (&'a ScopeKey, &'a VariableValue)>,
    context: &ResolutionContext,
) -> Option<(&'a VariableValue, ValueSource)> {
    let mut best: Option<(&ScopeKey, &VariableValue)> = None;
    for (scope, value) in values {
        if !definition.scopes.contains(&scope.scope()) || !scope.applies_to(context) {
            continue;
        }
        if best.is_none_or(|(current, _)| scope.scope().rank() < current.scope().rank()) {
            best = Some((scope, value));
        }
    }
    match best {
        Some((scope, value)) => Some((value, ValueSource::Scope { scope: *scope })),
        None => definition
            .default
            .as_ref()
            .map(|value| (value, ValueSource::Default)),
    }
}

/// What a preview shows for one reference. Sensitive values are never part
/// of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ReferenceStatus {
    Resolved {
        value: VariableValue,
        source: ValueSource,
    },
    /// Has a value, which is sensitive.
    Redacted {
        value_type: VariableType,
        source: ValueSource,
    },
    /// Has a structured value (an object or a map), summarised: how many
    /// objects, never their members, so a preview never shows a path
    /// (since protocol 18; older clients receive `redacted` as `json`).
    Structured {
        value_type: VariableType,
        entries: usize,
        source: ValueSource,
    },
    UnavailableUntilRuntime,
    Missing {
        reason: MissingReason,
    },
    /// The value cannot fill the parameter it is meant for.
    TypeMismatch {
        found: VariableType,
    },
    PermissionDenied,
    /// The owner of the variable cannot provide it now (since protocol 9;
    /// older clients receive `permissionDenied`).
    Unavailable {
        owner: String,
    },
    /// The reference itself is not valid.
    Invalid {
        message: String,
    },
}

/// The preview of `resolution` for a parameter of `expected` kind (or for
/// display only, without one).
pub fn preview(resolution: Resolution, expected: Option<&ParameterKind>) -> ReferenceStatus {
    match resolution {
        Resolution::Value {
            value,
            source,
            sensitive,
        } => {
            let found = value.value_type();
            if expected.is_some_and(|kind| value.to_parameter(kind).is_none()) {
                ReferenceStatus::TypeMismatch { found }
            } else if sensitive {
                ReferenceStatus::Redacted {
                    value_type: found,
                    source,
                }
            } else if let Some(entries) = structured_entries(&value) {
                ReferenceStatus::Structured {
                    value_type: found,
                    entries,
                    source,
                }
            } else {
                ReferenceStatus::Resolved { value, source }
            }
        }
        Resolution::UnavailableUntilRuntime => ReferenceStatus::UnavailableUntilRuntime,
        Resolution::Missing(reason) => ReferenceStatus::Missing { reason },
        Resolution::PermissionDenied => ReferenceStatus::PermissionDenied,
        Resolution::Unavailable { owner } => ReferenceStatus::Unavailable { owner },
    }
}

/// How many objects a structured value holds; `None` for other values.
fn structured_entries(value: &VariableValue) -> Option<usize> {
    match value {
        VariableValue::Object(_) => Some(1),
        VariableValue::Map(map) => Some(map.entries.len()),
        _ => None,
    }
}

/// A type as a client of `protocol` knows it: structured types before
/// protocol 18, and `argv` before 25, are `json`.
fn type_for_protocol(value_type: VariableType, protocol: u32) -> VariableType {
    if (protocol < 18 && value_type.is_structured())
        || (protocol < PROJECT_VARIABLES_PROTOCOL && value_type == VariableType::Argv)
    {
        VariableType::Json
    } else {
        value_type
    }
}

impl VariableType {
    /// The type as a client of `protocol` knows it: structured types
    /// (protocol 18) and `argv` (protocol 25) are `json` before.
    #[must_use]
    pub fn for_protocol(self, protocol: u32) -> Self {
        type_for_protocol(self, protocol)
    }
}

impl ReferenceStatus {
    /// The status as a client of `protocol` knows it: before protocol 18 a
    /// structured value is redacted JSON, and the reasons of structured
    /// variables are the nearest older ones.
    /// Before protocol 25, an `argv` value is its items as a JSON array
    /// and the reasons of project variables are `noValue`; before 28,
    /// `noTriggerKey` is `noValue`.
    #[must_use]
    pub fn for_protocol(self, protocol: u32) -> Self {
        let this = if protocol < PROJECT_VARIABLES_PROTOCOL {
            match self {
                Self::Resolved {
                    value: VariableValue::Argv(items),
                    source,
                } => Self::Resolved {
                    value: VariableValue::Json(serde_json::json!(items)),
                    source,
                },
                Self::Redacted { value_type, source } => Self::Redacted {
                    value_type: type_for_protocol(value_type, protocol),
                    source,
                },
                Self::TypeMismatch { found } => Self::TypeMismatch {
                    found: type_for_protocol(found, protocol),
                },
                Self::Missing { reason } => Self::Missing {
                    reason: reason.for_protocol(protocol),
                },
                other => other,
            }
        } else {
            match self {
                Self::Missing { reason } => Self::Missing {
                    reason: reason.for_protocol(protocol),
                },
                other => other,
            }
        };
        if protocol >= 18 {
            return this;
        }
        match this {
            Self::Structured { source, .. } => Self::Redacted {
                value_type: VariableType::Json,
                source,
            },
            Self::Redacted { value_type, source } => Self::Redacted {
                value_type: type_for_protocol(value_type, protocol),
                source,
            },
            Self::TypeMismatch { found } => Self::TypeMismatch {
                found: type_for_protocol(found, protocol),
            },
            Self::Missing { reason } => Self::Missing {
                reason: reason.for_protocol(protocol),
            },
            other => other,
        }
    }
}

/// One reference a preview asks about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewItem {
    /// The reference without braces, as typed; invalid text is answered
    /// with [`ReferenceStatus::Invalid`].
    pub reference: String,
    /// The kind of the parameter it fills, for the type check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<ParameterKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePreview {
    pub reference: String,
    pub status: ReferenceStatus,
}

/// Parses, resolves and previews one item.
pub fn preview_reference(
    resolver: &dyn VariableResolver,
    item: &PreviewItem,
    context: &ResolutionContext,
) -> ReferencePreview {
    let status = match VariableRef::parse(&item.reference) {
        Ok(reference) => preview(
            resolver.resolve(&reference, context),
            item.expected.as_ref(),
        ),
        Err(error) => ReferenceStatus::Invalid {
            message: error.to_string(),
        },
    };
    ReferencePreview {
        reference: item.reference.trim().to_owned(),
        status,
    }
}

/// Why a reference could not fill a parameter at run time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceProblem {
    Missing(MissingReason),
    TypeMismatch {
        found: VariableType,
        expected: &'static str,
    },
    PermissionDenied,
    Unavailable,
    /// The module that owns the variable cannot provide it.
    OwnerUnavailable(String),
    /// The value has a line break (or NUL) and fills a parameter that
    /// takes one item per line (decision OD-6): it would add items, such as
    /// a program's arguments, that nobody wrote.
    LineBreak,
}

/// A reference that could not be resolved. The message names the parameter
/// and the reference, never a value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub struct ReferenceError {
    pub parameter: Option<String>,
    pub reference: String,
    pub problem: ReferenceProblem,
}

impl fmt::Display for ReferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(parameter) = &self.parameter {
            write!(f, "parameter `{parameter}`: ")?;
        }
        let reference = &self.reference;
        match &self.problem {
            ReferenceProblem::Missing(reason) => {
                write!(
                    f,
                    "{{{{ {reference} }}}} has no value ({})",
                    reason.describe()
                )?;
                // What to do about a project variable.
                if super::project_variables::reference_key(reference).is_some() {
                    match reason {
                        MissingReason::UnknownVariable => {
                            f.write_str("; define it in Projects › Variables")?;
                        }
                        MissingReason::RequiredWithoutValue | MissingReason::InvalidValue => {
                            f.write_str("; set it for the project in Projects › Variables")?;
                        }
                        _ => {}
                    }
                }
                Ok(())
            }
            ReferenceProblem::TypeMismatch { found, expected } => write!(
                f,
                "{{{{ {reference} }}}} is a {} value, the parameter expects {expected}",
                found.name()
            ),
            ReferenceProblem::PermissionDenied => {
                write!(f, "{{{{ {reference} }}}} may not be read here")
            }
            ReferenceProblem::Unavailable => {
                write!(f, "{{{{ {reference} }}}} is not available in this run")
            }
            ReferenceProblem::OwnerUnavailable(owner) => write!(
                f,
                "{{{{ {reference} }}}} is unavailable: the `{owner}` module is disabled or not installed"
            ),
            ReferenceProblem::LineBreak => write!(
                f,
                "{{{{ {reference} }}}} has a line break, which would add items to a parameter that takes one per line; use a single-line value"
            ),
        }
    }
}

impl ReferenceError {
    /// Stable code for [`crate::ActionResult::code`].
    pub fn code(&self) -> &'static str {
        match self.problem {
            ReferenceProblem::Missing(_) => "reference-missing",
            ReferenceProblem::TypeMismatch { .. } | ReferenceProblem::LineBreak => "reference-type",
            ReferenceProblem::PermissionDenied => "reference-denied",
            ReferenceProblem::Unavailable | ReferenceProblem::OwnerUnavailable(_) => {
                "reference-unavailable"
            }
        }
    }
}

/// The value of parameter `parameter` (of `kind`) from a whole-value
/// reference, at run time.
pub fn bind(
    parameter: &str,
    kind: &ParameterKind,
    reference: &VariableRef,
    resolution: Resolution,
) -> Result<ParameterValue, ReferenceError> {
    let error = |problem| ReferenceError {
        parameter: Some(parameter.to_owned()),
        reference: reference.to_string(),
        problem,
    };
    match resolution {
        Resolution::Value { value, .. } => value.to_parameter(kind).ok_or_else(|| {
            error(ReferenceProblem::TypeMismatch {
                found: value.value_type(),
                expected: kind_name(kind),
            })
        }),
        Resolution::UnavailableUntilRuntime => Err(error(ReferenceProblem::Unavailable)),
        Resolution::Missing(reason) => Err(error(ReferenceProblem::Missing(reason))),
        Resolution::PermissionDenied => Err(error(ReferenceProblem::PermissionDenied)),
        Resolution::Unavailable { owner } => Err(error(ReferenceProblem::OwnerUnavailable(owner))),
    }
}

fn kind_name(kind: &ParameterKind) -> &'static str {
    match kind {
        ParameterKind::Text { .. }
        | ParameterKind::Lines { .. }
        | ParameterKind::Pairs { .. }
        | ParameterKind::Code { .. } => "text",
        ParameterKind::Integer { .. } => "an integer",
        ParameterKind::Boolean => "true or false",
        ParameterKind::Choice { .. } => "one of its choices",
        ParameterKind::Resource { .. } => "a resource",
        ParameterKind::Project => "a project",
        ParameterKind::Credential => "a credential",
        ParameterKind::Script => "a script",
    }
}
