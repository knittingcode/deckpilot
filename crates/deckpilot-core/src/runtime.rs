//! Execution engine for actions and workflows.
//!
//! [`Engine`] executes action instances and workflows against a profile. The
//! device-facing [`Runtime`](crate::device_runtime::Runtime) builds on it.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::graph::executor::{Executor, NestedRun, NodeSlots, RunServices, RunStatus};
use crate::graph::{
    CancellationToken, ExecutionEvent, ExecutionLimits, GraphReport, IssueSeverity, MAX_NESTING,
    WorkflowGraph,
};
use crate::resolution::{
    ContextResolver, Invocation, NoSharedVariables, Resolved, StepOutputs, resolve_parameters,
};
use crate::variables::{ExecutionDependencies, ProjectResolver, VariableResolver};
use crate::{
    ActionContext, ActionInstance, ActionInstanceId, ActionParameters, ActionRegistry,
    ActionResult, ActionStatus, ActiveProjectContext, ContextEffect, ExecutionContext,
    MachineConfig, OnFailure, Profile, ProjectContextError, StepCondition, WorkflowId,
};

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    #[error("action does not exist in this profile")]
    UnknownAction(ActionInstanceId),
    #[error("workflow does not exist in this profile")]
    UnknownWorkflow(WorkflowId),
    #[error("project does not exist in this profile")]
    UnknownProject(crate::ProjectId),
    #[error("no profile is active")]
    NoActiveProfile,
    #[error(transparent)]
    Context(#[from] ProjectContextError),
    #[error("the workflow cannot run: {0}")]
    InvalidWorkflow(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepReport {
    pub action: ActionInstanceId,
    pub result: ActionResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowReport {
    pub workflow: WorkflowId,
    pub status: ActionStatus,
    pub steps: Vec<StepReport>,
}

/// Executes actions and workflows.
///
/// The services an execution depends on are handed to the engine
/// explicitly ([`Engine::with_variables`], [`Engine::with_projects`],
/// [`Engine::with_credentials`], [`Engine::with_notifier`]) and passed on to
/// each action through its [`ExecutionContext`]; there is no global
/// registry of services.
pub struct Engine {
    registry: ActionRegistry,
    credentials: std::sync::Arc<dyn crate::CredentialSource>,
    notifier: std::sync::Arc<dyn crate::notify::Notifier>,
    /// Starts terminal sessions (`terminal.run`); none outside the agent.
    terminals: Option<std::sync::Arc<dyn crate::terminal::TerminalLauncher>>,
    /// Starts and stops key effects (`key-effects.set`, `keyFeedback`);
    /// none outside the agent.
    key_effects: Option<std::sync::Arc<dyn crate::key_effects::KeyEffects>>,
    /// The user's own key appearance profiles (the agent's store).
    effect_profiles: Option<std::sync::Arc<dyn crate::key_effects::EffectProfiles>>,
    /// Shared variables; system variables and node outputs are resolved
    /// from the execution itself.
    variables: std::sync::Arc<dyn VariableResolver>,
    /// The application's active project per profile.
    projects: std::sync::Arc<dyn ProjectResolver>,
    /// The core's and the modules' variables.
    variable_registry: std::sync::Arc<crate::variables::VariableRegistry>,
    /// Live values outside the context (the agent's work session).
    live: std::sync::Arc<dyn crate::variables::LiveState>,
    /// Runs in a context their type does not declare: warned about once,
    /// still run ([`crate::contexts::ContextGuard`]).
    contexts: crate::contexts::ContextGuard,
    /// Runs the programs of Run Command nodes; none outside the agent.
    commands: Option<std::sync::Arc<dyn crate::graph::command::CommandRunner>>,
    /// Records nodes that act while they run (the agent's in-flight
    /// marker, decision 11).
    effects: Option<std::sync::Arc<dyn crate::graph::command::EffectJournal>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("registry", &self.registry)
            .finish_non_exhaustive()
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new(ActionRegistry::default())
    }
}

impl Engine {
    pub fn new(registry: ActionRegistry) -> Self {
        Self {
            registry,
            credentials: std::sync::Arc::new(crate::NoCredentials),
            notifier: std::sync::Arc::new(crate::notify::NoNotifier),
            terminals: None,
            key_effects: None,
            effect_profiles: None,
            variables: std::sync::Arc::new(NoSharedVariables),
            projects: std::sync::Arc::new(crate::variables::doubles::FixedProjects::default()),
            variable_registry: std::sync::Arc::new(crate::variables::VariableRegistry::new()),
            // Devices described by the built-in catalog; no work session.
            live: std::sync::Arc::new(deckpilot_device::ModelCatalog::builtin()),
            contexts: crate::contexts::ContextGuard::default(),
            commands: None,
            effects: None,
        }
    }

    /// The engine with the runner of Run Command nodes (the agent's: the
    /// terminal's allow-list, denied classes, consent and audit).
    #[must_use]
    pub fn with_commands(
        self,
        commands: std::sync::Arc<dyn crate::graph::command::CommandRunner>,
    ) -> Self {
        Self {
            commands: Some(commands),
            ..self
        }
    }

    /// The engine with a journal of nodes that act while they run.
    #[must_use]
    pub fn with_effects(
        self,
        effects: std::sync::Arc<dyn crate::graph::command::EffectJournal>,
    ) -> Self {
        Self {
            effects: Some(effects),
            ..self
        }
    }

    /// The engine with a place to report runs in a context their type does
    /// not declare (the agent's log). They run either way.
    #[must_use]
    pub fn with_context_warnings(
        self,
        sink: std::sync::Arc<dyn crate::contexts::ContextWarnings>,
    ) -> Self {
        Self {
            contexts: crate::contexts::ContextGuard::new(sink),
            ..self
        }
    }

    /// The engine with the variables of the core and of the registered
    /// modules ([`crate::ModuleRegistry::variables`]). Without it only the
    /// core's variables resolve; module variables are unavailable.
    #[must_use]
    pub fn with_variable_registry(
        self,
        variable_registry: std::sync::Arc<crate::variables::VariableRegistry>,
    ) -> Self {
        Self {
            variable_registry,
            ..self
        }
    }

    /// The engine with live values, such as the agent's work session.
    #[must_use]
    pub fn with_live_state(self, live: std::sync::Arc<dyn crate::variables::LiveState>) -> Self {
        Self { live, ..self }
    }

    /// The engine with the shared variables actions may reference.
    #[must_use]
    pub fn with_variables(self, variables: std::sync::Arc<dyn VariableResolver>) -> Self {
        Self { variables, ..self }
    }

    /// The engine with the application's active project of each profile.
    #[must_use]
    pub fn with_projects(self, projects: std::sync::Arc<dyn ProjectResolver>) -> Self {
        Self { projects, ..self }
    }

    /// The resolver for references of actions in `profile`: core and
    /// module variables from the registry, shared variables from this
    /// engine's store, node outputs from `outputs`, repository folders from
    /// `machine`. Its values may carry folder paths; see
    /// [`Engine::action_resolver`] for an action's.
    pub fn resolver<'a>(
        &'a self,
        profile: &'a Profile,
        machine: &'a MachineConfig,
        outputs: Option<&'a dyn StepOutputs>,
    ) -> ContextResolver<'a> {
        ContextResolver {
            profile,
            os: machine.os,
            shared: self.variables.as_ref(),
            outputs,
            registry: &self.variable_registry,
            live: self.live.as_ref(),
            machine: Some(machine),
            private_paths: true,
        }
    }

    /// [`Engine::resolver`] for the parameters of an action of
    /// `action_type`: folder paths only for an action that may see them
    /// ([`ActionRegistry::reads_paths`]), so a plugin without
    /// `resources:paths` reads a repository's `path` as `null`.
    pub fn action_resolver<'a>(
        &'a self,
        profile: &'a Profile,
        machine: &'a MachineConfig,
        outputs: Option<&'a dyn StepOutputs>,
        action_type: &crate::ActionTypeId,
    ) -> ContextResolver<'a> {
        self.resolver(profile, machine, outputs)
            .with_private_paths(self.registry.reads_paths(action_type))
    }

    /// The core's and the modules' variables this engine resolves.
    pub fn variable_registry(&self) -> &crate::variables::VariableRegistry {
        &self.variable_registry
    }

    /// The display environment of `profile` with `project` as its active
    /// project: what key titles are resolved with
    /// ([`crate::variables::resolve_display_template`]), on the device and
    /// for the editor's preview alike. Shared variables come from this
    /// engine's store, core and module variables from its registry.
    pub fn display_templates<R>(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        project: Option<crate::ProjectId>,
        then: impl FnOnce(&crate::variables::DisplayEnvironment<'_>) -> R,
    ) -> R {
        let context = crate::variables::display_context(profile.id, project);
        // A key never shows a folder path (OD-4), whatever it references.
        let resolver = self
            .resolver(profile, machine, None)
            .with_private_paths(false);
        then(&crate::variables::DisplayEnvironment {
            context: &context,
            resolver: &resolver,
            registry: &self.variable_registry,
        })
    }

    /// The engine with a way to show notifications.
    #[must_use]
    pub fn with_notifier(self, notifier: std::sync::Arc<dyn crate::notify::Notifier>) -> Self {
        Self { notifier, ..self }
    }

    /// The engine with a way to start terminal sessions.
    #[must_use]
    pub fn with_terminals(
        self,
        terminals: std::sync::Arc<dyn crate::terminal::TerminalLauncher>,
    ) -> Self {
        Self {
            terminals: Some(terminals),
            ..self
        }
    }

    /// The engine with a way to start and stop key effects.
    #[must_use]
    pub fn with_key_effects(
        self,
        effects: std::sync::Arc<dyn crate::key_effects::KeyEffects>,
    ) -> Self {
        Self {
            key_effects: Some(effects),
            ..self
        }
    }

    /// The engine with the user's own key appearance profiles.
    #[must_use]
    pub fn with_effect_profiles(
        self,
        profiles: std::sync::Arc<dyn crate::key_effects::EffectProfiles>,
    ) -> Self {
        Self {
            effect_profiles: Some(profiles),
            ..self
        }
    }

    /// The engine with the credentials stored on this computer.
    #[must_use]
    pub fn with_credentials(
        self,
        credentials: std::sync::Arc<dyn crate::CredentialSource>,
    ) -> Self {
        Self {
            credentials,
            ..self
        }
    }

    pub fn registry(&self) -> &ActionRegistry {
        &self.registry
    }

    /// The refresh policy of the live state of `action` in `profile`, if
    /// its module provides one.
    pub fn state_policy(
        &self,
        profile: &Profile,
        action: ActionInstanceId,
    ) -> Option<crate::RefreshPolicy> {
        let instance = profile.action(action)?;
        let handler = self.registry.handler(&instance.action_type)?;
        let parameters = handler.definition().normalize(&instance.parameters).ok();
        self.registry.state_policy(
            &instance.action_type,
            parameters.as_ref().unwrap_or(&instance.parameters),
        )
    }

    /// The live state of a key that runs `action` of `profile` with
    /// `project` as its project. Runs the module's provider on the calling
    /// thread, with this engine's credentials, no notifications and
    /// `cancel` as the cancellation token. `None` if the action has no
    /// live state.
    pub fn button_state(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        project: Option<&crate::Project>,
        action: ActionInstanceId,
        cancel: &CancellationToken,
    ) -> Option<Result<crate::ButtonState, crate::StateError>> {
        let instance = profile.action(action)?;
        let handler = self.registry.handler(&instance.action_type)?;
        // A key's state follows the application's active project.
        let resolution = Invocation::default().context(profile, project.map(|p| p.id));
        let lookup = self.action_resolver(profile, machine, None, &instance.action_type);
        let resolved = match resolve_parameters(
            handler.definition(),
            &instance.parameters,
            &lookup,
            &resolution,
            profile,
        ) {
            Ok(resolved) => resolved,
            Err(failure) => {
                let result = failure.into_result();
                return Some(Err(crate::StateError::new(
                    result.code.as_deref().unwrap_or("invalid-configuration"),
                    "the action's configuration is invalid",
                )));
            }
        };
        if handler.definition().requires_project && project.is_none() {
            return Some(Err(crate::StateError::new(
                "no-active-project",
                "this action requires an active project",
            )));
        }
        let ignore = |_: crate::Progress| {};
        let control = crate::ExecutionControl::new(cancel, &ignore);
        let device = crate::variables::doubles::FixedDevice(None);
        let dependencies = ExecutionDependencies {
            variables: &lookup,
            projects: self.projects.as_ref(),
            resources: machine,
            credentials: self.credentials.as_ref(),
            device: &device,
        };
        let context = ExecutionContext::new(profile, project, machine)
            .with_dependencies(dependencies, &resolution)
            .with_control(&control);
        self.registry
            .button_state(&instance.action_type, &resolved.parameters, &context)
            .map(|state| {
                state.map_err(|error| crate::StateError {
                    message: resolved.redactor.redact(&error.message),
                    ..error
                })
            })
    }

    /// Runs one action instance of `profile` and applies its context effects.
    pub fn run_action(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        action: ActionInstanceId,
    ) -> Result<ActionResult, EngineError> {
        self.run_action_from(profile, machine, context, action, &Invocation::default())
    }

    /// [`Engine::run_action`] started from `invocation`, e.g. a device's
    /// key, which its references can read (`system.device.current.id`).
    pub fn run_action_from(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        action: ActionInstanceId,
        invocation: &Invocation,
    ) -> Result<ActionResult, EngineError> {
        self.run_action_with(profile, machine, context, action, None, invocation)
    }

    /// [`Engine::run_action_from`] with values that replace some of the
    /// instance's parameters for this run, e.g. a key binding's
    /// overrides. They go through the same resolution and checks.
    pub fn run_action_with(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        action: ActionInstanceId,
        overrides: Option<&ActionParameters>,
        invocation: &Invocation,
    ) -> Result<ActionResult, EngineError> {
        let instance = profile
            .action(action)
            .ok_or(EngineError::UnknownAction(action))?;
        let overrides = overrides.filter(|o| !o.is_empty());
        self.execute(
            profile, machine, context, instance, overrides, None, invocation,
        )
    }

    /// Runs the steps of a workflow in order. Effects of a step are applied
    /// before the next step runs, so a step that switches project affects the
    /// steps after it. Steps whose condition is not met are reported as
    /// skipped and do not change the outcome of "previous step" conditions.
    pub fn run_workflow(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
    ) -> Result<WorkflowReport, EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        if definition.graph.is_some() {
            let report = self.run_graph(
                profile,
                machine,
                context,
                workflow,
                &CancellationToken::new(),
                &|_| {},
            )?;
            return Ok(report.into_steps());
        }
        let invocation = Invocation::default()
            .with_workflow(workflow)
            .with_context(ActionContext::Sequence);
        let mut report = WorkflowReport {
            workflow,
            status: ActionStatus::Succeeded,
            steps: Vec::new(),
        };
        let mut previous: Option<bool> = None;
        for step in &definition.steps {
            let run = match step.condition {
                StepCondition::Always => true,
                StepCondition::PreviousSucceeded => previous == Some(true),
                StepCondition::PreviousFailed => previous == Some(false),
                StepCondition::ActiveProject { project } => context.project_id() == Some(project),
            };
            if !run {
                let result = ActionResult::skipped("condition not met");
                report.steps.push(StepReport {
                    action: step.action,
                    result,
                });
                continue;
            }
            let result = match profile.action(step.action) {
                Some(instance) => {
                    let overrides = (!step.overrides.is_empty()).then_some(&step.overrides);
                    self.execute(
                        profile,
                        machine,
                        context,
                        instance,
                        overrides,
                        None,
                        &invocation,
                    )?
                }
                None => ActionResult::failure("action no longer exists"),
            };
            let failed = !result.is_success();
            previous = Some(!failed);
            report.steps.push(StepReport {
                action: step.action,
                result,
            });
            if failed {
                report.status = ActionStatus::Failed;
                if step.on_failure == OnFailure::Stop {
                    break;
                }
            }
        }
        Ok(report)
    }

    /// Checks that `workflow` exists and can run on its own, without
    /// running it: a graph must have no errors, and every required input
    /// needs a default. Lets a caller reject a run before starting it in
    /// the background.
    pub fn check_runnable(
        &self,
        profile: &Profile,
        workflow: WorkflowId,
    ) -> Result<(), EngineError> {
        self.check_runnable_with(profile, workflow, &std::collections::BTreeMap::new())
    }

    /// [`Engine::check_runnable`] for a run with these input values.
    pub fn check_runnable_with(
        &self,
        profile: &Profile,
        workflow: WorkflowId,
        inputs: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        if definition.graph.is_some() {
            workflow_inputs(definition, inputs)?;
        }
        self.check_graph(profile, workflow)
    }

    /// The graph of `workflow`, if it has one, has no errors.
    fn check_graph(&self, profile: &Profile, workflow: WorkflowId) -> Result<(), EngineError> {
        self.check_graph_for(profile, workflow, false)
    }

    /// [`Engine::check_graph`]; for a run that continues
    /// (`resuming`), an action whose type is unavailable now does not
    /// stop it ([`crate::graph::ACTION_UNSUPPORTED`]).
    fn check_graph_for(
        &self,
        profile: &Profile,
        workflow: WorkflowId,
        resuming: bool,
    ) -> Result<(), EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        if let Some(graph) = &definition.graph {
            let mut issues = graph.validate(workflow, profile, &self.registry);
            if resuming {
                issues.retain(|i| i.code.as_deref() != Some(crate::graph::ACTION_UNSUPPORTED));
            }
            if !WorkflowGraph::is_runnable(&issues) {
                let first = issues
                    .iter()
                    .find(|i| i.severity == IssueSeverity::Error)
                    .map(|i| i.message.clone())
                    .unwrap_or_default();
                return Err(EngineError::InvalidWorkflow(first));
            }
        }
        Ok(())
    }

    /// Runs `workflow` with progress events and cancellation: its graph if it
    /// has one, otherwise its steps. Steps are reported as nodes named
    /// `step_<n>`, the names [`crate::graph::from_steps`] gives them, so a
    /// run can be shown on the converted graph.
    pub fn execute_workflow(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
    ) -> Result<GraphReport, EngineError> {
        self.execute_workflow_with(
            profile,
            machine,
            context,
            workflow,
            &std::collections::BTreeMap::new(),
            cancel,
            on_event,
        )
    }

    /// [`Engine::execute_workflow`] with values for the workflow's inputs,
    /// e.g. from a trigger. Inputs without a value get their default; a
    /// required one without a value is an error. Workflows without a graph
    /// have no inputs.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_workflow_with(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        inputs: &std::collections::BTreeMap<String, String>,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
    ) -> Result<GraphReport, EngineError> {
        self.execute_workflow_as(
            profile,
            machine,
            context,
            workflow,
            inputs,
            &Invocation::default(),
            cancel,
            on_event,
        )
    }

    /// [`Engine::execute_workflow_with`] for the run `invocation` describes
    /// (its execution id and the device that started it), which references
    /// of its actions can read (`workflow.execution.id`,
    /// `system.device.current.id`).
    #[allow(clippy::too_many_arguments)]
    pub fn execute_workflow_as(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        inputs: &std::collections::BTreeMap<String, String>,
        invocation: &Invocation,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
    ) -> Result<GraphReport, EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        let invocation = invocation.clone().with_workflow(workflow).settled();
        if definition.graph.is_some() {
            let inputs = workflow_inputs(definition, inputs)?;
            // Mappings resolve through the same resolver as the actions'
            // own parameters: this engine's shared variables, system
            // variables from the run.
            let resolver = self.resolver(profile, machine, None);
            let without_paths = resolver.with_private_paths(false);
            let services = RunServices {
                variables: Some(&resolver),
                variables_without_paths: Some(&without_paths),
                device: invocation.device.as_ref(),
                execution: invocation.execution,
                ..self.run_services(&invocation)
            };
            self.run_graph_nested(
                profile,
                machine,
                context,
                workflow,
                &inputs,
                cancel,
                on_event,
                (0, services, None),
                &invocation,
                None,
            )
        } else {
            self.run_steps(
                profile,
                machine,
                context,
                workflow,
                cancel,
                on_event,
                &invocation,
            )
        }
    }

    /// Continues a run of `workflow` that paused at interactive nodes
    /// ([`crate::graph::interactive`]) from its `snapshot`, with the
    /// `answers` that arrived for the nodes it waits at. `profile` must hold
    /// the workflow definition the run started with (the caller stores it
    /// with the snapshot), so a run keeps its version of the workflow even
    /// when the workflow was edited meanwhile. The graph is validated again
    /// against today's profile (its actions, modules and projects); a run
    /// that no longer validates does not continue. Answers that do not fit
    /// leave their node waiting; the caller checks them first
    /// ([`crate::graph::Interaction::accept`]).
    #[allow(clippy::too_many_arguments)]
    pub fn resume_workflow_as(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        snapshot: &crate::graph::RunSnapshot,
        answers: &std::collections::BTreeMap<crate::graph::NodeId, crate::graph::Answer>,
        invocation: &Invocation,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
    ) -> Result<GraphReport, EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        if definition.graph.is_none() {
            return Err(EngineError::InvalidWorkflow(
                "the workflow has no graph".into(),
            ));
        }
        let mut invocation = invocation.clone().with_workflow(workflow).settled();
        // A test run continues only with its own test settings, from the
        // caller that keeps it (it is never continued after the agent
        // restarted: its nodes that act are not journalled); a run that
        // is not a test never continues as one.
        match (&snapshot.test, &invocation.test) {
            (Some(_), None) => {
                return Err(EngineError::InvalidWorkflow(
                    "a test run is not continued after a restart; start the test again".into(),
                ));
            }
            (None, Some(_)) => {
                return Err(EngineError::InvalidWorkflow(
                    "a run that is not a test cannot continue as one".into(),
                ));
            }
            (Some(test), Some(_)) => invocation.test = Some(test.mode.clone()),
            (None, None) => {}
        }
        let resolver = self.resolver(profile, machine, None);
        let without_paths = resolver.with_private_paths(false);
        let services = RunServices {
            variables: Some(&resolver),
            variables_without_paths: Some(&without_paths),
            device: invocation.device.as_ref(),
            execution: invocation.execution,
            ..self.run_services(&invocation)
        };
        // The start node's outputs (the run's inputs) are in the snapshot.
        let inputs = std::collections::BTreeMap::new();
        self.run_graph_nested(
            profile,
            machine,
            context,
            workflow,
            &inputs,
            cancel,
            on_event,
            (0, services, None),
            &invocation,
            Some(crate::graph::executor::Resume { snapshot, answers }),
        )
    }

    /// The sequential engine of [`Engine::run_workflow`] with events and
    /// cancellation between steps.
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn run_steps(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
        invocation: &Invocation,
    ) -> Result<GraphReport, EngineError> {
        use crate::graph::{NodeId, NodeReport, NodeStatus, StepError};
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        // Every step runs as a step, whatever started the Multi Action.
        let invocation = &invocation.clone().with_context(ActionContext::Sequence);
        let start = std::time::Instant::now();
        let elapsed = |since: std::time::Instant| {
            u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
        };
        let mut nodes = Vec::with_capacity(definition.steps.len());
        let mut failed = false;
        let mut stopped = false;
        let mut previous: Option<bool> = None;
        for (index, step) in definition.steps.iter().enumerate() {
            let node = NodeId::new(format!("step_{}", index + 1)).expect("step ids are valid");
            let mut report = NodeReport {
                node: node.clone(),
                status: NodeStatus::Skipped,
                attempts: 0,
                started_ms: elapsed(start),
                duration_ms: 0,
                message: String::new(),
                output: std::collections::BTreeMap::new(),
                error: None,
                action: Some(step.action),
                workflow: None,
                sets_variables: false,
            };
            let run = match step.condition {
                StepCondition::Always => true,
                StepCondition::PreviousSucceeded => previous == Some(true),
                StepCondition::PreviousFailed => previous == Some(false),
                StepCondition::ActiveProject { project } => context.project_id() == Some(project),
            };
            if cancel.is_cancelled() {
                report.status = NodeStatus::Cancelled;
            } else if stopped {
                "not run".clone_into(&mut report.message);
            } else if !run {
                "condition not met".clone_into(&mut report.message);
            } else if self.skipped_in_test(profile, step.action, invocation) {
                // A test run (decision 8) acts nowhere: a step that opens
                // or changes something is skipped like such a graph node.
                crate::graph::executor::TEST_SKIPPED.clone_into(&mut report.message);
                previous = Some(true);
            } else {
                on_event(ExecutionEvent::NodeStarted { node: node.clone() });
                let begun = std::time::Instant::now();
                let token = cancel.child();
                let progress = |progress: crate::Progress| {
                    on_event(ExecutionEvent::NodeProgress {
                        node: node.clone(),
                        progress,
                    });
                };
                let control = crate::ExecutionControl::new(&token, &progress);
                let result = match profile.action(step.action) {
                    Some(instance) => {
                        let overrides = (!step.overrides.is_empty()).then_some(&step.overrides);
                        self.execute(
                            profile,
                            machine,
                            context,
                            instance,
                            overrides,
                            Some(&control),
                            invocation,
                        )?
                    }
                    None => ActionResult::failure("action no longer exists"),
                };
                report.attempts = 1;
                report.duration_ms = elapsed(begun);
                let succeeded = result.is_success();
                previous = Some(succeeded);
                if succeeded {
                    report.status = NodeStatus::Succeeded;
                    report.output = result.data;
                } else {
                    report.status = NodeStatus::Failed;
                    report.error = Some(StepError {
                        code: "action.failed".into(),
                        message: result.message.clone(),
                        retryable: false,
                        action_code: result.code.clone(),
                    });
                    failed = true;
                    stopped = step.on_failure == OnFailure::Stop;
                }
                report.message = result.message;
            }
            on_event(ExecutionEvent::NodeFinished {
                report: report.clone(),
            });
            nodes.push(report);
        }
        let status = if nodes.iter().any(|n| n.status == NodeStatus::Cancelled) {
            RunStatus::Cancelled
        } else if failed {
            RunStatus::Failed
        } else {
            RunStatus::Succeeded
        };
        Ok(GraphReport {
            workflow,
            status,
            duration_ms: elapsed(start),
            nodes,
            context_conflict: None,
            suspended: None,
        })
    }

    /// Whether a step running `action` is skipped in `invocation`'s test
    /// run: it opens or changes something (or its type is unknown) and
    /// the test does not allow side effects. Mocks name graph nodes of
    /// the started workflow only, never steps.
    fn skipped_in_test(
        &self,
        profile: &Profile,
        action: crate::ActionInstanceId,
        invocation: &Invocation,
    ) -> bool {
        let Some(test) = &invocation.test else {
            return false;
        };
        let effect = profile
            .action(action)
            .and_then(|instance| self.registry.definition(&instance.action_type))
            .map_or(crate::graph::ActionEffect::Modifies, |d| d.node.effect);
        effect != crate::graph::ActionEffect::ReadOnly && !test.allow_side_effects
    }

    /// Runs the graph of `workflow`. The graph is validated first; a graph
    /// with errors does not run. See [`crate::graph`] for the semantics.
    pub fn run_graph(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
    ) -> Result<GraphReport, EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        let inputs = workflow_inputs(definition, &std::collections::BTreeMap::new())?;
        let resolver = self.resolver(profile, machine, None);
        let without_paths = resolver.with_private_paths(false);
        let services = RunServices {
            variables: Some(&resolver),
            variables_without_paths: Some(&without_paths),
            commands: self.commands.as_deref(),
            effects: self.effects.as_deref(),
            ..RunServices::default()
        };
        self.run_graph_nested(
            profile,
            machine,
            context,
            workflow,
            &inputs,
            cancel,
            on_event,
            (0, services, None),
            &Invocation::default().with_workflow(workflow),
            None,
        )
    }

    /// [`Engine::execute_workflow_with`] for a graph workflow whose
    /// references to shared, system and workflow variables are resolved
    /// through `services` (see [`crate::graph::RunServices`]); nested
    /// workflows use the same services and run.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_graph_with_services(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        inputs: &std::collections::BTreeMap<String, String>,
        services: RunServices<'_>,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
    ) -> Result<GraphReport, EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        let inputs = workflow_inputs(definition, inputs)?;
        self.run_graph_nested(
            profile,
            machine,
            context,
            workflow,
            &inputs,
            cancel,
            on_event,
            (0, services, None),
            &Invocation {
                device: services.device.cloned(),
                workflow: Some(workflow),
                execution: services.execution,
                origin: None,
                context: None,
                revision: None,
                test: None,
                trigger: services.trigger.cloned(),
            },
            None,
        )
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn run_graph_nested(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        workflow: WorkflowId,
        inputs: &std::collections::BTreeMap<String, String>,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(ExecutionEvent) + Sync),
        (depth, services, slots): (usize, RunServices<'_>, Option<&NodeSlots>),
        invocation: &Invocation,
        resume: Option<crate::graph::executor::Resume<'_>>,
    ) -> Result<GraphReport, EngineError> {
        let definition = profile
            .workflow(workflow)
            .ok_or(EngineError::UnknownWorkflow(workflow))?;
        let graph = definition
            .graph
            .as_ref()
            .ok_or_else(|| EngineError::InvalidWorkflow("the workflow has no graph".into()))?;
        // A paused run whose plugin action is unavailable now continues:
        // that node asks the user when the run reaches it (design D18).
        self.check_graph_for(profile, workflow, resume.is_some())?;
        if depth > MAX_NESTING {
            return Err(EngineError::InvalidWorkflow(
                "workflows are nested too deeply".into(),
            ));
        }
        // The top-level run's node threads, shared by the runs nested in it.
        let own_slots;
        let slots = if let Some(slots) = slots {
            slots
        } else {
            own_slots = NodeSlots::new(ExecutionLimits::default());
            &own_slots
        };
        // An action node runs as a workflow node.
        let node_invocation = invocation.clone().with_context(ActionContext::Workflow);
        let run_action = |instance: &ActionInstance,
                          overrides: &ActionParameters,
                          context: &mut ActiveProjectContext,
                          control: &crate::ExecutionControl<'_>,
                          outputs: &dyn StepOutputs,
                          keys: &crate::graph::executor::NodeKeys<'_>| {
            let overrides = (!overrides.is_empty()).then_some(overrides);
            // The run's node outputs so far, for `steps.` references in the
            // instance's own parameters. Mapped values arrive resolved, as
            // values without `{{ }}`, but `keys` names them: they are
            // re-marked `Provenance::Mapped` (and values written in the
            // node itself `Provenance::Node`), never taken for `Literal`.
            self.execute_with_outputs(
                profile,
                machine,
                context,
                instance,
                overrides,
                Some(control),
                &node_invocation,
                Some((outputs, keys)),
            )
        };
        // A nested workflow of a test run is tested too, without the
        // mocks: they name the started workflow's nodes, and a nested
        // node with the same id is another node (mock the Call or Loop
        // node to replace a nested workflow).
        let nested_invocation = Invocation {
            test: invocation
                .test
                .as_ref()
                .map(|test| crate::graph::test_mode::TestMode {
                    mocks: std::collections::BTreeMap::new(),
                    allow_side_effects: test.allow_side_effects,
                }),
            ..invocation.clone()
        };
        let nested_services = RunServices {
            test: nested_invocation.test.as_ref(),
            nested: true,
            ..services
        };
        // Nested workflows report their progress as part of the Loop or
        // Call node; their own nodes are not reported.
        let run_nested = |nested: WorkflowId,
                          values: &std::collections::BTreeMap<String, String>,
                          context: &mut ActiveProjectContext,
                          token: &CancellationToken| {
            let inner = profile
                .workflow(nested)
                .ok_or(EngineError::UnknownWorkflow(nested))?;
            let report = if let Some(inner_graph) = &inner.graph {
                let values = workflow_inputs(inner, values)?;
                let report = self.run_graph_nested(
                    profile,
                    machine,
                    context,
                    nested,
                    &values,
                    token,
                    &|_| {},
                    (depth + 1, nested_services, Some(slots)),
                    &nested_invocation.clone().with_workflow(nested),
                    None,
                )?;
                if report.status == RunStatus::Waiting {
                    // Validation keeps interactive workflows out of Loop and
                    // Call nodes; one that still pauses there fails them.
                    return Ok(NestedRun {
                        status: RunStatus::Failed,
                        outputs: std::collections::BTreeMap::new(),
                        failure: Some(format!(
                            "{}: a workflow that asks questions cannot run inside another",
                            inner.name
                        )),
                    });
                }
                let outputs = if report.status == RunStatus::Succeeded {
                    workflow_outputs(inner_graph, &report)
                } else {
                    std::collections::BTreeMap::new()
                };
                (report, outputs)
            } else {
                let report = self.run_steps(
                    profile,
                    machine,
                    context,
                    nested,
                    token,
                    &|_| {},
                    &nested_invocation.clone().with_workflow(nested),
                )?;
                (report, std::collections::BTreeMap::new())
            };
            let (report, outputs) = report;
            let failure = report
                .nodes
                .iter()
                .find(|n| n.status == crate::graph::NodeStatus::Failed)
                .map(|n| {
                    let message = n.error.as_ref().map_or(n.message.as_str(), |e| &e.message);
                    format!("{}: {}", n.node, crate::history::shorten(message))
                });
            Ok(NestedRun {
                status: report.status,
                outputs,
                failure,
            })
        };
        Executor {
            workflow,
            graph,
            profile,
            registry: &self.registry,
            run_action: &run_action,
            run_nested: &run_nested,
            inputs,
            on_event,
            cancel,
            slots,
            services,
            summary: std::sync::Mutex::new(crate::RunSummary {
                workflow: Some(workflow),
                workflow_name: Some(definition.name.clone()),
                ..crate::RunSummary::default()
            }),
            started: std::time::Instant::now(),
            business: std::sync::Mutex::new(None),
            succeeded: std::sync::Mutex::new(std::collections::BTreeSet::new()),
            resume,
        }
        .run(context)
    }

    /// The engine's services of a run (`invocation`'s test settings and
    /// revision), without the resolvers the caller adds.
    fn run_services<'s>(&'s self, invocation: &'s Invocation) -> RunServices<'s> {
        RunServices {
            commands: self.commands.as_deref(),
            effects: self.effects.as_deref(),
            test: invocation.test.as_ref(),
            revision: invocation.revision,
            trigger: invocation.trigger.as_ref(),
            ..RunServices::default()
        }
    }

    /// One action through the resolution pipeline (see
    /// [`crate::resolution`]): definition, configured values, captured
    /// context, references, validation, permissions, execution with
    /// injected services, redaction, effects.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        instance: &ActionInstance,
        overrides: Option<&ActionParameters>,
        control: Option<&crate::ExecutionControl<'_>>,
        invocation: &Invocation,
    ) -> Result<ActionResult, EngineError> {
        self.execute_with_outputs(
            profile, machine, context, instance, overrides, control, invocation, None,
        )
    }

    /// [`Engine::execute`] with the outputs of the run so far, for `steps.`
    /// references in the instance's parameters, and the keys of the
    /// overrides a mapping filled and a sensitive value was mapped into.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(crate) fn execute_with_outputs(
        &self,
        profile: &Profile,
        machine: &MachineConfig,
        context: &mut ActiveProjectContext,
        instance: &ActionInstance,
        overrides: Option<&ActionParameters>,
        control: Option<&crate::ExecutionControl<'_>>,
        invocation: &Invocation,
        run: Option<(&dyn StepOutputs, &crate::graph::executor::NodeKeys<'_>)>,
    ) -> Result<ActionResult, EngineError> {
        let outputs = run.map(|(outputs, _)| outputs);
        let project = context.project(profile)?;
        // The context is captured once: the run's own project inside a
        // workflow, never replaced by the application's active project.
        let resolution = invocation.context(profile, project.map(|p| p.id));
        let lookup = self.action_resolver(profile, machine, outputs, &instance.action_type);
        let device = crate::variables::doubles::FixedDevice(invocation.device.clone());
        let dependencies = ExecutionDependencies {
            variables: &lookup,
            projects: self.projects.as_ref(),
            resources: machine,
            credentials: self.credentials.as_ref(),
            device: &device,
        };
        let base = ExecutionContext::new(profile, project, machine)
            .with_dependencies(dependencies, &resolution)
            .with_notifier(self.notifier.as_ref())
            .with_origin(invocation.origin);
        let base = match self.terminals.as_deref() {
            Some(terminals) => base.with_terminals(terminals),
            None => base,
        };
        let base = match self.key_effects.as_deref() {
            Some(effects) => base.with_key_effects(effects),
            None => base,
        };
        let base = match self.effect_profiles.as_deref() {
            Some(profiles) => base.with_effect_profiles(profiles),
            None => base,
        };
        let Some(handler) = self.registry.handler(&instance.action_type) else {
            return Ok(self
                .registry
                .dispatch(&instance.action_type, &instance.parameters, &base));
        };
        // The single entry point of every action run: a use outside the
        // type's contexts is reported once and runs anyway (warn-only, D1).
        // A deck action in a workflow still fails as before, with
        // `not-from-a-key` (`settle_request`).
        self.contexts
            .check(handler.definition(), instance, invocation);
        let configured = match overrides {
            Some(overrides) => instance.parameters.overlay(overrides),
            None => instance.parameters.clone(),
        };
        // An action that needs configuration says so before anything else
        // about the run (`crate::completeness`); `resolve_parameters`
        // checks again after resolving references.
        let missing = handler.definition().missing(&configured);
        if !missing.is_empty() {
            return Ok(crate::resolution::ResolutionFailure::Incomplete {
                missing,
                other: Vec::new(),
            }
            .into_result());
        }
        if handler.definition().requires_project && project.is_none() {
            return Ok(ActionResult::failure(
                "this action requires an active project",
            ));
        }
        let Resolved {
            parameters,
            redactor,
            provenance,
        } = match resolve_parameters(
            handler.definition(),
            &configured,
            &lookup,
            &resolution,
            profile,
        ) {
            Ok(resolved) => resolved,
            Err(failure) => return Ok(failure.into_result()),
        };
        if let Some((key, reference)) = parameters.references().next() {
            // Resolution is not wired in yet: a handler must never see an
            // unresolved value, so the action does not run.
            return Ok(ActionResult::error(
                "reference-unavailable",
                format!(
                    "parameter `{key}`: {{{{ {reference} }}}} cannot be resolved by this version"
                ),
            ));
        }
        let problems = self
            .registry
            .check_parameters(&instance.action_type, &parameters, profile);
        if !problems.is_empty() {
            let problems: Vec<String> = problems.iter().map(|p| redactor.redact(p)).collect();
            return Ok(ActionResult::failure(format!(
                "invalid configuration: {}",
                problems.join("; ")
            )));
        }
        // Progress messages leave the action through the run's events:
        // sensitive values are removed from them too.
        let redact_progress = |progress: crate::Progress| {
            if let Some(control) = control {
                (control.progress)(crate::Progress {
                    message: redactor.redact(&progress.message),
                    ..progress
                });
            }
        };
        let redacted_control = control.map(|control| crate::ExecutionControl {
            cancel: control.cancel,
            progress: &redact_progress,
            summary: control.summary.clone(),
        });
        // A workflow node's mapped values, which a handler must not take
        // for values the user typed; a value written as it is in the node
        // itself is `Node`, never `Literal`: only a handler that says so
        // (`terminal.run`) takes it for the user's own. A sensitive value
        // mapped into one stays known as such.
        let provenance = match run {
            Some((_, keys)) => provenance
                .written_in_node(
                    overrides
                        .into_iter()
                        .flat_map(|o| o.iter().map(|(key, _)| key)),
                )
                .mapped(keys.mapped)
                .sensitive(keys.sensitive),
            None => provenance,
        };
        let base = base.with_provenance(&provenance);
        let execution = match &redacted_control {
            Some(control) => base.with_control(control),
            None => base,
        };
        let result = self
            .registry
            .dispatch(&instance.action_type, &parameters, &execution);
        let mut result = settle_request(redactor.redact_result(result), invocation);
        if result.is_success() {
            let requested = std::mem::take(&mut result.effects);
            for effect in &requested {
                match apply_effect(profile, context, effect, &mut result) {
                    Ok(applied) => result.effects.push(applied),
                    Err(failure) => {
                        result = failure;
                        break;
                    }
                }
            }
        }
        Ok(result)
    }
}

/// The error code of an action with [`crate::DeckRequest`]s that was run
/// where nothing applies them, e.g. as a workflow node.
pub const NOT_FROM_A_KEY: &str = "not-from-a-key";

/// `result` as its caller may see it: with its [`crate::DeckRequest`] only
/// when the action succeeded and the caller of a run started by
/// `invocation` applies requests. The device runtime does, for a key, a
/// gesture and a run from the app; a workflow run does not, and the action
/// fails there rather than report a success that did nothing.
fn settle_request(mut result: ActionResult, invocation: &Invocation) -> ActionResult {
    if !result.is_success() {
        result.request = None;
        return result;
    }
    let applied = invocation.workflow.is_none()
        && matches!(
            invocation.origin,
            Some(
                crate::RunOrigin::Key
                    | crate::RunOrigin::Gesture
                    | crate::RunOrigin::App
                    | crate::RunOrigin::Simulated
            )
        );
    if result.request.is_some() && !applied {
        return ActionResult::error(
            NOT_FROM_A_KEY,
            "this action runs from a key or from the app, not inside a workflow",
        );
    }
    result
}

/// Applies `effect` to `context` and returns it as applied. Selection is
/// validated against the active profile, so an action can never activate
/// another profile's project.
///
/// A cycle steps from the project active *now*: effects are applied one
/// at a time by whoever owns `context`, so several cycles requested in a
/// row each move one project on. It is reported as the selection it made,
/// and `result`'s project data is set to that project.
fn apply_effect(
    profile: &Profile,
    context: &mut ActiveProjectContext,
    effect: &ContextEffect,
    result: &mut ActionResult,
) -> Result<ContextEffect, ActionResult> {
    match *effect {
        ContextEffect::SelectProject { project } => context
            .select(profile, project)
            .map(|()| ContextEffect::SelectProject { project })
            .map_err(|error| ActionResult::failure(error.to_string())),
        ContextEffect::CycleProject {
            direction,
            wrap_around,
        } => {
            let current = context
                .project(profile)
                .map_err(|error| ActionResult::failure(error.to_string()))?
                .map(|p| p.id);
            let target =
                crate::ProjectSwitcher::step(&profile.projects, current, direction, wrap_around)
                    .map_err(|error| ActionResult::error(error.code(), error.to_string()))?;
            context
                .select(profile, target)
                .map_err(|error| ActionResult::failure(error.to_string()))?;
            if let Some(project) = profile.project(target) {
                let id = project.id.to_string();
                if result.data.get("projectId").is_some_and(|seen| *seen != id) {
                    // The handler saw another project than the one active now.
                    result.message = format!("switched to {}", project.key);
                }
                result.data.insert("projectId".into(), id);
                result
                    .data
                    .insert("projectKey".into(), project.key.to_string());
                result
                    .data
                    .insert("projectName".into(), project.name.clone());
            }
            Ok(ContextEffect::SelectProject { project: target })
        }
    }
}

/// The values of `workflow`'s declared inputs for a run: `given` values for
/// declared inputs, otherwise their defaults. A required input without a
/// value is an error; values are checked by the caller.
fn workflow_inputs(
    workflow: &crate::Workflow,
    given: &std::collections::BTreeMap<String, String>,
) -> Result<std::collections::BTreeMap<String, String>, EngineError> {
    let mut values = std::collections::BTreeMap::new();
    for input in &workflow.inputs {
        match (given.get(&input.key), &input.default) {
            (Some(value), _) => {
                values.insert(input.key.clone(), value.clone());
            }
            (None, Some(default)) if !input.required => {
                values.insert(input.key.clone(), default.clone());
            }
            (None, _) if input.required => {
                return Err(EngineError::InvalidWorkflow(format!(
                    "{} needs a value for its input `{}`; run it from a Sub-workflow node",
                    workflow.name, input.key
                )));
            }
            (None, _) => {}
        }
    }
    Ok(values)
}

/// The declared outputs a top-level run of `definition` set, read from its
/// report before it is made safe for history (sensitive values included):
/// empty unless it is a graph workflow whose run succeeded. A nested run
/// hands its outputs to the calling node the same way.
pub fn declared_outputs(
    definition: &crate::Workflow,
    report: &GraphReport,
) -> std::collections::BTreeMap<String, String> {
    match &definition.graph {
        Some(graph) if report.status == RunStatus::Succeeded => workflow_outputs(graph, report),
        _ => std::collections::BTreeMap::new(),
    }
}

/// The declared outputs a finished run set: the values of its Output nodes
/// that succeeded, in the order they finished (a later one overrides).
fn workflow_outputs(
    graph: &WorkflowGraph,
    report: &GraphReport,
) -> std::collections::BTreeMap<String, String> {
    let mut outputs = std::collections::BTreeMap::new();
    for node in &report.nodes {
        let is_output = graph
            .node(&node.node)
            .is_some_and(|n| matches!(n.kind, crate::graph::NodeKind::Output { .. }));
        if is_output && node.status == crate::graph::NodeStatus::Succeeded {
            outputs.extend(node.output.clone());
        }
    }
    outputs
}

impl GraphReport {
    /// The action nodes as a step report, for callers of the sequential
    /// interface (device bindings, the agent's last-run summary).
    pub fn into_steps(self) -> WorkflowReport {
        let status = match self.status {
            // A paused run did not fail: what ran so far succeeded or was
            // handled, and it continues when the user answers.
            RunStatus::Succeeded | RunStatus::Waiting => ActionStatus::Succeeded,
            RunStatus::Failed | RunStatus::Cancelled => ActionStatus::Failed,
        };
        let steps = self
            .nodes
            .into_iter()
            .filter_map(|node| {
                let action = node.action?;
                let result = match node.status {
                    crate::graph::NodeStatus::Succeeded => {
                        let mut result = ActionResult::success(node.message);
                        result.data = node.output;
                        result
                    }
                    crate::graph::NodeStatus::Failed => {
                        ActionResult::failure(node.error.map(|e| e.message).unwrap_or(node.message))
                    }
                    crate::graph::NodeStatus::Skipped if !node.message.is_empty() => {
                        ActionResult::skipped(node.message)
                    }
                    crate::graph::NodeStatus::Skipped => ActionResult::skipped("not run"),
                    crate::graph::NodeStatus::Cancelled => ActionResult::skipped("cancelled"),
                };
                Some(StepReport { action, result })
            })
            .collect();
        WorkflowReport {
            workflow: self.workflow,
            status,
            steps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{echo_type, registry, select_type, with_projects};
    use crate::{ActionParameters, Os, ParameterValue, Workflow};

    struct Fixture {
        profile: Profile,
        log: ActionInstanceId,
        next: ActionInstanceId,
        engine: Engine,
    }

    fn fixture() -> Fixture {
        let engine = Engine::new(registry());
        let registry = engine.registry();
        let mut profile = with_projects("Work", &["SHOP", "CMR", "CMS"]);
        let log = registry
            .create_instance(
                "Announce",
                echo_type(),
                &ActionParameters::new().with(
                    "message",
                    ParameterValue::Text("now on {project.key}".into()),
                ),
            )
            .unwrap();
        let next = registry
            .create_instance("Next project", select_type(), &ActionParameters::new())
            .unwrap();
        let (log_id, next_id) = (log.id, next.id);
        profile.actions.extend([log, next]);
        Fixture {
            profile,
            log: log_id,
            next: next_id,
            engine,
        }
    }

    fn machine() -> MachineConfig {
        MachineConfig::new(Os::current())
    }

    #[test]
    fn a_cycle_steps_from_the_project_active_when_it_is_applied() {
        let profile = with_projects("Work", &["SHOP", "CMR", "CMS"]);
        let (cmr, cms) = (profile.projects[1].id, profile.projects[2].id);
        let cycle = |direction, wrap_around| ContextEffect::CycleProject {
            direction,
            wrap_around,
        };
        let next = cycle(crate::CycleDirection::Next, true);
        // The handler saw SHOP and expected CMR, but CMR became active
        // before the effect was applied: the cycle moves on from CMR.
        let mut context = ActiveProjectContext::new(&profile);
        context.select(&profile, cmr).unwrap();
        let mut result = ActionResult::success("switched to CMR")
            .with_data("projectId", cmr.to_string())
            .with_data("projectKey", "CMR");
        let applied = apply_effect(&profile, &mut context, &next, &mut result).unwrap();
        assert_eq!(applied, ContextEffect::SelectProject { project: cms });
        assert_eq!(context.project_id(), Some(cms));
        assert_eq!(result.data["projectKey"], "CMS");
        assert_eq!(result.data["projectId"], cms.to_string());
        assert_eq!(result.message, "switched to CMS");

        // Without wrap-around the end fails with its code and changes nothing.
        let failure = apply_effect(
            &profile,
            &mut context,
            &cycle(crate::CycleDirection::Next, false),
            &mut ActionResult::success(""),
        )
        .unwrap_err();
        assert_eq!(failure.code.as_deref(), Some("at-last-project"));
        assert_eq!(context.project_id(), Some(cms));

        // A context of another profile (the profile changed between the
        // press and the effect) is never changed.
        let home = with_projects("Home", &["BLOG"]);
        assert!(apply_effect(&home, &mut context, &next, &mut ActionResult::success("")).is_err());
        assert_eq!(context.project_id(), Some(cms));

        let empty = with_projects("Empty", &[]);
        let mut none = ActiveProjectContext::new(&empty);
        let failure =
            apply_effect(&empty, &mut none, &next, &mut ActionResult::success("")).unwrap_err();
        assert_eq!(failure.code.as_deref(), Some("no-projects"));
    }

    #[test]
    fn button_states_of_action_instances() {
        let f = fixture();
        let machine = machine();
        let cms = &f.profile.projects[2];
        let cancel = CancellationToken::new();
        assert!(f.engine.state_policy(&f.profile, f.log).is_some());
        assert!(f.engine.state_policy(&f.profile, f.next).is_none());
        let state = f
            .engine
            .button_state(&f.profile, &machine, Some(cms), f.log, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(state.label.as_deref(), Some("now on CMS"));
        assert!(
            f.engine
                .button_state(&f.profile, &machine, None, f.next, &cancel)
                .is_none()
        );
        assert!(
            f.engine
                .button_state(&f.profile, &machine, None, ActionInstanceId::new(), &cancel)
                .is_none()
        );
    }

    #[test]
    fn workflow_steps_observe_earlier_effects() {
        let mut f = fixture();
        let workflow = Workflow::new("Switch and announce")
            .step(f.next, OnFailure::Stop)
            .step(f.log, OnFailure::Stop);
        let workflow_id = workflow.id;
        f.profile.workflows.push(workflow);

        let mut context = ActiveProjectContext::new(&f.profile);
        let report = f
            .engine
            .run_workflow(&f.profile, &machine(), &mut context, workflow_id)
            .unwrap();
        assert_eq!(report.status, ActionStatus::Succeeded);
        assert_eq!(report.steps[1].result.message, "now on CMR");
    }

    #[test]
    fn observed_step_runs_report_nodes_and_events() {
        let mut f = fixture();
        let workflow = Workflow::new("Switch and announce")
            .step(f.next, OnFailure::Stop)
            .step(f.log, OnFailure::Stop);
        let workflow_id = workflow.id;
        f.profile.workflows.push(workflow);

        let events = std::sync::Mutex::new(Vec::new());
        let mut context = ActiveProjectContext::new(&f.profile);
        let report = f
            .engine
            .execute_workflow(
                &f.profile,
                &machine(),
                &mut context,
                workflow_id,
                &CancellationToken::new(),
                &|event| events.lock().unwrap().push(event),
            )
            .unwrap();
        assert_eq!(report.status, RunStatus::Succeeded);
        let ids: Vec<_> = report.nodes.iter().map(|n| n.node.to_string()).collect();
        assert_eq!(ids, ["step_1", "step_2"]);
        assert_eq!(report.nodes[1].message, "now on CMR");
        // Started and finished for each step, in order.
        assert_eq!(events.lock().unwrap().len(), 4);
        // The effect reached the caller's context.
        assert_eq!(
            context.project(&f.profile).unwrap().unwrap().key.as_str(),
            "CMR"
        );
    }

    #[test]
    fn cancelled_step_runs_stop_before_the_next_step() {
        let mut f = fixture();
        let workflow = Workflow::new("Two")
            .step(f.log, OnFailure::Stop)
            .step(f.log, OnFailure::Stop);
        let workflow_id = workflow.id;
        f.profile.workflows.push(workflow);
        let cancel = CancellationToken::new();
        let mut context = ActiveProjectContext::new(&f.profile);
        let report = f
            .engine
            .execute_workflow(
                &f.profile,
                &machine(),
                &mut context,
                workflow_id,
                &cancel,
                &|event| {
                    if matches!(event, ExecutionEvent::NodeFinished { .. }) {
                        cancel.cancel();
                    }
                },
            )
            .unwrap();
        assert_eq!(report.status, RunStatus::Cancelled);
        assert_eq!(report.nodes[0].status, crate::graph::NodeStatus::Succeeded);
        assert_eq!(report.nodes[1].status, crate::graph::NodeStatus::Cancelled);
        assert_eq!(report.into_steps().status, ActionStatus::Failed);
    }

    #[test]
    fn workflow_failure_policy() {
        let mut f = fixture();
        let missing = ActionInstanceId::new();
        let stop = Workflow::new("Stop")
            .step(missing, OnFailure::Stop)
            .step(f.log, OnFailure::Stop);
        let cont = Workflow::new("Continue")
            .step(missing, OnFailure::Continue)
            .step(f.log, OnFailure::Stop);
        let (stop_id, cont_id) = (stop.id, cont.id);
        f.profile.workflows.extend([stop, cont]);
        let mut context = ActiveProjectContext::new(&f.profile);

        let report = f
            .engine
            .run_workflow(&f.profile, &machine(), &mut context, stop_id)
            .unwrap();
        assert_eq!(
            (report.status, report.steps.len()),
            (ActionStatus::Failed, 1)
        );

        let report = f
            .engine
            .run_workflow(&f.profile, &machine(), &mut context, cont_id)
            .unwrap();
        assert_eq!(
            (report.status, report.steps.len()),
            (ActionStatus::Failed, 2)
        );
        assert!(report.steps[1].result.is_success());
    }

    #[test]
    fn step_conditions_and_overrides() {
        let mut f = fixture();
        let cms = f.profile.projects[2].id;
        let mut workflow = Workflow::new("Conditional")
            .step(f.log, OnFailure::Continue)
            .step(f.log, OnFailure::Continue)
            .step(f.log, OnFailure::Continue)
            .step(f.log, OnFailure::Continue);
        workflow.steps[1].condition = StepCondition::PreviousFailed;
        workflow.steps[2].condition = StepCondition::ActiveProject { project: cms };
        workflow.steps[3].condition = StepCondition::PreviousSucceeded;
        workflow.steps[3].overrides = ActionParameters::new().with(
            "message",
            ParameterValue::Text("override {project.key}".into()),
        );
        let id = workflow.id;
        f.profile.workflows.push(workflow);
        let mut context = ActiveProjectContext::new(&f.profile);

        let report = f
            .engine
            .run_workflow(&f.profile, &machine(), &mut context, id)
            .unwrap();
        let statuses: Vec<_> = report.steps.iter().map(|s| s.result.status).collect();
        assert_eq!(
            statuses,
            [
                ActionStatus::Succeeded,
                ActionStatus::Skipped,
                ActionStatus::Skipped,
                ActionStatus::Succeeded
            ]
        );
        assert_eq!(report.steps[3].result.message, "override SHOP");
        assert_eq!(report.status, ActionStatus::Succeeded);
        // The action's own configuration is unchanged.
        let log = f.profile.action(f.log).unwrap();
        assert_eq!(log.parameters.text("message"), Some("now on {project.key}"));
    }

    #[test]
    fn workflow_validation_reports_problems() {
        let mut f = fixture();
        let registry = registry();
        let mut workflow = Workflow::new(" ").step(f.log, OnFailure::Stop);
        workflow.steps[0].condition = StepCondition::PreviousSucceeded;
        workflow.steps[0].overrides =
            ActionParameters::new().with("message", ParameterValue::Integer(3));
        workflow = workflow.step(ActionInstanceId::new(), OnFailure::Stop);
        let issues = workflow.validate(&f.profile, &registry);
        assert_eq!(issues.len(), 4, "{issues:?}");

        let valid = Workflow::new("Start Work")
            .step(f.next, OnFailure::Stop)
            .step(f.log, OnFailure::Stop);
        assert_eq!(valid.validate(&f.profile, &registry), Vec::<String>::new());
        f.profile.workflows.push(valid);
    }

    #[test]
    fn invalid_stored_configuration_fails_gracefully() {
        let mut f = fixture();
        let broken = ActionInstance {
            id: ActionInstanceId::new(),
            name: "Broken".into(),
            action_type: echo_type(),
            parameters: ActionParameters::new(),
            description: String::new(),
            icon: None,
            label: None,
        };
        let id = broken.id;
        f.profile.actions.push(broken);
        let mut context = ActiveProjectContext::new(&f.profile);
        let result = f
            .engine
            .run_action(&f.profile, &machine(), &mut context, id)
            .unwrap();
        assert!(!result.is_success());
        // A stored instance without its required value needs configuration.
        assert_eq!(
            result.code.as_deref(),
            Some(crate::CONFIGURATION_INCOMPLETE)
        );
        assert_eq!(
            result.data.get("missing").map(String::as_str),
            Some("message")
        );
        assert!(result.message.contains("parameter `message` is required"));
    }

    #[test]
    fn rejects_foreign_project_context() {
        let f = fixture();
        let other = Profile::new("Other");
        let mut context = ActiveProjectContext::new(&other);
        assert!(matches!(
            f.engine
                .run_action(&f.profile, &machine(), &mut context, f.log),
            Err(EngineError::Context(_))
        ));
    }

    #[test]
    fn unresolved_references_never_reach_a_handler() {
        let mut f = fixture();
        let reference = crate::variables::VariableRef::parse("shared.team.greeting").unwrap();
        let instance = f
            .engine
            .registry()
            .create_instance(
                "Greet",
                echo_type(),
                &ActionParameters::new().with("message", ParameterValue::Reference(reference)),
            )
            .unwrap();
        let id = instance.id;
        f.profile.actions.push(instance);
        let mut context = ActiveProjectContext::new(&f.profile);
        let result = f
            .engine
            .run_action(&f.profile, &machine(), &mut context, id)
            .unwrap();
        // Without a variable store the variable does not exist.
        assert!(!result.is_success());
        assert_eq!(result.code.as_deref(), Some("reference-missing"));
        assert!(result.message.contains("parameter `message`"));
        assert!(result.message.contains("{{ shared.team.greeting }}"));
    }

    #[test]
    fn a_top_level_run_hands_over_its_declared_outputs() {
        use crate::graph::{ValueKind, WorkflowOutput};
        let mut f = fixture();
        let failing = f
            .engine
            .registry()
            .create_instance(
                "Fail",
                echo_type(),
                &ActionParameters::new().with("message", ParameterValue::Text("fail".into())),
            )
            .unwrap();
        let failing_id = failing.id;
        f.profile.actions.push(failing);
        let graph = |can_finish: &str, fail: bool| {
            let mut nodes = vec![
                serde_json::json!({"id": "start", "type": "trigger"}),
                serde_json::json!({"id": "out", "type": "output", "values": {
                    "canFinish": {"type": "template", "template": can_finish},
                    "details": {"type": "template", "template": "all checks pass"},
                }}),
            ];
            let mut edges = vec![serde_json::json!({"from": "start", "to": "out"})];
            if fail {
                nodes.push(serde_json::json!({
                    "id": "broken", "type": "action", "action": failing_id
                }));
                edges.push(serde_json::json!({"from": "out", "to": "broken"}));
            }
            serde_json::from_value(serde_json::json!({
                "version": 1, "nodes": nodes, "edges": edges
            }))
            .unwrap()
        };
        let mut run = |can_finish: &str, fail: bool| {
            let mut workflow = Workflow::new("Check");
            workflow.outputs = vec![
                WorkflowOutput::new("canFinish", ValueKind::Boolean),
                WorkflowOutput::new("details", ValueKind::Text),
            ];
            workflow.graph = Some(graph(can_finish, fail));
            let id = workflow.id;
            f.profile.workflows.push(workflow);
            let mut context = ActiveProjectContext::new(&f.profile);
            let report = f
                .engine
                .execute_workflow(
                    &f.profile,
                    &machine(),
                    &mut context,
                    id,
                    &CancellationToken::new(),
                    &|_| {},
                )
                .unwrap();
            declared_outputs(f.profile.workflow(id).unwrap(), &report)
        };
        let outputs = run("true", false);
        assert_eq!(outputs.get("canFinish").map(String::as_str), Some("true"));
        assert!(outputs.contains_key("details"));
        // A run that failed hands over nothing, even outputs it had set.
        assert!(run("false", true).is_empty());
        // Workflows without a graph have no outputs.
        let steps = Workflow::new("Steps").step(f.log, OnFailure::Stop);
        let report = GraphReport {
            workflow: steps.id,
            status: RunStatus::Succeeded,
            duration_ms: 0,
            nodes: Vec::new(),
            context_conflict: None,
            suspended: None,
        };
        assert!(declared_outputs(&steps, &report).is_empty());
    }
}
