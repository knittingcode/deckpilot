//! The reference grammar: the workflow mapping syntax with more roots.
//!
//! A reference is written `{{ <root>.<path> }}`, exactly like the existing
//! `{{ steps.<node>.output.<key> }}`, and is still plain substitution: no
//! expressions, filters or code. The roots are closed:
//!
//! | Root       | Example                              | Meaning                         |
//! |------------|--------------------------------------|---------------------------------|
//! | `steps`    | `steps.git_status.output.branch`     | an earlier node's output (unchanged; `steps.vars.output.<key>` is a workflow variable) |
//! | `shared`   | `shared.projects.favorite`           | a shared variable               |
//! | `system`   | `system.project.current.id`          | a read-only system variable     |
//! |            | `system.work.session.elapsedSeconds` | the active work session (D5)    |
//! | `workflow` | `workflow.execution.id`              | the running workflow            |
//! |            | `workflow.vars.<key>`                | a workflow variable: an alias of `steps.vars.output.<key>` (grammar revision 3) |
//! |            | `workflow.state`, `workflow.revision` | the run's business state and the revision it runs (grammar revision 3, runtime only) |
//! |            | `workflow.trigger.type`, `workflow.trigger.key.id`, … | what started the run and the control that did (protocol 28, runtime only) |
//! | a module's namespace | `projects.current.key`     | a variable the module declares (see `docs/variables.md`) |
//!
//! `system.project.current.…` and `system.work.session.…` are aliases of
//! `projects.current.…` and `workSession.…` ([`super::ALIASES`]); they keep
//! their spelling when parsed and printed.
//!
//! `steps.` references are parsed by [`crate::graph::Reference::parse`], so
//! every template valid today parses to the same references.
//!
//! A module reference may go on past a structured variable into its members
//! (`projects.current.repositories.cms.path`, `docs/variables.md` §2.8):
//! up to [`super::registry::MAX_REFERENCE_SEGMENTS`] segments in all. The
//! parser keeps the whole dotted text; where the variable's id ends and the
//! member begins is decided by the registry, which knows the declared
//! structured variables ([`super::VariableRegistry::split_member`]).

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::registry::{MODULE_NAMESPACES, PLUGIN_ROOT, VariableId};
use super::{VariableKey, VariableType};
use crate::graph::Reference;
use crate::work_session::WorkSessionVariable;

/// A read-only value taken from the context of the resolution, never set by
/// the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SystemVariable {
    ProjectCurrentId,
    ProjectCurrentKey,
    ProjectCurrentName,
    ProfileCurrentId,
    ProfileCurrentName,
    /// `<model>#<serial>` of the device whose control started the run.
    DeviceCurrentId,
    /// `linux`, `macOs`, `windows` or `other`.
    Platform,
    WorkflowId,
    WorkflowExecutionId,
    /// `system.work.session.…`: the active work session, resolved by the
    /// agent from its live snapshot (`docs/gestures-and-work-session.md`
    /// §8.1).
    WorkSessionId,
    WorkSessionState,
    WorkSessionStartedAt,
    WorkSessionElapsedSeconds,
    WorkSessionProjectId,
    WorkSessionCanFinish,
    /// `workflow.state`: the run's business state key.
    WorkflowState,
    /// `workflow.revision`: the workflow revision the run started on.
    WorkflowRevision,
    /// `workflow.trigger.type`: what kind of thing started the run.
    TriggerType,
    /// `workflow.trigger.gesture`: the input of the triggering control.
    TriggerGesture,
    /// `workflow.trigger.key.id`: the triggering key's opaque id.
    TriggerKeyId,
    /// `workflow.trigger.key.index`: its index among its kind's controls.
    TriggerKeyIndex,
    /// `workflow.trigger.device.id`: `<model>#<serial>` of its device.
    TriggerDeviceId,
    /// `workflow.trigger.device.model`: the model of its device.
    TriggerDeviceModel,
    /// `workflow.trigger.page.id`: the page it was on.
    TriggerPageId,
    /// `workflow.trigger.layout.id`: the layout it was on.
    TriggerLayoutId,
    /// `workflow.trigger.profile.id`: the profile that was active.
    TriggerProfileId,
}

impl SystemVariable {
    pub const ALL: [Self; 26] = [
        Self::ProjectCurrentId,
        Self::ProjectCurrentKey,
        Self::ProjectCurrentName,
        Self::ProfileCurrentId,
        Self::ProfileCurrentName,
        Self::DeviceCurrentId,
        Self::Platform,
        Self::WorkflowId,
        Self::WorkflowExecutionId,
        Self::WorkSessionId,
        Self::WorkSessionState,
        Self::WorkSessionStartedAt,
        Self::WorkSessionElapsedSeconds,
        Self::WorkSessionProjectId,
        Self::WorkSessionCanFinish,
        Self::WorkflowState,
        Self::WorkflowRevision,
        Self::TriggerType,
        Self::TriggerGesture,
        Self::TriggerKeyId,
        Self::TriggerKeyIndex,
        Self::TriggerDeviceId,
        Self::TriggerDeviceModel,
        Self::TriggerPageId,
        Self::TriggerLayoutId,
        Self::TriggerProfileId,
    ];

    /// The `workflow.trigger.…` variables (protocol 28).
    pub const TRIGGER: [Self; 9] = [
        Self::TriggerType,
        Self::TriggerGesture,
        Self::TriggerKeyId,
        Self::TriggerKeyIndex,
        Self::TriggerDeviceId,
        Self::TriggerDeviceModel,
        Self::TriggerPageId,
        Self::TriggerLayoutId,
        Self::TriggerProfileId,
    ];

    /// Whether this is a `workflow.trigger.…` variable, which clients
    /// before protocol 28 cannot read.
    pub fn is_trigger(self) -> bool {
        Self::TRIGGER.contains(&self)
    }

    /// The first IPC protocol whose clients can parse this variable's
    /// reference: 28 for the `workflow.trigger.…` variables, 26 for
    /// `workflow.state` and `workflow.revision` (grammar revision 3), 8
    /// for the work session's and 7 (shared variables and references) for
    /// the rest. A catalog for an older client leaves it out.
    pub fn since_protocol(self) -> u32 {
        match self {
            trigger if trigger.is_trigger() => super::TRIGGER_CONTEXT_PROTOCOL,
            Self::WorkflowState | Self::WorkflowRevision => super::DECISION_WORKFLOWS_PROTOCOL,
            work if work.work_session().is_some() => 8,
            _ => 7,
        }
    }

    /// The work session variable this is, if it is one.
    pub fn work_session(self) -> Option<WorkSessionVariable> {
        Some(match self {
            Self::WorkSessionId => WorkSessionVariable::Id,
            Self::WorkSessionState => WorkSessionVariable::State,
            Self::WorkSessionStartedAt => WorkSessionVariable::StartedAt,
            Self::WorkSessionElapsedSeconds => WorkSessionVariable::ElapsedSeconds,
            Self::WorkSessionProjectId => WorkSessionVariable::ProjectId,
            Self::WorkSessionCanFinish => WorkSessionVariable::CanFinish,
            _ => return None,
        })
    }

    /// The reference path, without braces.
    pub fn path(self) -> &'static str {
        match self {
            Self::ProjectCurrentId => "system.project.current.id",
            Self::ProjectCurrentKey => "system.project.current.key",
            Self::ProjectCurrentName => "system.project.current.name",
            Self::ProfileCurrentId => "system.profile.current.id",
            Self::ProfileCurrentName => "system.profile.current.name",
            Self::DeviceCurrentId => "system.device.current.id",
            Self::Platform => "system.platform",
            Self::WorkflowId => "workflow.id",
            Self::WorkflowExecutionId => "workflow.execution.id",
            Self::WorkflowState => "workflow.state",
            Self::WorkflowRevision => "workflow.revision",
            Self::TriggerType => "workflow.trigger.type",
            Self::TriggerGesture => "workflow.trigger.gesture",
            Self::TriggerKeyId => "workflow.trigger.key.id",
            Self::TriggerKeyIndex => "workflow.trigger.key.index",
            Self::TriggerDeviceId => "workflow.trigger.device.id",
            Self::TriggerDeviceModel => "workflow.trigger.device.model",
            Self::TriggerPageId => "workflow.trigger.page.id",
            Self::TriggerLayoutId => "workflow.trigger.layout.id",
            Self::TriggerProfileId => "workflow.trigger.profile.id",
            Self::WorkSessionId
            | Self::WorkSessionState
            | Self::WorkSessionStartedAt
            | Self::WorkSessionElapsedSeconds
            | Self::WorkSessionProjectId
            | Self::WorkSessionCanFinish => {
                self.work_session().map_or("", WorkSessionVariable::path)
            }
        }
    }

    pub fn value_type(self) -> VariableType {
        match self {
            Self::ProjectCurrentId => VariableType::ProjectId,
            Self::ProfileCurrentId | Self::TriggerProfileId => VariableType::ProfileId,
            Self::WorkflowRevision | Self::TriggerKeyIndex => VariableType::Integer,
            _ => self
                .work_session()
                .map_or(VariableType::String, WorkSessionVariable::value_type),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ProjectCurrentId => "Id of the project in the context",
            Self::ProjectCurrentKey => "Key of the project in the context",
            Self::ProjectCurrentName => "Name of the project in the context",
            Self::ProfileCurrentId => "Id of the profile in the context",
            Self::ProfileCurrentName => "Name of the profile in the context",
            Self::DeviceCurrentId => "The device whose control started the run",
            Self::Platform => "Operating system of this computer",
            Self::WorkflowId => "Id of the running workflow",
            Self::WorkflowExecutionId => "Id of this run of the workflow",
            Self::WorkflowState => "The business state of this run",
            Self::WorkflowRevision => "The workflow revision this run started on",
            Self::TriggerType => {
                "What started this run: a key, a gesture, the app, a schedule, an event…"
            }
            Self::TriggerGesture => {
                "The input that started this run: press, release, click, doubleClick or longPress"
            }
            Self::TriggerKeyId => "The key that started this run (an opaque id)",
            Self::TriggerKeyIndex => "The index of the key that started this run",
            Self::TriggerDeviceId => "The device whose key started this run",
            Self::TriggerDeviceModel => "The model of the device whose key started this run",
            Self::TriggerPageId => "The page the key that started this run was on",
            Self::TriggerLayoutId => "The layout the key that started this run was on",
            Self::TriggerProfileId => "The profile that was active when a key started this run",
            Self::WorkSessionId
            | Self::WorkSessionState
            | Self::WorkSessionStartedAt
            | Self::WorkSessionElapsedSeconds
            | Self::WorkSessionProjectId
            | Self::WorkSessionCanFinish => self
                .work_session()
                .map_or("", WorkSessionVariable::description),
        }
    }

    /// The value exists only while something runs: a preview reports it as
    /// unavailable until run time.
    pub fn runtime_only(self) -> bool {
        matches!(
            self,
            Self::WorkflowExecutionId | Self::WorkflowState | Self::WorkflowRevision
        ) || self.is_trigger()
    }

    /// The value changes with the context (project, device, run) or the
    /// work session, so the picker refreshes it on context events.
    pub fn dynamic(self) -> bool {
        !matches!(self, Self::Platform)
    }

    fn from_path(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.path() == path)
    }
}

/// What a `{{ … }}` placeholder refers to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum VariableRef {
    /// `steps.<node>.output.<key>`, including workflow variables
    /// (`steps.vars.output.<key>`).
    Step(Reference),
    /// `shared.<key>`.
    Shared(VariableKey),
    /// `system.…` and `workflow.…`, including the aliases of module
    /// variables, which keep their spelling.
    System(SystemVariable),
    /// `<namespace>.…`: a variable a module declares, by its canonical id,
    /// in one of the known [`super::registry::MODULE_NAMESPACES`], or under
    /// [`PLUGIN_ROOT`] (`plugins.<publisherCamel>.<nameCamel>.<path>`, a
    /// plugin's variable). While the module is disabled, unsupported or (a
    /// plugin) not installed the reference stays readable and resolves as
    /// unavailable. The id is as written, and may name a member of a
    /// structured variable ([`VariableId::reference`]).
    Module(VariableId),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExpressionError {
    #[error(
        "`{0}` is not a reference; use {{{{ steps.<node>.output.<key> }}}}, \
         {{{{ shared.<namespace>.<name> }}}}, {{{{ system.… }}}}, {{{{ workflow.… }}}} \
         or a module variable such as {{{{ projects.current.key }}}}"
    )]
    Invalid(String),
    #[error("a `{{{{` is not closed")]
    Unclosed,
}

impl VariableRef {
    /// Parses a reference without braces; surrounding spaces are ignored.
    pub fn parse(text: &str) -> Result<Self, ExpressionError> {
        let trimmed = text.trim();
        let invalid = || ExpressionError::Invalid(trimmed.to_owned());
        let (root, rest) = trimmed.split_once('.').ok_or_else(invalid)?;
        match root {
            "steps" => Reference::parse(trimmed)
                .map(Self::Step)
                .map_err(|_| invalid()),
            "shared" => VariableKey::new(rest)
                .map(Self::Shared)
                .map_err(|_| invalid()),
            // `workflow.vars.<key>` is a workflow variable: the same
            // reference as `steps.vars.output.<key>` (grammar revision 3),
            // printed in that spelling.
            "workflow" if rest.starts_with("vars.") => Reference::parse(&format!(
                "steps.{}.output.{}",
                crate::graph::VARIABLES_NODE,
                &rest[5..]
            ))
            .map(Self::Step)
            .map_err(|_| invalid()),
            "system" | "workflow" => SystemVariable::from_path(trimmed)
                .map(Self::System)
                .ok_or_else(invalid),
            // A known module's namespace; whether the variable exists and
            // its module is available is decided when it is resolved.
            root if MODULE_NAMESPACES.contains(&root) => VariableId::reference(trimmed)
                .map(Self::Module)
                .map_err(|_| invalid()),
            // A plugin's namespace, without consulting a list: the reference
            // parses on every computer, whether or not the plugin was ever
            // installed there, and resolves as unavailable without it.
            PLUGIN_ROOT => VariableId::reference(trimmed)
                .ok()
                .filter(|id| id.plugin_owner().is_some())
                .map(Self::Module)
                .ok_or_else(invalid),
            _ => Err(invalid()),
        }
    }

    /// The canonical id of a registered variable: a core or module
    /// variable, or the canonical id of an alias. `None` for shared
    /// variables and node outputs. A module reference gives its id as
    /// written, a member path of a structured variable included.
    pub fn registered_id(&self) -> Option<VariableId> {
        match self {
            Self::System(variable) => Some(variable.canonical()),
            Self::Module(id) => Some(id.clone()),
            Self::Shared(_) | Self::Step(_) => None,
        }
    }
}

impl fmt::Display for VariableRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Step(reference) => reference.fmt(f),
            Self::Shared(key) => write!(f, "shared.{key}"),
            Self::System(variable) => f.write_str(variable.path()),
            Self::Module(id) => id.fmt(f),
        }
    }
}

impl TryFrom<String> for VariableRef {
    type Error = ExpressionError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<WorkSessionVariable> for SystemVariable {
    fn from(variable: WorkSessionVariable) -> Self {
        match variable {
            WorkSessionVariable::Id => Self::WorkSessionId,
            WorkSessionVariable::State => Self::WorkSessionState,
            WorkSessionVariable::StartedAt => Self::WorkSessionStartedAt,
            WorkSessionVariable::ElapsedSeconds => Self::WorkSessionElapsedSeconds,
            WorkSessionVariable::ProjectId => Self::WorkSessionProjectId,
            WorkSessionVariable::CanFinish => Self::WorkSessionCanFinish,
        }
    }
}

impl From<VariableRef> for String {
    fn from(value: VariableRef) -> Self {
        value.to_string()
    }
}

/// Literal text and references of a template, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpressionPart {
    Text(String),
    Reference(VariableRef),
}

/// Parses a template such as `cd {{ shared.paths.root }}/{{ steps.a.output.b }}`.
/// The splitting rules are those of [`crate::graph::parse_template`].
pub fn parse_expression(template: &str) -> Result<Vec<ExpressionPart>, ExpressionError> {
    let mut parts = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        if start > 0 {
            parts.push(ExpressionPart::Text(rest[..start].to_owned()));
        }
        let after = &rest[start + 2..];
        let end = after.find("}}").ok_or(ExpressionError::Unclosed)?;
        parts.push(ExpressionPart::Reference(VariableRef::parse(
            &after[..end],
        )?));
        rest = &after[end + 2..];
    }
    if !rest.is_empty() {
        parts.push(ExpressionPart::Text(rest.to_owned()));
    }
    Ok(parts)
}

/// Every reference in `template`.
pub fn references_in_expression(template: &str) -> Result<Vec<VariableRef>, ExpressionError> {
    Ok(parse_expression(template)?
        .into_iter()
        .filter_map(|part| match part {
            ExpressionPart::Reference(reference) => Some(reference),
            ExpressionPart::Text(_) => None,
        })
        .collect())
}

/// The well-formed references written in `text` read as plain text: each
/// `{{ … }}` whose inside parses as a reference ([`VariableRef::parse`]),
/// in order. Anything else between braces (`{{ }}`, `{{ not a ref }}`, an
/// unclosed `{{`) is not one. For handlers that must not pass a reference
/// on as literal text (`terminal.run`, `docs/terminal.md`).
pub fn written_references(text: &str) -> Vec<VariableRef> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        if let Ok(reference) = VariableRef::parse(&after[..end]) {
            found.push(reference);
            rest = &after[end + 2..];
        } else {
            // `{{ {{ shared.a }}`: the next `{{` may start one.
            rest = after;
        }
    }
    found
}

#[cfg(test)]
mod written_tests {
    use super::*;

    #[test]
    fn written_references_are_the_well_formed_ones() {
        let found = written_references("-lc\n{{ projects.current.start_command }}");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].to_string(), "projects.current.start_command");
        assert_eq!(
            written_references("a {{ shared.team.name }}b{{steps.a.output.b}}").len(),
            2
        );
        for none in [
            "",
            "{{",
            "{{ }}",
            "{{ not a reference }}",
            "{{ unknown.root }}",
            "{{ projects.current.start_command",
            "echo '{{' }}",
        ] {
            assert!(written_references(none).is_empty(), "{none}");
        }
        assert_eq!(written_references("{{ {{ shared.a.b }}").len(), 1);
    }

    /// The editor's grammar (`isWellFormedReference`) reads the same cases
    /// the same way.
    #[test]
    fn the_editor_reads_references_as_the_agent_does() {
        let contract: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../apps/desktop/src/lib/references.contract.json"
        ))
        .unwrap();
        for (list, expected) in [("wellFormed", true), ("notWellFormed", false)] {
            for case in contract[list].as_array().unwrap() {
                let text = case.as_str().unwrap();
                assert_eq!(
                    VariableRef::parse(text).is_ok(),
                    expected,
                    "{list}: {text:?}"
                );
            }
        }
    }
}
