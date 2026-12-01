//! Executes a validated workflow graph.
//!
//! # Semantics
//!
//! - **Scheduling.** A node starts as soon as all its incoming connections
//!   are resolved; nodes ready at the same time start in topological order
//!   (ties by node id). Several nodes run at once only after a Parallel
//!   node, at most [`ExecutionLimits::max_parallel`] at a time, each on its
//!   own thread. A node is recorded (report, event) when it finishes, and a
//!   branch moves on without waiting for its sibling branches; a Join waits
//!   for all of them. What a node sees — outputs of the nodes before it, its
//!   context and variables — depends only on the graph, not on timing.
//! - **Activation.** A node runs if its incoming connection was taken: an
//!   action took `out` or `error`, a condition `true` or `false`. Otherwise
//!   it is skipped, and so is everything only reachable through it. A Join
//!   waits until all incoming branches are resolved and runs if at least one
//!   of them was taken.
//! - **Failures.** A failed action continues through `error` when that is
//!   connected (the failure is handled), through `out` with
//!   `OnError::Continue`, and otherwise fails the workflow: nodes already
//!   running finish, nothing new starts.
//! - **Project context.** A run has its own project context, captured from
//!   the active project when it starts. It flows along the connections: a
//!   node sees the context of the node it follows, and an action that
//!   selects a project changes it for the nodes after it only. Parallel
//!   branches each carry their own copy. A Join continues with the context
//!   its branches agree on; branches that end on different projects fail
//!   the Join (`context-conflict`) instead of one silently winning. The run's
//!   final context is that of the nodes it ended with, under the same rule;
//!   when they disagree the run keeps its initial project and reports the
//!   conflict. Whether the final context becomes the application's active
//!   project is decided by the caller (see `Workflow::project_scope`).
//! - **Deadlines.** Actions are synchronous and cannot be interrupted. An
//!   action that exceeds its timeout is reported as failed and its effects
//!   are discarded.
//! - **Cancellation** is checked before every node and attempt and
//!   interrupts delays and retry waits. Running actions finish.
//! - **Sub-workflows.** A Call node runs another workflow with its inputs
//!   (converted to their declared kinds) and the node's project context,
//!   under a token that is cancelled with the run or at the node's timeout.
//!   The callee's declared outputs, set by its Output nodes, become the
//!   node's outputs; its project context continues after the node, like a
//!   Loop's. Its own nodes are not reported, only the Call node.
//! - **Variables** flow along the connections like the project context:
//!   a node reads (as `steps.vars.output.<key>`) the values set on its
//!   path, starting from the initial values. A Join merges them by the same
//!   rule; branches that set a variable to different values fail it
//!   (`variable-conflict`). Variables belong to the run alone.
//! - **References** other than node outputs (`shared.…`, `system.…`,
//!   `workflow.…`) are resolved through the run's [`RunServices`] in the
//!   node's own context: the run's project as it is at that node (never the
//!   application's active project, which may differ), the running workflow
//!   and the run. A whole-value reference keeps its native type. Mappings
//!   are resolved once per node, before its first attempt; retries reuse
//!   the values. A reference without a value fails the node with a
//!   `reference-*` code; messages name the reference, never a value. A
//!   sensitive value may only flow into outputs, variables and inputs that
//!   are marked sensitive.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use deckpilot_device::DeviceId;

use super::interactive::{
    Answer, AnswerSpec, ChoiceOption, Interaction, InteractionKind, PendingItem, RunSnapshot,
    SNAPSHOT_VERSION,
};
use super::mapping::{
    MappingError, Outputs, Resolved, Sources, convert, lookup, output_line_break, resolve_text,
    resolve_value, variable_line_break,
};
use super::{Mapping, NodeId, NodeKind, OnError, Port, Predicate, WorkflowGraph};
use crate::resolution::Redactor;
use crate::variables::{
    ProjectSource, ReferenceError, ReferenceProblem, ResolutionContext, ResolutionPhase,
    VariableResolver,
};
use crate::{
    ActionInstance, ActionParameters, ActionRegistry, ActionResult, ActiveProjectContext,
    EngineError, ExecutionId, ParameterKind, ParameterValue, Profile, WorkflowId,
};

pub use crate::cancel::{CancelReason, CancellationToken};

/// What a run resolves references with, handed to it explicitly. The
/// default has no resolver: `shared.`, `system.` and `workflow.`
/// references are then unavailable (`reference-unavailable`), while node
/// outputs resolve as always.
#[derive(Clone, Copy, Default)]
pub struct RunServices<'a> {
    pub variables: Option<&'a dyn VariableResolver>,
    /// The same resolver for a reader that may not see this computer's
    /// folder paths: the mappings into the parameters of a plugin action
    /// without `resources:paths` resolve through it
    /// ([`crate::ActionRegistry::reads_paths`]). `None`: such mappings
    /// resolve nothing (`reference-unavailable`).
    pub variables_without_paths: Option<&'a dyn VariableResolver>,
    /// The device whose control started the run.
    pub device: Option<&'a DeviceId>,
    /// The run, shared by the sub-workflows it calls.
    pub execution: Option<ExecutionId>,
}

impl std::fmt::Debug for RunServices<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunServices")
            .field("variables", &self.variables.is_some())
            .field("device", &self.device)
            .field("execution", &self.execution)
            .finish()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ExecutionLimits {
    /// Nodes that run at the same time (after a Parallel node).
    pub max_parallel: usize,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self { max_parallel: 4 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NodeStatus {
    Succeeded,
    /// Failed; see the report's error. Handled if the error port was taken.
    Failed,
    /// Not run: its branch was not taken, or the workflow ended before it.
    Skipped,
    Cancelled,
}

/// A failure, safe to show and to store: no secrets, no raw output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepError {
    /// Stable: `action.failed`, `timeout`, `cancelled`, `mapping`,
    /// `context-conflict`, `variable-conflict`, `unavailable`,
    /// `loop.failed`, `subworkflow.failed`.
    pub code: String,
    pub message: String,
    pub retryable: bool,
    /// For `action.failed`: the action's own error code, e.g.
    /// `exit-nonzero` (see [`ActionResult::code`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_code: Option<String>,
}

impl StepError {
    fn new(code: &str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            retryable,
            action_code: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeReport {
    pub node: NodeId,
    pub status: NodeStatus,
    /// Attempts made (actions; 0 for nodes that did not run).
    pub attempts: u32,
    /// Milliseconds after the start of the run.
    pub started_ms: u64,
    pub duration_ms: u64,
    /// The action's message, or what the node did.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// Structured outputs, available to later nodes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub output: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<StepError>,
    /// For actions: the instance that ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<crate::ActionInstanceId>,
    /// For Call nodes the workflow that ran, for Output nodes the workflow
    /// they belong to: the workflow whose declared outputs `output` holds.
    /// For Set variable nodes, the workflow whose variables it set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowId>,
    /// A Set variable node: `output` holds the variables it set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sets_variables: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunStatus {
    Succeeded,
    Failed,
    Cancelled,
    /// Paused at interactive nodes ([`super::interactive`]): the report's
    /// [`GraphReport::suspended`] holds what is needed to continue.
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphReport {
    pub workflow: WorkflowId,
    pub status: RunStatus,
    pub duration_ms: u64,
    /// Every node, in the order it was resolved.
    pub nodes: Vec<NodeReport>,
    /// Set when the branches the run ended with selected different
    /// projects; the run's context then stays at its initial project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_conflict: Option<String>,
    /// A run that is [`RunStatus::Waiting`]: everything it resolved, to
    /// resume it. Never serialized with the report: it holds answers and
    /// outputs that reports leave out; the caller stores it separately.
    #[serde(skip)]
    pub suspended: Option<Box<RunSnapshot>>,
}

impl GraphReport {
    pub fn node(&self, id: &NodeId) -> Option<&NodeReport> {
        self.nodes.iter().find(|n| &n.node == id)
    }
}

/// Progress of a run, for visualization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ExecutionEvent {
    NodeStarted {
        node: NodeId,
    },
    Retrying {
        node: NodeId,
        attempt: u32,
        wait_ms: u64,
    },
    NodeFinished {
        report: NodeReport,
    },
    /// A running action reported progress.
    NodeProgress {
        node: NodeId,
        progress: crate::Progress,
    },
}

/// Runs one action instance with the given parameter overrides against a
/// context. Effects are applied to that context.
/// Runs one attempt of an action node: the instance, its overrides plus
/// mapped values, the node's context, the attempt's control and the
/// outputs of the nodes that ran before it (for `steps.` references in the
/// instance's own parameters).
pub(crate) type RunAction<'a> = dyn Fn(
        &ActionInstance,
        &ActionParameters,
        &mut ActiveProjectContext,
        &crate::ExecutionControl<'_>,
        &Outputs,
    ) -> Result<ActionResult, EngineError>
    + Sync
    + 'a;

/// How a nested workflow run (Loop, Call) ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NestedRun {
    pub status: RunStatus,
    /// The callee's declared outputs, when it succeeded.
    pub outputs: BTreeMap<String, String>,
    /// The first failure, `node: message`, when it failed.
    pub failure: Option<String>,
}

/// Runs a nested workflow with inputs, a context it changes and the token
/// that cancels it.
pub(crate) type RunNested<'a> = dyn Fn(
        WorkflowId,
        &BTreeMap<String, String>,
        &mut ActiveProjectContext,
        &CancellationToken,
    ) -> Result<NestedRun, EngineError>
    + Sync
    + 'a;

pub(crate) struct Executor<'a> {
    pub workflow: WorkflowId,
    pub graph: &'a WorkflowGraph,
    pub profile: &'a Profile,
    pub registry: &'a ActionRegistry,
    pub run_action: &'a RunAction<'a>,
    pub run_nested: &'a RunNested<'a>,
    /// The run's inputs: the outputs of its start node.
    pub inputs: &'a BTreeMap<String, String>,
    pub on_event: &'a (dyn Fn(ExecutionEvent) + Sync),
    pub cancel: &'a CancellationToken,
    pub limits: ExecutionLimits,
    /// Resolves references other than node outputs.
    pub services: RunServices<'a>,
    /// How the run is going, for actions that report on it.
    pub summary: std::sync::Mutex<crate::RunSummary>,
    pub started: Instant,
    /// Continue a paused run from its snapshot, with the answers that
    /// arrived since. `None`: a new run.
    pub resume: Option<Resume<'a>>,
}

/// What a paused run continues with.
#[derive(Clone, Copy)]
pub(crate) struct Resume<'a> {
    pub snapshot: &'a RunSnapshot,
    pub answers: &'a BTreeMap<NodeId, Answer>,
}

/// What a run has resolved so far.
struct RunState {
    start: Instant,
    initial: ActiveProjectContext,
    /// Resolved nodes and the output ports they took.
    taken: BTreeMap<NodeId, BTreeSet<Port>>,
    /// The context each node that ran passes on.
    contexts: BTreeMap<NodeId, Carried>,
    /// The variables each node that ran passes on.
    variables: BTreeMap<NodeId, Variables>,
    /// The variables when the run starts: their initial values.
    initial_variables: Variables,
    outputs: Outputs,
    reports: Vec<NodeReport>,
    failed: bool,
    stopped: bool,
    /// Interactive nodes the run waits at.
    waiting: BTreeMap<NodeId, Interaction>,
}

/// A context passed along a connection, with the nodes that changed it
/// (`None`: the run's initial context).
pub(crate) type Carried = (Option<ActiveProjectContext>, Vec<NodeId>);

/// The variables passed along a connection: per key the value (if any) and
/// the nodes that set it, in order.
pub(crate) type Variables = BTreeMap<String, (Option<String>, Vec<NodeId>)>;

/// What a node did: its report and the output ports it took.
struct Outcome {
    report: NodeReport,
    ports: Vec<Port>,
    /// The node failed and nothing handles it.
    fails_workflow: bool,
    stops_workflow: bool,
    /// Context after the node, when the node can change it.
    context: Option<ActiveProjectContext>,
    /// Variables the node set.
    variables: BTreeMap<String, String>,
}

impl Executor<'_> {
    #[allow(clippy::too_many_lines)] // One arm per kind of node or answer.
    pub fn run(&self, context: &mut ActiveProjectContext) -> Result<GraphReport, EngineError> {
        let order: Vec<NodeId> = self
            .graph
            .topological_order()
            .ok_or_else(|| EngineError::InvalidWorkflow("the workflow contains a cycle".into()))?
            .into_iter()
            .cloned()
            .collect();
        let mut state = match self.resume {
            None => RunState {
                start: Instant::now(),
                initial: context.clone(),
                taken: BTreeMap::new(),
                contexts: BTreeMap::new(),
                variables: BTreeMap::new(),
                initial_variables: self.initial_variables(),
                outputs: Outputs::new(),
                reports: Vec::new(),
                failed: false,
                stopped: false,
                waiting: BTreeMap::new(),
            },
            Some(resume) => Self::restore(resume.snapshot)?,
        };
        let start = state.start;
        self.schedule(&order, &mut state);

        if !state.waiting.is_empty() {
            // Paused: nothing failed, stopped or was cancelled (those skip
            // the waiting nodes), and nothing else can run.
            let snapshot = RunSnapshot {
                version: SNAPSHOT_VERSION,
                elapsed_ms: ms(start),
                initial: state.initial.clone(),
                taken: state.taken,
                contexts: state.contexts,
                variables: state.variables,
                initial_variables: state.initial_variables,
                outputs: state.outputs,
                reports: state.reports.clone(),
                waiting: state.waiting,
                // The caller, which knows what the run started with, puts
                // it in ([`CapturedContext`](super::interactive::CapturedContext)).
                captured: None,
                revision: None,
                business_state: None,
                checkpoints: Vec::new(),
                in_flight: None,
                test: None,
            };
            return Ok(GraphReport {
                workflow: self.workflow,
                status: RunStatus::Waiting,
                duration_ms: ms(start),
                nodes: state.reports,
                context_conflict: None,
                suspended: Some(Box::new(snapshot)),
            });
        }

        let status = if self.cancel.is_cancelled()
            && state
                .reports
                .iter()
                .any(|r| r.status == NodeStatus::Cancelled)
        {
            RunStatus::Cancelled
        } else if state.failed {
            RunStatus::Failed
        } else {
            RunStatus::Succeeded
        };
        let context_conflict = match self.final_context(&state.taken, &state.contexts) {
            Ok((Some(last), _)) => {
                *context = last;
                None
            }
            Ok((None, _)) => None,
            Err(message) => Some(message),
        };
        Ok(GraphReport {
            workflow: self.workflow,
            status,
            duration_ms: ms(start),
            nodes: state.reports,
            context_conflict,
            suspended: None,
        })
    }

    /// The state of a paused run. Its clock continues from the time it was
    /// active before it paused; the pause itself does not count.
    fn restore(snapshot: &RunSnapshot) -> Result<RunState, EngineError> {
        if snapshot.version > SNAPSHOT_VERSION {
            return Err(EngineError::InvalidWorkflow(
                "the paused run was stored by a newer DeckPilot".into(),
            ));
        }
        let now = Instant::now();
        let start = now
            .checked_sub(Duration::from_millis(snapshot.elapsed_ms))
            .unwrap_or(now);
        Ok(RunState {
            start,
            initial: snapshot.initial.clone(),
            taken: snapshot.taken.clone(),
            contexts: snapshot.contexts.clone(),
            variables: snapshot.variables.clone(),
            initial_variables: snapshot.initial_variables.clone(),
            outputs: snapshot.outputs.clone(),
            reports: snapshot.reports.clone(),
            failed: false,
            stopped: false,
            waiting: snapshot.waiting.clone(),
        })
    }

    /// The answer that arrived for a node the run waits at.
    fn answer(&self, id: &NodeId) -> Option<&Answer> {
        self.resume.and_then(|resume| resume.answers.get(id))
    }

    /// Runs the graph: starts every node as soon as its incoming connections
    /// are resolved — on its own thread when other nodes run or may run
    /// alongside it, at most `max_parallel` at a time — and records each node
    /// when it finishes.
    #[allow(clippy::too_many_lines)] // One arm per kind of node or answer.
    fn schedule(&self, order: &[NodeId], state: &mut RunState) {
        std::thread::scope(|scope| {
            let (done, results) = std::sync::mpsc::channel::<Outcome>();
            // Nodes running on their own thread, with what they received.
            let mut running: BTreeMap<NodeId, (Carried, Variables)> = BTreeMap::new();
            loop {
                let ready: Vec<NodeId> = order
                    .iter()
                    .filter(|id| !state.taken.contains_key(*id) && !running.contains_key(*id))
                    // A node the run waits at is ready again once an
                    // answer that fits arrived.
                    .filter(|id| {
                        state.waiting.get(*id).is_none_or(|interaction| {
                            self.answer(id)
                                .is_some_and(|answer| interaction.accept(answer).is_ok())
                        })
                    })
                    .filter(|id| {
                        self.graph
                            .incoming(id)
                            .all(|e| state.taken.contains_key(&e.from))
                    })
                    .cloned()
                    .collect();
                let mut progressed = false;
                for id in &ready {
                    let Some(prepared) = self.prepare(id, state) else {
                        progressed = true;
                        continue;
                    };
                    let (input, outputs, carried, variables) = prepared;
                    if self
                        .graph
                        .node(id)
                        .is_some_and(|node| node.kind.is_interactive())
                    {
                        // Interactive nodes never take a thread: they ask,
                        // or apply the answer that arrived.
                        if let Some(outcome) = self.interactive(id, &input, &outputs, state) {
                            self.record(outcome, Some(carried), Some(variables), state);
                        }
                        progressed = true;
                        continue;
                    }
                    if running.is_empty() && ready.len() == 1 {
                        // Nothing can run alongside it: no thread needed.
                        let outcome = self.node(id, &input, &outputs, state.start);
                        self.record(outcome, Some(carried), Some(variables), state);
                        progressed = true;
                    } else if running.len() < self.limits.max_parallel.max(1) {
                        let (done, node, start) = (done.clone(), id.clone(), state.start);
                        scope.spawn(move || {
                            let outcome =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    self.node(&node, &input, &outputs, start)
                                }))
                                .unwrap_or_else(|_| {
                                    // A panicking node fails, and the run
                                    // records it instead of waiting forever.
                                    let mut report = idle(&node, NodeStatus::Failed, ms(start));
                                    report.error = Some(StepError::new(
                                        "action.failed",
                                        "the node stopped unexpectedly",
                                        false,
                                    ));
                                    let mut outcome = finished(report, vec![]);
                                    outcome.fails_workflow = true;
                                    outcome
                                });
                            let _ = done.send(outcome);
                        });
                        running.insert(id.clone(), (carried, variables));
                    }
                    // Otherwise it starts when a running node finishes.
                }
                if progressed {
                    continue;
                }
                if running.is_empty() {
                    if !state.waiting.is_empty()
                        && (state.failed || state.stopped || self.cancel.is_cancelled())
                    {
                        // The run ends without the answers: what it waited
                        // for is not asked anymore, and what follows is
                        // skipped like any branch not taken.
                        self.abandon_waiting(state);
                        continue;
                    }
                    break;
                }
                let Ok(outcome) = results.recv() else {
                    break;
                };
                let received = running.remove(&outcome.report.node);
                let (carried, variables) =
                    received.map_or((None, None), |(c, v)| (Some(c), Some(v)));
                self.record(outcome, carried, variables, state);
            }
        });
    }

    /// An interactive node whose incoming connections are resolved: with an
    /// answer, the outcome it gives; otherwise the node is recorded as
    /// waiting (`None`), with its texts resolved now.
    fn interactive(
        &self,
        id: &NodeId,
        context: &ActiveProjectContext,
        outputs: &Outputs,
        state: &mut RunState,
    ) -> Option<Outcome> {
        let started_ms = ms(state.start);
        if let (Some(answer), Some(interaction)) = (self.answer(id), state.waiting.get(id)) {
            let outcome = match interaction.accept(answer) {
                Ok(accepted) => {
                    let mut report = done(id, started_ms, &accepted.message);
                    report.output = accepted.outputs;
                    finished(report, vec![accepted.port])
                }
                // The caller checks answers before it resumes; one that
                // still does not fit keeps the node waiting.
                Err(_) => return None,
            };
            state.waiting.remove(id);
            (self.on_event)(ExecutionEvent::NodeStarted { node: id.clone() });
            return Some(outcome);
        }
        if state.waiting.contains_key(id) {
            return None;
        }
        let node = self.graph.node(id)?;
        let resolution = self.resolution_context(context);
        let sources = self.sources(outputs, &resolution);
        match self.ask(node, context, outputs, &sources) {
            Ok(interaction) => {
                state.waiting.insert(id.clone(), interaction);
                None
            }
            Err(error) => {
                (self.on_event)(ExecutionEvent::NodeStarted { node: id.clone() });
                let mut report = idle(id, NodeStatus::Failed, started_ms);
                report.error = Some(StepError::new(error.code(), error.message(), false));
                let mut outcome = finished(report, vec![]);
                outcome.fails_workflow = true;
                Some(outcome)
            }
        }
    }

    /// What an interactive node asks, with its texts resolved in the node's
    /// context: placeholders filled, conditional items decided, project
    /// options read from the profile.
    #[allow(clippy::too_many_lines)] // One arm per kind of node or answer.
    fn ask(
        &self,
        node: &super::Node,
        context: &ActiveProjectContext,
        outputs: &Outputs,
        sources: &Sources<'_>,
    ) -> Result<Interaction, MappingError> {
        let text = |template: &str| -> Result<String, MappingError> {
            if !template.contains("{{") {
                return Ok(template.to_owned());
            }
            let mapping = Mapping::Template {
                template: template.to_owned(),
            };
            let (text, sensitive) = resolve_text(&mapping, sources)?;
            if sensitive {
                // Shown to the user and kept while the run waits.
                return Err(MappingError::Text(
                    "a sensitive value cannot be shown in a question or checklist".into(),
                ));
            }
            Ok(text)
        };
        let kind = match &node.kind {
            NodeKind::Question(question) => {
                let answer = match &question.answer {
                    AnswerSpec::Choice {
                        options,
                        from_projects,
                        multiple,
                        min,
                        max,
                        branch,
                    } => {
                        let options = if *from_projects && !self.profile.projects.is_empty() {
                            self.profile
                                .projects
                                .iter()
                                .take(super::interactive::MAX_OPTIONS)
                                .map(|p| ChoiceOption {
                                    key: p.key.to_string(),
                                    label: p.name.clone(),
                                })
                                .collect()
                        } else {
                            options
                                .iter()
                                .map(|o| {
                                    Ok(ChoiceOption {
                                        key: o.key.clone(),
                                        label: text(&o.label)?,
                                    })
                                })
                                .collect::<Result<Vec<_>, MappingError>>()?
                        };
                        AnswerSpec::Choice {
                            options,
                            from_projects: *from_projects,
                            multiple: *multiple,
                            min: *min,
                            max: *max,
                            branch: *branch,
                        }
                    }
                    other => other.clone(),
                };
                InteractionKind::Question {
                    prompt: text(&question.prompt)?,
                    description: text(&question.description)?,
                    answer,
                    optional: !question.required,
                    default: None,
                }
            }
            NodeKind::Checklist(checklist) => {
                let mut items = Vec::new();
                for item in &checklist.items {
                    let shown = item
                        .condition
                        .as_ref()
                        .is_none_or(|predicate| self.evaluate(predicate, context, outputs));
                    if shown {
                        items.push(PendingItem {
                            key: item.key.clone(),
                            label: text(&item.label)?,
                            required: !item.optional,
                            checked: false,
                        });
                    }
                }
                InteractionKind::Checklist {
                    title: text(&checklist.title)?,
                    items,
                    completion: checklist.completion,
                    auto_continue: checklist.auto_continue,
                }
            }
            NodeKind::Wait {
                minutes: Some(minutes),
            } => InteractionKind::Wait {
                minutes: *minutes,
                due_at: None,
            },
            NodeKind::Wait { minutes: None } => InteractionKind::WaitForUser {
                prompt: String::new(),
            },
            _ => return Err(MappingError::Text("this node does not wait".into())),
        };
        Ok(Interaction {
            node: node.id.clone(),
            label: node.label.clone(),
            kind,
        })
    }

    /// The run failed, stopped or was cancelled while it waited: the nodes
    /// it waited at are skipped (cancelled after a cancellation).
    fn abandon_waiting(&self, state: &mut RunState) {
        let status = if self.cancel.is_cancelled() {
            NodeStatus::Cancelled
        } else {
            NodeStatus::Skipped
        };
        for (id, _) in std::mem::take(&mut state.waiting) {
            let report = idle(&id, status, ms(state.start));
            (self.on_event)(ExecutionEvent::NodeFinished {
                report: report.clone(),
            });
            state.reports.push(report);
            state.taken.insert(id, BTreeSet::new());
        }
    }

    /// Prepares a node whose incoming connections are resolved. A node that
    /// does not run — its branch was not taken, the run failed, stopped or
    /// was cancelled — or whose branches conflict is recorded at once
    /// (`None`). Otherwise: its context, what it reads (earlier outputs and
    /// the variables on its path as the outputs of `vars`), and what it
    /// received, for recording it.
    fn prepare(
        &self,
        id: &NodeId,
        state: &mut RunState,
    ) -> Option<(ActiveProjectContext, Outputs, Carried, Variables)> {
        let activated = self.activated(id, &state.taken);
        if !activated || state.failed || state.stopped || self.cancel.is_cancelled() {
            // After a cancellation nothing else runs: everything left is
            // reported as cancelled, not as a branch not taken.
            let status = if self.cancel.is_cancelled() {
                NodeStatus::Cancelled
            } else {
                NodeStatus::Skipped
            };
            let report = idle(id, status, ms(state.start));
            (self.on_event)(ExecutionEvent::NodeFinished {
                report: report.clone(),
            });
            state.reports.push(report);
            state.taken.insert(id.clone(), BTreeSet::new());
            return None;
        }
        let input = self
            .input_context(id, &state.taken, &state.contexts)
            .map_err(|message| ("context-conflict", message))
            .and_then(|context| {
                self.input_variables(id, state)
                    .map(|variables| (context, variables))
                    .map_err(|message| ("variable-conflict", message))
            });
        let (carried, variables) = match input {
            Ok(input) => input,
            Err((code, message)) => {
                (self.on_event)(ExecutionEvent::NodeStarted { node: id.clone() });
                let mut report = idle(id, NodeStatus::Failed, ms(state.start));
                report.error = Some(StepError::new(code, message, false));
                let mut outcome = finished(report, vec![]);
                outcome.fails_workflow = true;
                self.record(outcome, None, None, state);
                return None;
            }
        };
        let mut outputs = state.outputs.clone();
        if !state.initial_variables.is_empty()
            && let Ok(node) = NodeId::new(super::VARIABLES_NODE)
        {
            outputs.insert(
                node,
                variables
                    .iter()
                    .filter_map(|(key, (value, _))| Some((key.clone(), value.clone()?)))
                    .collect(),
            );
        }
        let context = carried.0.clone().unwrap_or_else(|| state.initial.clone());
        Some((context, outputs, carried, variables))
    }

    /// The variables when the run starts: every declared variable, with its
    /// initial value converted to its kind (validation checked it).
    fn initial_variables(&self) -> Variables {
        self.profile
            .workflow(self.workflow)
            .map(|w| w.variables.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|variable| {
                let value = variable
                    .initial
                    .as_ref()
                    .and_then(|text| convert(variable.kind, text, self.profile).ok());
                (variable.key.clone(), (value, Vec::new()))
            })
            .collect()
    }

    /// The variables a node starts with: those of the node it follows, or
    /// for a Join the merge of its taken branches, by the rule for project
    /// contexts: per variable, branches that set it since they split must
    /// end with the same value; otherwise the Join fails.
    fn input_variables(&self, id: &NodeId, state: &RunState) -> Result<Variables, String> {
        let incoming: Vec<&Variables> = self
            .graph
            .incoming(id)
            .filter(|edge| {
                state
                    .taken
                    .get(&edge.from)
                    .is_some_and(|ports| ports.contains(&edge.port))
            })
            .filter_map(|edge| state.variables.get(&edge.from))
            .collect();
        let Some(first) = incoming.first() else {
            return Ok(state.initial_variables.clone());
        };
        let mut merged = Variables::new();
        for key in first.keys() {
            let branches: Vec<&(Option<String>, Vec<NodeId>)> =
                incoming.iter().filter_map(|vars| vars.get(key)).collect();
            let Some(base) = branches.first() else {
                continue;
            };
            let shared = branches
                .iter()
                .skip(1)
                .fold(base.1.len(), |len, (_, writers)| {
                    base.1[..len]
                        .iter()
                        .zip(writers)
                        .take_while(|(a, b)| a == b)
                        .count()
                });
            let diverged: Vec<&&(Option<String>, Vec<NodeId>)> = branches
                .iter()
                .filter(|(_, writers)| writers.len() > shared)
                .collect();
            let Some(winner) = diverged.first() else {
                merged.insert(key.clone(), (*base).clone());
                continue;
            };
            if !diverged.iter().all(|(value, _)| value == &winner.0) {
                return Err(format!(
                    "branches set the variable `{key}` to different values; a Join continues only when they agree"
                ));
            }
            let mut writers = winner.1.clone();
            for (_, other) in diverged.iter().skip(1) {
                for writer in &other[shared..] {
                    if !writers.contains(writer) {
                        writers.push(writer.clone());
                    }
                }
            }
            merged.insert(key.clone(), (winner.0.clone(), writers));
        }
        Ok(merged)
    }

    /// Records what a node did: the context it passes on (what it received
    /// plus its own change), its outputs, the ports it took and its report.
    fn record(
        &self,
        mut outcome: Outcome,
        received: Option<Carried>,
        variables: Option<Variables>,
        state: &mut RunState,
    ) {
        state.failed |= outcome.fails_workflow;
        state.stopped |= outcome.stops_workflow;
        let id = outcome.report.node.clone();
        if matches!(
            outcome.report.status,
            NodeStatus::Succeeded | NodeStatus::Failed
        ) {
            let mut passed = variables.unwrap_or_else(|| state.initial_variables.clone());
            for (key, value) in std::mem::take(&mut outcome.variables) {
                let entry = passed.entry(key).or_default();
                entry.0 = Some(value);
                entry.1.push(id.clone());
            }
            state.variables.insert(id.clone(), passed);
            let (input, mut changes) = received.unwrap_or((None, Vec::new()));
            let input = input.unwrap_or_else(|| state.initial.clone());
            let passed = match outcome.context.take() {
                Some(after) if after != input => {
                    changes.push(id.clone());
                    after
                }
                _ => input,
            };
            state.contexts.insert(id.clone(), (Some(passed), changes));
        }
        if outcome.report.status == NodeStatus::Succeeded {
            state
                .outputs
                .insert(id.clone(), outcome.report.output.clone());
        }
        // The summary counts actions and sub-workflows: what a user thinks
        // of as steps.
        let is_action = self
            .graph
            .node(&id)
            .is_some_and(|n| matches!(n.kind, NodeKind::Action { .. } | NodeKind::Call { .. }));
        if is_action {
            let mut summary = self
                .summary
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match outcome.report.status {
                NodeStatus::Succeeded => summary.succeeded += 1,
                NodeStatus::Failed => {
                    summary.failed += 1;
                    summary.failed_nodes.push(id.as_str().to_owned());
                }
                NodeStatus::Skipped => summary.skipped += 1,
                NodeStatus::Cancelled => summary.cancelled += 1,
            }
        }
        (self.on_event)(ExecutionEvent::NodeFinished {
            report: outcome.report.clone(),
        });
        state.taken.insert(id, outcome.ports.into_iter().collect());
        state.reports.push(outcome.report);
    }

    /// The context a node starts with: that of the node it follows, or for a
    /// Join, the merge of its taken branches (see [`Executor::merge`]).
    fn input_context(
        &self,
        id: &NodeId,
        taken: &BTreeMap<NodeId, BTreeSet<Port>>,
        contexts: &BTreeMap<NodeId, Carried>,
    ) -> Result<Carried, String> {
        let incoming: Vec<&Carried> = self
            .graph
            .incoming(id)
            .filter(|edge| {
                taken
                    .get(&edge.from)
                    .is_some_and(|ports| ports.contains(&edge.port))
            })
            .filter_map(|edge| contexts.get(&edge.from))
            .collect();
        self.merge(&incoming)
    }

    /// The context of the nodes the run ended with: nodes that ran and whose
    /// taken connections lead to no node that ran.
    fn final_context(
        &self,
        taken: &BTreeMap<NodeId, BTreeSet<Port>>,
        contexts: &BTreeMap<NodeId, Carried>,
    ) -> Result<Carried, String> {
        let ends: Vec<&Carried> = contexts
            .iter()
            .filter(|(id, _)| {
                !self.graph.outgoing(id).any(|edge| {
                    taken
                        .get(*id)
                        .is_some_and(|ports| ports.contains(&edge.port))
                        && contexts.contains_key(&edge.to)
                })
            })
            .map(|(_, carried)| carried)
            .collect();
        self.merge(&ends)
    }

    /// Merges the contexts of branches. Each context carries the nodes that
    /// changed it; the changes all branches share happened before they
    /// split. A branch without changes of its own carries that shared
    /// context and agrees with any other branch. Branches with changes of
    /// their own must end on the same project; otherwise the merge fails.
    fn merge(&self, branches: &[&Carried]) -> Result<Carried, String> {
        let Some(first) = branches.first() else {
            return Ok((None, Vec::new()));
        };
        let shared = branches
            .iter()
            .skip(1)
            .fold(first.1.len(), |len, (_, changes)| {
                first.1[..len]
                    .iter()
                    .zip(changes)
                    .take_while(|(a, b)| a == b)
                    .count()
            });
        let diverged: Vec<&&Carried> = branches
            .iter()
            .filter(|(_, changes)| changes.len() > shared)
            .collect();
        let Some(winner) = diverged.first() else {
            return Ok((*first).clone());
        };
        if diverged.iter().all(|(context, _)| context == &winner.0) {
            // Keep every change, in a fixed order, so later merges see them.
            let mut merged = winner.1.clone();
            for (_, other) in diverged.iter().skip(1) {
                for id in &other[shared..] {
                    if !merged.contains(id) {
                        merged.push(id.clone());
                    }
                }
            }
            return Ok((winner.0.clone(), merged));
        }
        let mut keys: Vec<String> = diverged
            .iter()
            .map(|(context, _)| {
                context
                    .as_ref()
                    .and_then(|c| c.project(self.profile).ok().flatten())
                    .map_or_else(|| "no project".to_owned(), |p| p.key.to_string())
            })
            .collect();
        keys.sort();
        keys.dedup();
        Err(format!(
            "branches selected different projects ({}); a Join continues only when they agree",
            keys.join(", ")
        ))
    }

    fn activated(&self, id: &NodeId, taken: &BTreeMap<NodeId, BTreeSet<Port>>) -> bool {
        let node = self.graph.node(id);
        if matches!(node.map(|n| &n.kind), Some(NodeKind::Trigger)) {
            return true;
        }
        self.graph.incoming(id).any(|edge| {
            taken
                .get(&edge.from)
                .is_some_and(|ports| ports.contains(&edge.port))
        })
    }

    #[allow(clippy::too_many_lines)] // One arm per kind of node.
    fn node(
        &self,
        id: &NodeId,
        context: &ActiveProjectContext,
        outputs: &Outputs,
        start: Instant,
    ) -> Outcome {
        (self.on_event)(ExecutionEvent::NodeStarted { node: id.clone() });
        let begun = Instant::now();
        let started_ms = ms(start);
        let Some(node) = self.graph.node(id) else {
            return finished(idle(id, NodeStatus::Skipped, started_ms), vec![]);
        };
        let resolution = self.resolution_context(context);
        let mut outcome = match &node.kind {
            NodeKind::Trigger => {
                let mut report = done(id, started_ms, "");
                report.output.clone_from(self.inputs);
                finished(report, vec![Port::Out])
            }
            NodeKind::Parallel | NodeKind::Join => {
                finished(done(id, started_ms, ""), vec![Port::Out])
            }
            NodeKind::Stop { outcome, message } => {
                let mut stopped = finished(done(id, started_ms, "workflow stopped"), vec![]);
                stopped.stops_workflow = true;
                if *outcome == super::StopOutcome::Failed {
                    let mut report = idle(id, NodeStatus::Failed, started_ms);
                    report.error = Some(StepError::new(
                        "stopped",
                        if message.is_empty() {
                            "the workflow ended as failed"
                        } else {
                            message
                        },
                        false,
                    ));
                    stopped = finished(report, vec![]);
                    stopped.fails_workflow = true;
                }
                stopped
            }
            // Handled before a node is started (`Executor::interactive`).
            NodeKind::Question(_)
            | NodeKind::Checklist(_)
            | NodeKind::Wait { .. }
            | NodeKind::DynamicChoice(_)
            | NodeKind::WaitEvent { .. } => {
                finished(idle(id, NodeStatus::Skipped, started_ms), vec![])
            }
            NodeKind::Command(_) | NodeKind::BuildUrl(_) | NodeKind::Transition { .. } => {
                let mut report = idle(id, NodeStatus::Failed, started_ms);
                report.error = Some(StepError::new(
                    "unsupported",
                    "this kind of node cannot run yet",
                    false,
                ));
                let mut outcome = finished(report, vec![]);
                outcome.fails_workflow = true;
                outcome
            }
            NodeKind::Delay { ms: wait } => {
                if self.cancel.wait(Duration::from_millis(u64::from(*wait))) {
                    finished(
                        done(id, started_ms, &format!("waited {wait} ms")),
                        vec![Port::Out],
                    )
                } else {
                    finished(idle(id, NodeStatus::Cancelled, started_ms), vec![])
                }
            }
            NodeKind::Condition { predicate } => {
                let met = self.evaluate(predicate, context, outputs);
                let port = if met { Port::True } else { Port::False };
                finished(
                    done(
                        id,
                        started_ms,
                        if met {
                            "condition met"
                        } else {
                            "condition not met"
                        },
                    ),
                    vec![port],
                )
            }
            NodeKind::Loop { workflow, times } => {
                self.run_loop(id, *workflow, *times, context, started_ms)
            }
            NodeKind::Call {
                workflow,
                inputs,
                policy,
            } => self.run_call(
                id,
                *workflow,
                inputs,
                *policy,
                context,
                &self.sources(outputs, &resolution),
                started_ms,
            ),
            NodeKind::Output { values } => {
                self.set_outputs(id, values, &self.sources(outputs, &resolution), started_ms)
            }
            NodeKind::SetVariable { values } => {
                self.set_variables(id, values, &self.sources(outputs, &resolution), started_ms)
            }
            NodeKind::Action { .. } => self.run_action_kind(
                id,
                &node.kind,
                context,
                &self.sources(outputs, &resolution),
                started_ms,
            ),
        };
        outcome.report.duration_ms = u64::try_from(begun.elapsed().as_millis()).unwrap_or(u64::MAX);
        outcome
    }

    /// An action node: the saved instance it runs.
    fn run_action_kind(
        &self,
        id: &NodeId,
        kind: &NodeKind,
        context: &ActiveProjectContext,
        sources: &Sources<'_>,
        started_ms: u64,
    ) -> Outcome {
        match kind {
            NodeKind::Action {
                action,
                overrides,
                mappings,
                policy,
                ..
            } => {
                let Some(instance) = self.profile.action(*action) else {
                    let mut report = idle(id, NodeStatus::Failed, started_ms);
                    report.error = Some(StepError::new(
                        "unavailable",
                        "the action no longer exists",
                        false,
                    ));
                    return self.route_failure(report, policy.on_error, id);
                };
                let invocation = Invocation {
                    instance,
                    overrides,
                    mappings,
                    policy: *policy,
                };
                self.run_action_node(id, &invocation, context, sources, started_ms)
            }
            _ => finished(idle(id, NodeStatus::Skipped, started_ms), vec![]),
        }
    }

    fn evaluate(
        &self,
        predicate: &Predicate,
        context: &ActiveProjectContext,
        outputs: &Outputs,
    ) -> bool {
        match predicate {
            Predicate::Equals { reference, value } => lookup(outputs, reference) == Some(value),
            Predicate::NotEmpty { reference } => {
                lookup(outputs, reference).is_some_and(|v| !v.is_empty())
            }
            // Outputs are recorded for every succeeded node, and only for them.
            Predicate::Succeeded { node } => outputs.contains_key(node),
            Predicate::ActiveProject { key } => context
                .project(self.profile)
                .ok()
                .flatten()
                .is_some_and(|project| project.key.as_str() == key),
            // Graph version 2 conditions run in a later change.
            Predicate::Compare { .. }
            | Predicate::IsEmpty { .. }
            | Predicate::All { .. }
            | Predicate::Any { .. }
            | Predicate::Not { .. } => false,
        }
    }

    fn run_loop(
        &self,
        id: &NodeId,
        workflow: WorkflowId,
        times: u32,
        context: &ActiveProjectContext,
        started_ms: u64,
    ) -> Outcome {
        let mut working = context.clone();
        for iteration in 1..=times {
            if self.cancel.is_cancelled() {
                return finished(idle(id, NodeStatus::Cancelled, started_ms), vec![]);
            }
            let run = (self.run_nested)(workflow, &BTreeMap::new(), &mut working, self.cancel);
            let succeeded = matches!(
                run,
                Ok(NestedRun {
                    status: RunStatus::Succeeded,
                    ..
                })
            );
            if !succeeded {
                // An iteration stopped by a cancellation is not a failure.
                if self.cancel.is_cancelled() {
                    let mut report = idle(id, NodeStatus::Cancelled, started_ms);
                    report.attempts = iteration;
                    return finished(report, vec![]);
                }
                let mut report = idle(id, NodeStatus::Failed, started_ms);
                report.attempts = iteration;
                report.error = Some(StepError::new(
                    "loop.failed",
                    format!("iteration {iteration} of {times} failed"),
                    false,
                ));
                let mut outcome = finished(report, vec![]);
                outcome.fails_workflow = true;
                return outcome;
            }
        }
        let mut report = done(id, started_ms, &format!("ran {times} times"));
        report.attempts = times;
        let mut outcome = finished(report, vec![Port::Out]);
        outcome.context = Some(working);
        outcome
    }

    /// Runs a sub-workflow once. See the module documentation.
    #[allow(clippy::too_many_arguments)]
    fn run_call(
        &self,
        id: &NodeId,
        workflow: WorkflowId,
        mappings: &BTreeMap<String, Mapping>,
        policy: super::ErrorPolicy,
        context: &ActiveProjectContext,
        sources: &Sources<'_>,
        started_ms: u64,
    ) -> Outcome {
        let failed = |code: &str, message: String| {
            let mut report = idle(id, NodeStatus::Failed, started_ms);
            report.workflow = Some(workflow);
            report.error = Some(StepError::new(code, message, false));
            report
        };
        if self.cancel.is_cancelled() {
            return finished(idle(id, NodeStatus::Cancelled, started_ms), vec![]);
        }
        let Some(callee) = self.profile.workflow(workflow) else {
            let report = failed("unavailable", "the workflow no longer exists".to_owned());
            return self.route_failure(report, policy.on_error, id);
        };
        let inputs = match self.call_inputs(callee, mappings, sources) {
            Ok(inputs) => inputs,
            Err(error) => {
                let report = failed(error.code(), error.message());
                return self.route_failure(report, policy.on_error, id);
            }
        };
        let timeout = Duration::from_millis(u64::from(
            policy.timeout_ms.unwrap_or(super::DEFAULT_CALL_TIMEOUT_MS),
        ));
        let begun = Instant::now();
        let token = self.cancel.child_with_deadline(begun + timeout);
        let mut working = context.clone();
        let result = (self.run_nested)(workflow, &inputs, &mut working, &token);
        let late = begun.elapsed() > timeout;
        let succeeded = matches!(&result, Ok(run) if run.status == RunStatus::Succeeded);
        if self.cancel.is_cancelled() && (!succeeded || late) {
            // Stopped by a cancellation of the run: not a failure.
            let mut report = idle(id, NodeStatus::Cancelled, started_ms);
            report.attempts = 1;
            report.workflow = Some(workflow);
            report.error = Some(StepError::new(
                "cancelled",
                "cancelled while running",
                false,
            ));
            return finished(report, vec![]);
        }
        let mut report = match result {
            Ok(_) if late || (token.is_cancelled() && !succeeded) => failed(
                "timeout",
                format!(
                    "{} did not finish within {} ms; its result was discarded",
                    callee.name,
                    timeout.as_millis()
                ),
            ),
            Ok(run) if run.status == RunStatus::Succeeded => {
                let mut report = done(id, started_ms, &format!("ran {}", callee.name));
                report.attempts = 1;
                report.workflow = Some(workflow);
                report.output = run
                    .outputs
                    .into_iter()
                    .filter(|(key, _)| callee.outputs.iter().any(|o| &o.key == key))
                    .collect();
                let mut outcome = finished(report, vec![Port::Out]);
                outcome.context = Some(working);
                return outcome;
            }
            Ok(run) => failed(
                "subworkflow.failed",
                match run.failure {
                    Some(failure) => format!("{} failed: {failure}", callee.name),
                    None => format!("{} failed", callee.name),
                },
            ),
            Err(error) => failed(
                "subworkflow.failed",
                format!("{} could not run: {error}", callee.name),
            ),
        };
        report.attempts = 1;
        self.route_failure(report, policy.on_error, id)
    }

    /// The values of `callee`'s inputs: mapped, otherwise the default;
    /// each converted to its declared kind. A required input needs a
    /// mapping.
    fn call_inputs(
        &self,
        callee: &crate::Workflow,
        mappings: &BTreeMap<String, Mapping>,
        sources: &Sources<'_>,
    ) -> Result<BTreeMap<String, String>, MappingError> {
        if let Some(key) = mappings
            .keys()
            .find(|key| !callee.inputs.iter().any(|input| &input.key == *key))
        {
            return Err(format!("`{key}` is not an input of {}", callee.name).into());
        }
        let mut values = BTreeMap::new();
        for input in &callee.inputs {
            let text = match (mappings.get(&input.key), &input.default) {
                (Some(mapping), _) => {
                    let (text, sensitive) = resolve_text(mapping, sources)?;
                    check_sensitive(&input.key, sensitive, input.sensitive, "input")?;
                    text
                }
                (None, _) if input.required => {
                    return Err(format!("the input `{}` needs a value", input.key).into());
                }
                (None, Some(default)) => default.clone(),
                (None, None) => continue,
            };
            let value = convert(input.kind, &text, self.profile)
                .map_err(|e| format!("the input `{}` {e}", input.key))?;
            values.insert(input.key.clone(), value);
        }
        Ok(values)
    }

    /// A Set variable node: new values of this workflow's variables, each
    /// converted to its declared kind. They reach the nodes after it.
    fn set_variables(
        &self,
        id: &NodeId,
        mappings: &BTreeMap<String, Mapping>,
        sources: &Sources<'_>,
        started_ms: u64,
    ) -> Outcome {
        let declared = self
            .profile
            .workflow(self.workflow)
            .map(|w| w.variables.as_slice())
            .unwrap_or_default();
        let values: Result<BTreeMap<String, String>, MappingError> = mappings
            .iter()
            .map(|(key, mapping)| {
                let spec = declared
                    .iter()
                    .find(|v| &v.key == key)
                    .ok_or_else(|| format!("`{key}` is not a variable of this workflow"))?;
                let (text, sensitive) = resolve_text(mapping, sources)?;
                check_sensitive(key, sensitive, spec.sensitive, "variable")?;
                let value =
                    convert(spec.kind, &text, self.profile).map_err(|e| format!("`{key}` {e}"))?;
                Ok((key.clone(), value))
            })
            .collect();
        let mut report = idle(id, NodeStatus::Failed, started_ms);
        report.workflow = Some(self.workflow);
        report.sets_variables = true;
        match values {
            Ok(values) => {
                report.status = NodeStatus::Succeeded;
                report.message = format!("set {} variables", values.len());
                report.output.clone_from(&values);
                let mut outcome = finished(report, vec![Port::Out]);
                outcome.variables = values;
                outcome
            }
            Err(error) => {
                report.error = Some(StepError::new(error.code(), error.message(), false));
                let mut outcome = finished(report, vec![]);
                outcome.fails_workflow = true;
                outcome
            }
        }
    }

    /// An Output node: this workflow's declared outputs from earlier nodes,
    /// each converted to its declared kind.
    fn set_outputs(
        &self,
        id: &NodeId,
        mappings: &BTreeMap<String, Mapping>,
        sources: &Sources<'_>,
        started_ms: u64,
    ) -> Outcome {
        let declared = self
            .profile
            .workflow(self.workflow)
            .map(|w| w.outputs.as_slice())
            .unwrap_or_default();
        let values: Result<BTreeMap<String, String>, MappingError> = mappings
            .iter()
            .map(|(key, mapping)| {
                let spec = declared
                    .iter()
                    .find(|o| &o.key == key)
                    .ok_or_else(|| format!("`{key}` is not an output of this workflow"))?;
                let (text, sensitive) = resolve_text(mapping, sources)?;
                check_sensitive(key, sensitive, spec.sensitive, "output")?;
                let value =
                    convert(spec.kind, &text, self.profile).map_err(|e| format!("`{key}` {e}"))?;
                Ok((key.clone(), value))
            })
            .collect();
        match values {
            Ok(values) => {
                let mut report = done(id, started_ms, &format!("set {} outputs", values.len()));
                report.output = values;
                report.workflow = Some(self.workflow);
                finished(report, vec![Port::Out])
            }
            Err(error) => {
                let mut report = idle(id, NodeStatus::Failed, started_ms);
                report.workflow = Some(self.workflow);
                report.error = Some(StepError::new(error.code(), error.message(), false));
                let mut outcome = finished(report, vec![]);
                outcome.fails_workflow = true;
                outcome
            }
        }
    }

    fn run_action_node(
        &self,
        id: &NodeId,
        invocation: &Invocation<'_>,
        context: &ActiveProjectContext,
        sources: &Sources<'_>,
        started_ms: u64,
    ) -> Outcome {
        let &Invocation {
            instance,
            overrides,
            mappings,
            policy,
        } = invocation;
        let action = Some(instance.id);
        let definition = self.registry.definition(&instance.action_type);
        // Sensitive mapped values are removed from what the node reports.
        let mut redactor = Redactor::default();
        let parameters =
            match self.mapped_parameters(overrides, mappings, instance, sources, &mut redactor) {
                Ok(parameters) => parameters,
                Err(error) => {
                    let mut report = idle(id, NodeStatus::Failed, started_ms);
                    let message = redactor.redact(&error.message());
                    report.error = Some(StepError::new(error.code(), message, false));
                    report.action = action;
                    return self.route_failure(report, policy.on_error, id);
                }
            };
        let spec = definition.map(|d| d.node.clone()).unwrap_or_default();
        let timeout = node_timeout(policy.timeout_ms, spec.timeout_ms);
        let attempts = 1 + if spec.retry_safe {
            policy.retry.attempts.min(super::MAX_RETRIES)
        } else {
            0
        };
        let mut last = None;
        for attempt in 1..=attempts {
            if self.cancel.is_cancelled() {
                let mut report = idle(id, NodeStatus::Cancelled, started_ms);
                report.attempts = attempt - 1;
                report.action = action;
                return finished(report, vec![]);
            }
            let mut working = context.clone();
            let (status, error, message, output) = self.attempt(
                id,
                instance,
                &parameters,
                &mut working,
                (timeout, spec.retry_safe),
                (sources.outputs, &redactor),
            );
            let report = NodeReport {
                node: id.clone(),
                status,
                attempts: attempt,
                started_ms,
                duration_ms: 0,
                message,
                output,
                error,
                action,
                workflow: None,
                sets_variables: false,
            };
            if status == NodeStatus::Succeeded {
                let mut outcome = finished(report, vec![Port::Out]);
                outcome.context = Some(working);
                return outcome;
            }
            if status == NodeStatus::Cancelled {
                // Stopped by a cancellation of the run: not a failure.
                return finished(report, vec![]);
            }
            last = Some(report);
            if attempt < attempts {
                let wait =
                    u64::from(policy.retry.backoff_ms).saturating_mul(1 << (attempt - 1).min(16));
                (self.on_event)(ExecutionEvent::Retrying {
                    node: id.clone(),
                    attempt: attempt + 1,
                    wait_ms: wait,
                });
                if !self.cancel.wait(Duration::from_millis(wait)) {
                    // Cancelled while waiting to retry.
                    let mut report = idle(id, NodeStatus::Cancelled, started_ms);
                    report.attempts = attempt;
                    report.action = action;
                    report.error = Some(StepError::new(
                        "cancelled",
                        "cancelled while waiting to retry",
                        false,
                    ));
                    return finished(report, vec![]);
                }
            }
        }
        let report = last.unwrap_or_else(|| idle(id, NodeStatus::Failed, started_ms));
        self.route_failure(report, policy.on_error, id)
    }

    /// Runs one attempt of an action with its own token, cancelled with the
    /// run or at the timeout, and classifies the result.
    fn attempt(
        &self,
        id: &NodeId,
        instance: &ActionInstance,
        parameters: &ActionParameters,
        working: &mut ActiveProjectContext,
        (timeout, retry_safe): (Duration, bool),
        (outputs, redactor): (&Outputs, &Redactor),
    ) -> (
        NodeStatus,
        Option<StepError>,
        String,
        BTreeMap<String, String>,
    ) {
        let begun = Instant::now();
        let token = self.cancel.child_with_deadline(begun + timeout);
        let progress = |progress: crate::Progress| {
            (self.on_event)(ExecutionEvent::NodeProgress {
                node: id.clone(),
                progress: crate::Progress {
                    message: redactor.redact(&progress.message),
                    ..progress
                },
            });
        };
        let mut summary = self
            .summary
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        summary.elapsed_ms = ms(self.started);
        let control = crate::ExecutionControl::new(&token, &progress).with_summary(summary);
        let result = (self.run_action)(instance, parameters, working, &control, outputs)
            .map(|result| redactor.redact_result(result));
        let late = begun.elapsed() > timeout;
        classify(
            result,
            late,
            timeout,
            retry_safe,
            self.cancel.is_cancelled(),
        )
    }

    /// A failed action continues through `error` if connected, through `out`
    /// with `Continue`, and otherwise fails the workflow.
    fn route_failure(&self, report: NodeReport, on_error: OnError, id: &NodeId) -> Outcome {
        if self.graph.outgoing(id).any(|e| e.port == Port::Error) {
            return finished(report, vec![Port::Error]);
        }
        match on_error {
            OnError::Continue => finished(report, vec![Port::Out]),
            OnError::Stop | OnError::Ask => {
                let mut outcome = finished(report, vec![]);
                outcome.fails_workflow = true;
                outcome
            }
        }
    }

    /// The resolution context of a node: the run's profile, the project of
    /// the node's own context (execution-local), the workflow and the run.
    fn resolution_context(&self, context: &ActiveProjectContext) -> ResolutionContext {
        let base = ResolutionContext::preview(self.profile.id)
            .with_project(context.project_id(), ProjectSource::Execution)
            .with_device(self.services.device.cloned())
            .with_workflow(self.workflow);
        match self.services.execution {
            Some(execution) => base.for_execution(execution),
            None => ResolutionContext {
                phase: ResolutionPhase::Execution,
                ..base
            },
        }
    }

    fn sources<'s>(&'s self, outputs: &'s Outputs, context: &'s ResolutionContext) -> Sources<'s> {
        Sources {
            outputs,
            variables: self.services.variables,
            context,
        }
    }

    /// Overrides plus mapped values for the parameters' kinds. A
    /// whole-value reference keeps its native type; text (node outputs,
    /// templates) is converted as it always was.
    fn mapped_parameters(
        &self,
        overrides: &ActionParameters,
        mappings: &BTreeMap<String, Mapping>,
        instance: &ActionInstance,
        sources: &Sources<'_>,
        redactor: &mut Redactor,
    ) -> Result<ActionParameters, MappingError> {
        let mut parameters = overrides.clone();
        let definition = self.registry.definition(&instance.action_type);
        let hidden;
        let sources = if self.registry.reads_paths(&instance.action_type) {
            sources
        } else {
            hidden = Sources {
                variables: self.services.variables_without_paths,
                ..*sources
            };
            &hidden
        };
        for (key, mapping) in mappings {
            let resolved = resolve_value(mapping, sources).map_err(|error| match error {
                MappingError::Reference(error) => MappingError::Reference(ReferenceError {
                    parameter: Some(key.clone()),
                    ..error
                }),
                other @ MappingError::Text(_) => other,
            })?;
            if resolved.1 {
                collect_sensitive(mapping, &resolved.0, sources, redactor);
            }
            let kind = definition
                .and_then(|d| d.parameters.iter().find(|spec| &spec.key == key))
                .map(|spec| &spec.kind)
                .ok_or_else(|| format!("`{key}` is not a parameter of this action"))?;
            let one_per_line = matches!(kind, ParameterKind::Lines { .. });
            // A variable's line break would add items nobody wrote to a
            // one-per-line parameter (decision OD-6); node outputs are the
            // run's own text and keep their lines.
            let line_break = |reference: String| {
                MappingError::Reference(ReferenceError {
                    parameter: Some(key.clone()),
                    reference,
                    problem: ReferenceProblem::LineBreak,
                })
            };
            if one_per_line && let Some(reference) = variable_line_break(mapping, sources) {
                return Err(line_break(reference));
            }
            // Where each item is an argument of a program the action starts,
            // a node output's line break would add arguments nobody wrote
            // (a plugin's, a web request's or a program's output): refused
            // too.
            if one_per_line
                && self.registry.starts_programs(&instance.action_type)
                && let Some(reference) = output_line_break(mapping, sources)
            {
                return Err(line_break(reference));
            }
            let text = match resolved.0 {
                Resolved::Text(text) => text,
                Resolved::Value(value) => {
                    let parameter = value.to_parameter(kind).ok_or_else(|| {
                        MappingError::Reference(ReferenceError {
                            parameter: Some(key.clone()),
                            reference: mapping_reference(mapping),
                            problem: ReferenceProblem::TypeMismatch {
                                found: value.value_type(),
                                expected: expects(kind),
                            },
                        })
                    })?;
                    parameters = parameters.with(key.clone(), parameter);
                    continue;
                }
            };
            let value = match kind {
                ParameterKind::Text { .. }
                | ParameterKind::Lines { .. }
                | ParameterKind::Pairs { .. }
                | ParameterKind::Code { .. }
                | ParameterKind::Credential => ParameterValue::Text(text),
                ParameterKind::Integer { .. } => ParameterValue::Integer(
                    text.trim()
                        .parse()
                        .map_err(|_| format!("`{key}` expects a whole number, got “{text}”"))?,
                ),
                ParameterKind::Boolean => match text.trim() {
                    "true" => ParameterValue::Boolean(true),
                    "false" => ParameterValue::Boolean(false),
                    _ => {
                        return Err(format!("`{key}` expects true or false, got “{text}”").into());
                    }
                },
                ParameterKind::Choice { .. } => ParameterValue::Choice(text),
                ParameterKind::Project => {
                    let project = self
                        .profile
                        .projects
                        .iter()
                        .find(|p| p.key.as_str() == text.trim())
                        .ok_or_else(|| format!("this profile has no project “{text}”"))?;
                    ParameterValue::Project(project.id)
                }
                ParameterKind::Resource { .. } => {
                    return Err(format!("`{key}` refers to a resource and cannot be mapped").into());
                }
                // Which script runs is the user's choice, never data's: a
                // node output or template never fills a script parameter.
                ParameterKind::Script => {
                    return Err(format!("`{key}` names a script and cannot be mapped").into());
                }
            };
            parameters = parameters.with(key.clone(), value);
        }
        Ok(parameters)
    }
}

/// Adds a sensitive mapped value to `redactor`: the value as the action
/// receives it, and for a template every sensitive value in it, so that an
/// action repeating part of the text does not reveal it either.
fn collect_sensitive(
    mapping: &Mapping,
    resolved: &Resolved,
    sources: &Sources<'_>,
    redactor: &mut Redactor,
) {
    match resolved {
        Resolved::Text(text) => redactor.add(text),
        Resolved::Value(value) => redactor.add_value(value),
    }
    let Mapping::Template { template } = mapping else {
        return;
    };
    for reference in crate::variables::references_in_expression(template).unwrap_or_default() {
        match &reference {
            crate::variables::VariableRef::Step(step) => {
                if let Some(text) = lookup(sources.outputs, step) {
                    redactor.add(text);
                }
            }
            _ => {
                if let Some(crate::variables::Resolution::Value {
                    value,
                    sensitive: true,
                    ..
                }) = sources
                    .variables
                    .map(|variables| variables.resolve(&reference, sources.context))
                {
                    redactor.add_value(&value);
                }
            }
        }
    }
}

/// What an action node runs: a saved instance with overrides and mappings.
struct Invocation<'i> {
    instance: &'i ActionInstance,
    overrides: &'i ActionParameters,
    mappings: &'i BTreeMap<String, Mapping>,
    policy: super::ErrorPolicy,
}

/// A sensitive value may only go where it is kept out of history.
fn check_sensitive(
    key: &str,
    sensitive: bool,
    marked: bool,
    what: &str,
) -> Result<(), MappingError> {
    if sensitive && !marked {
        return Err(format!(
            "`{key}` gets a sensitive value; mark the {what} sensitive so it stays out of history"
        )
        .into());
    }
    Ok(())
}

/// The reference of a whole-value mapping, for messages.
fn mapping_reference(mapping: &Mapping) -> String {
    match mapping {
        Mapping::Output { reference, .. } => reference.to_string(),
        Mapping::Variable { reference, .. } => reference.to_string(),
        Mapping::Template { .. } => "template".to_owned(),
    }
}

fn expects(kind: &ParameterKind) -> &'static str {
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

fn ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn idle(id: &NodeId, status: NodeStatus, started_ms: u64) -> NodeReport {
    NodeReport {
        node: id.clone(),
        status,
        attempts: 0,
        started_ms,
        duration_ms: 0,
        message: String::new(),
        output: BTreeMap::new(),
        error: None,
        action: None,
        workflow: None,
        sets_variables: false,
    }
}

fn done(id: &NodeId, started_ms: u64, message: &str) -> NodeReport {
    let mut report = idle(id, NodeStatus::Succeeded, started_ms);
    message.clone_into(&mut report.message);
    report
}

fn finished(report: NodeReport, ports: Vec<Port>) -> Outcome {
    Outcome {
        report,
        ports,
        fails_workflow: false,
        stops_workflow: false,
        context: None,
        variables: BTreeMap::new(),
    }
}

/// The outcome of one attempt: status, error, message and outputs.
///
/// - An action that succeeded in time succeeded, even if the run was
///   cancelled meanwhile: its effects happened.
/// - Otherwise, when the run was cancelled, the attempt is cancelled — not
///   failed and not timed out.
/// - A late result is a timeout, whatever it was.
fn classify(
    result: Result<ActionResult, EngineError>,
    late: bool,
    timeout: Duration,
    retry_safe: bool,
    cancelled: bool,
) -> (
    NodeStatus,
    Option<StepError>,
    String,
    BTreeMap<String, String>,
) {
    let succeeded = matches!(&result, Ok(r) if r.is_success());
    if cancelled && (!succeeded || late) {
        let message = result.map(|r| r.message).unwrap_or_default();
        return (
            NodeStatus::Cancelled,
            Some(StepError::new(
                "cancelled",
                "cancelled while running",
                false,
            )),
            message,
            BTreeMap::new(),
        );
    }
    match result {
        Ok(result) if late => (
            NodeStatus::Failed,
            Some(StepError::new(
                "timeout",
                format!(
                    "did not finish within {} ms; its result was discarded",
                    timeout.as_millis()
                ),
                true,
            )),
            result.message,
            BTreeMap::new(),
        ),
        Ok(result) if result.is_success() => {
            (NodeStatus::Succeeded, None, result.message, result.data)
        }
        Ok(result) => (
            NodeStatus::Failed,
            Some(StepError {
                action_code: result.code.clone(),
                ..StepError::new("action.failed", result.message.clone(), retry_safe)
            }),
            result.message,
            BTreeMap::new(),
        ),
        Err(error) => (
            NodeStatus::Failed,
            Some(StepError::new("action.failed", error.to_string(), false)),
            String::new(),
            BTreeMap::new(),
        ),
    }
}

/// A node's time limit: its override, else its action type's own, and never
/// more than [`super::MAX_TIMEOUT_MS`]. Longer limits of an action (a
/// command's or Compose's) apply only when it runs outside a workflow.
pub(crate) fn node_timeout(override_ms: Option<u32>, declared_ms: u32) -> Duration {
    Duration::from_millis(u64::from(
        override_ms
            .unwrap_or(declared_ms)
            .min(super::MAX_TIMEOUT_MS),
    ))
}
