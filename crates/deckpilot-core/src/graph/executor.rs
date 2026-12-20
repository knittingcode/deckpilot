//! Executes a validated workflow graph.
//!
//! # Semantics
//!
//! - **Scheduling.** A node starts as soon as all its incoming connections
//!   are resolved; nodes ready at the same time start in topological order
//!   (ties by node id). Several nodes run at once only after a Parallel
//!   node, at most [`ExecutionLimits::max_parallel`] at a time, each on its
//!   own thread. Loop and Sub-workflow runs nested in a run share its
//!   threads; a nested node that finds none free runs on its parent's
//!   thread instead of waiting for one. A node is recorded (report, event)
//!   when it finishes, and a branch moves on without waiting for its
//!   sibling branches; a Join waits for all of them. What a node sees — outputs of the nodes before it, its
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
    /// Runs the programs of Run Command nodes (the agent's, with the
    /// terminal's allow-list, consent and audit). `None`: such nodes fail
    /// (`command-unavailable`).
    pub commands: Option<&'a dyn super::command::CommandRunner>,
    /// Records nodes that act while they run (decision 11).
    pub effects: Option<&'a dyn super::command::EffectJournal>,
    /// A test run's mocks and settings.
    pub test: Option<&'a super::test_mode::TestMode>,
    /// The workflow revision the run started on.
    pub revision: Option<u32>,
    /// What started the run (`workflow.trigger.…`), shared by the
    /// sub-workflows it calls.
    pub trigger: Option<&'a crate::TriggerContext>,
    /// The run is a workflow inside another (Loop, Sub-workflow): it
    /// cannot pause, so a `terminal.run` in wait mode cannot wait there
    /// (`terminal-wait-unavailable`).
    pub nested: bool,
}

impl std::fmt::Debug for RunServices<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunServices")
            .field("variables", &self.variables.is_some())
            .field("device", &self.device)
            .field("execution", &self.execution)
            .field("commands", &self.commands.is_some())
            .field("test", &self.test.is_some())
            .field("revision", &self.revision)
            .field("nested", &self.nested)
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

/// The node threads of a run, shared by the Loop and Sub-workflow runs
/// nested in it: however deeply its workflows nest, a run has at most
/// [`ExecutionLimits::max_parallel`] nodes on threads of their own.
#[derive(Debug)]
pub(crate) struct NodeSlots {
    free: std::sync::atomic::AtomicUsize,
}

impl NodeSlots {
    pub(crate) fn new(limits: ExecutionLimits) -> Self {
        Self {
            free: std::sync::atomic::AtomicUsize::new(limits.max_parallel.max(1)),
        }
    }

    /// A free thread, held until the slot is dropped; `None` when every
    /// thread of the run is taken. Never waits.
    fn take(&self) -> Option<NodeSlot<'_>> {
        use std::sync::atomic::Ordering;
        let mut free = self.free.load(Ordering::Acquire);
        loop {
            let left = free.checked_sub(1)?;
            match self
                .free
                .compare_exchange_weak(free, left, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Some(NodeSlot(self)),
                Err(now) => free = now,
            }
        }
    }
}

/// One of the run's node threads, given back when dropped.
struct NodeSlot<'a>(&'a NodeSlots);

impl Drop for NodeSlot<'_> {
    fn drop(&mut self) {
        self.0
            .free
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

std::thread_local! {
    /// The [`NodeSlots`] (by address; 0: none) whose node thread the current
    /// thread is, holding one of its [`NodeSlot`]s. A run nested in a node
    /// on such a thread may run its nodes on it while its own other nodes
    /// run: the thread is counted already and would otherwise only wait.
    /// The thread that starts a run holds none, and a thread of another run
    /// does not count for this one.
    static NODE_THREAD_OF: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl NodeSlots {
    /// The current thread holds one of these node threads.
    fn held_here(&self) -> bool {
        NODE_THREAD_OF.get() == std::ptr::from_ref(self).addr()
    }
}

/// Where a ready node runs.
enum Start<'a> {
    /// On the scheduling thread.
    Here,
    /// On a thread of its own, holding one of the run's node threads.
    Thread(NodeSlot<'a>),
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

/// Runs a node's action: the instance, the node's parameters (overrides
/// and mapped values), the run's context, its control and outputs, and
/// which of the parameters a mapping filled and a sensitive value went
/// into (the handler learns both through
/// [`crate::resolution::Provenances`]).
pub(crate) type RunAction<'a> = dyn Fn(
        &ActionInstance,
        &ActionParameters,
        &mut ActiveProjectContext,
        &crate::ExecutionControl<'_>,
        &dyn crate::resolution::StepOutputs,
        &NodeKeys<'_>,
    ) -> Result<ActionResult, EngineError>
    + Sync
    + 'a;

/// Which parameters of an action node's [`RunAction`] parameters came from
/// where: a key a mapping filled is
/// [`crate::resolution::Provenance::Mapped`]; a value written as it is in
/// the node (its overrides) is [`crate::resolution::Provenance::Node`].
pub(crate) struct NodeKeys<'k> {
    /// The keys the node's mappings filled (they replace an override of
    /// the same key).
    pub mapped: &'k std::collections::BTreeSet<String>,
    /// The keys a sensitive value was mapped into.
    pub sensitive: &'k std::collections::BTreeSet<String>,
}

/// The run's node outputs as an action's own `steps.` references see
/// them: with the executor's knowledge of which are sensitive.
struct RunOutputs<'r, 'a> {
    outputs: &'r Outputs,
    executor: &'r Executor<'a>,
}

impl crate::resolution::StepOutputs for RunOutputs<'_, '_> {
    fn output(&self, node: &NodeId, key: &str) -> Option<&str> {
        self.outputs.output(node, key)
    }

    fn sensitive(&self, node: &NodeId, key: &str) -> bool {
        self.executor.output_sensitive(&super::Reference {
            node: node.clone(),
            output: key.to_owned(),
        })
    }
}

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
    /// The node threads of the top-level run, shared with nested runs.
    pub slots: &'a NodeSlots,
    /// Resolves references other than node outputs.
    pub services: RunServices<'a>,
    /// How the run is going, for actions that report on it.
    pub summary: std::sync::Mutex<crate::RunSummary>,
    pub started: Instant,
    /// Continue a paused run from its snapshot, with the answers that
    /// arrived since. `None`: a new run.
    pub resume: Option<Resume<'a>>,
    /// The run's business state ([`super::states`]), shared by its nodes.
    pub business: std::sync::Mutex<Option<String>>,
    /// The nodes whose result is *succeeded*, which is what a "node
    /// succeeded" condition asks ([`Predicate::Succeeded`]); having outputs
    /// is not the same, since a failed command or action keeps its outputs
    /// for the error path. Updated as each node's result is recorded; a
    /// resumed run rebuilds it from the reports every snapshot and
    /// checkpoint already stores, so nothing new is persisted.
    pub succeeded: std::sync::Mutex<BTreeSet<NodeId>>,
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
    /// Where the run was before each interactive node it reached.
    checkpoints: Vec<super::interactive::Checkpoint>,
    /// The first node that opened or changed something since the newest
    /// checkpoint: it keeps the run from going back past it.
    acted: Option<NodeId>,
}

/// How a node that paused (to confirm, for consent, after a failure, or
/// interrupted) runs when the user answered.
#[derive(Debug, Clone, Copy, Default)]
struct Go {
    /// The user confirmed (or the node runs again after a failure): no
    /// confirmation is asked again.
    confirmed: bool,
    /// The user allowed the program of a Run Command node.
    consented: bool,
}

/// What an answered pause does: run the node, or resolve it at once.
enum Continued {
    Run(Go),
    Done(Box<Outcome>),
}

/// What an interactive node does when the run reaches it: wait for the
/// user, or resolve at once (a question not shown, options that could
/// not be read).
enum Asked {
    Wait(Interaction),
    Resolved(Box<Outcome>),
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
    /// The node pauses: the run waits at it with this interaction instead
    /// of recording it (a confirmation, consent, a failure that asks).
    pause: Option<InteractionKind>,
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
                checkpoints: Vec::new(),
                acted: None,
            },
            Some(resume) => {
                // What succeeded before the pause, from the stored reports
                // (snapshots stored before this was kept have them too).
                *self
                    .succeeded
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    succeeded_in(&resume.snapshot.reports);
                Self::restore(resume.snapshot)?
            }
        };
        *self
            .business
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = match self.resume {
            Some(resume) => resume.snapshot.business_state.clone(),
            None => self
                .profile
                .workflow(self.workflow)
                .and_then(|w| w.states.as_ref())
                .map(|states| states.initial.clone()),
        };
        let start = state.start;
        self.schedule(&order, &mut state);

        if !state.waiting.is_empty() {
            // Paused: nothing failed, stopped or was cancelled (those skip
            // the waiting nodes), and nothing else can run.
            // The caller, which knows what the run started with, puts the
            // captured context in ([`super::interactive::CapturedContext`]).
            let snapshot = self.snapshot_of(&state);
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
        let mut waiting = snapshot.waiting.clone();
        // A node that acts was running when the run stopped (decision
        // 11): whether it finished is unknown, so it is never run again
        // by itself; the user decides.
        for in_flight in snapshot
            .in_flight
            .iter()
            .filter(|f| !snapshot.taken.contains_key(&f.node))
        {
            waiting.insert(
                in_flight.node.clone(),
                Interaction {
                    node: in_flight.node.clone(),
                    label: String::new(),
                    kind: InteractionKind::Interrupted {
                        effect: in_flight.effect,
                    },
                },
            );
        }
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
            waiting,
            checkpoints: snapshot.checkpoints.clone(),
            acted: None,
        })
    }

    /// The run's business state now.
    fn business_state(&self) -> Option<String> {
        self.business
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The answer that arrived for a node the run waits at.
    fn answer(&self, id: &NodeId) -> Option<&Answer> {
        self.resume.and_then(|resume| resume.answers.get(id))
    }

    /// Runs the graph: starts every node as soon as its incoming connections
    /// are resolved — on its own thread when other nodes run or may run
    /// alongside it, at most `max_parallel` at a time across the run and the
    /// runs nested in it (on this thread when none is free and nothing of
    /// this run's own is running, or this thread holds one of them) — and
    /// records each node when it finishes.
    #[allow(clippy::too_many_lines)] // One arm per kind of node or answer.
    fn schedule(&self, order: &[NodeId], state: &mut RunState) {
        std::thread::scope(|scope| {
            // A node thread sends its outcome with its node thread: the
            // thread is given back only once the node is recorded (and its
            // `NodeFinished` sent), so the events never show more than
            // `max_parallel` nodes running at once.
            let (done, results) = std::sync::mpsc::channel::<(Outcome, NodeSlot<'_>)>();
            // Nodes running on their own thread, with what they received.
            let mut running: BTreeMap<NodeId, (Carried, Variables)> = BTreeMap::new();
            // Acting nodes running now, journalled (decision 11).
            let mut acting: BTreeMap<NodeId, super::interactive::InFlight> = BTreeMap::new();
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
                    // A node that paused to confirm, for consent, after a
                    // failure or because it was interrupted: what the
                    // answer says.
                    let mut go = Go::default();
                    if state.waiting.contains_key(id)
                        && self
                            .graph
                            .node(id)
                            .is_some_and(|node| !node.kind.is_interactive())
                    {
                        match self.continue_paused(id, state) {
                            Some(Continued::Done(outcome)) => {
                                self.record(*outcome, Some(carried), Some(variables), state);
                                progressed = true;
                                continue;
                            }
                            Some(Continued::Run(answered)) => go = answered,
                            None => {
                                progressed = true;
                                continue;
                            }
                        }
                    }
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
                    let start = if running.is_empty() && ready.len() == 1 {
                        // Nothing can run alongside it: no thread needed.
                        Some(Start::Here)
                    } else if let Some(slot) = self.slots.take() {
                        Some(Start::Thread(slot))
                    } else if running.is_empty() || self.slots.held_here() {
                        // Every node thread of the run is taken, some by
                        // the nodes this nested run is inside: waiting for
                        // one could wait forever. It runs on this thread,
                        // which is either idle otherwise (this nested run's
                        // own nodes run elsewhere) or has nothing else
                        // to do: it holds a node thread of the run already.
                        Some(Start::Here)
                    } else {
                        // It starts when a running node finishes.
                        None
                    };
                    let journalled = start.is_some() && self.journalled(id);
                    if journalled {
                        acting.insert(
                            id.clone(),
                            super::interactive::InFlight {
                                node: id.clone(),
                                effect: self.node_effect(id),
                                started_at_ms: unix_ms(),
                            },
                        );
                        if !self.checkpoint(state, &acting) {
                            // Fail-closed (decision 11): without its marker
                            // on disk the node does not start; the user
                            // retries or cancels.
                            acting.remove(id);
                            let outcome = paused(
                                id,
                                ms(state.start),
                                InteractionKind::Failure {
                                    code: super::command::CHECKPOINT_FAILED.to_owned(),
                                    message: "the run's progress could not be stored before this \
                                              step; it did not run"
                                        .to_owned(),
                                },
                            );
                            self.record(outcome, Some(carried), Some(variables), state);
                            progressed = true;
                            continue;
                        }
                    }
                    match start {
                        Some(Start::Here) => {
                            let outcome = if running.is_empty() && ready.len() == 1 {
                                self.node(id, &input, &outputs, state.start, go)
                            } else {
                                // Run here instead of on a thread of its
                                // own: a panic fails it the same way.
                                self.guarded(id, &input, &outputs, state.start, go)
                            };
                            self.record(outcome, Some(carried), Some(variables), state);
                            if acting.remove(id).is_some() {
                                let _ = self.checkpoint(state, &acting);
                            }
                            progressed = true;
                        }
                        Some(Start::Thread(slot)) => {
                            let (done, node, start) = (done.clone(), id.clone(), state.start);
                            scope.spawn(move || {
                                NODE_THREAD_OF.set(std::ptr::from_ref(self.slots).addr());
                                let outcome = self.guarded(&node, &input, &outputs, start, go);
                                NODE_THREAD_OF.set(0);
                                // The thread is given back where the outcome
                                // is recorded, not here: freed before its
                                // `NodeFinished`, it could start another
                                // node whose `NodeStarted` comes first.
                                let _ = done.send((outcome, slot));
                            });
                            running.insert(id.clone(), (carried, variables));
                        }
                        None => {}
                    }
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
                let Ok((outcome, slot)) = results.recv() else {
                    break;
                };
                let node = outcome.report.node.clone();
                let received = running.remove(&node);
                let (carried, variables) =
                    received.map_or((None, None), |(c, v)| (Some(c), Some(v)));
                self.record(outcome, carried, variables, state);
                // Recorded: its thread is free for the next node.
                drop(slot);
                if acting.remove(&node).is_some() {
                    let _ = self.checkpoint(state, &acting);
                }
            }
        });
    }

    /// Runs a node that runs alongside others; a panicking node fails, and
    /// the run records it instead of waiting forever.
    fn guarded(
        &self,
        id: &NodeId,
        context: &ActiveProjectContext,
        outputs: &Outputs,
        start: Instant,
        go: Go,
    ) -> Outcome {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.node(id, context, outputs, start, go)
        }))
        .unwrap_or_else(|_| {
            let mut report = idle(id, NodeStatus::Failed, ms(start));
            report.error = Some(StepError::new(
                "action.failed",
                "the node stopped unexpectedly",
                false,
            ));
            let mut outcome = finished(report, vec![]);
            outcome.fails_workflow = true;
            outcome
        })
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
                    let ports = if accepted.port == Port::Skipped {
                        self.skip_ports(id)
                    } else {
                        vec![accepted.port]
                    };
                    finished(report, ports)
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
        match self.ask(node, context, outputs, &sources, started_ms) {
            Ok(Asked::Wait(interaction)) => {
                // Where Back returns to: the run as it is now.
                state.checkpoints.push(super::interactive::Checkpoint {
                    node: id.clone(),
                    taken: state.taken.clone(),
                    contexts: state.contexts.clone(),
                    variables: state.variables.clone(),
                    outputs: state.outputs.clone(),
                    reports: state.reports.clone(),
                    business_state: self.business_state(),
                    blocked_by: state.acted.take(),
                });
                let excess = state
                    .checkpoints
                    .len()
                    .saturating_sub(super::interactive::MAX_CHECKPOINTS);
                state.checkpoints.drain(..excess);
                state.waiting.insert(id.clone(), interaction);
                None
            }
            Ok(Asked::Resolved(outcome)) => {
                (self.on_event)(ExecutionEvent::NodeStarted { node: id.clone() });
                Some(*outcome)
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
        started_ms: u64,
    ) -> Result<Asked, MappingError> {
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
                // Not shown: skipped without asking.
                if let Some(predicate) = &question.visible_when
                    && !self.evaluate(predicate, context, outputs)?
                {
                    let mut report = done(&node.id, started_ms, "not shown");
                    report.output.insert("skipped".into(), "true".into());
                    return Ok(Asked::Resolved(Box::new(finished(
                        report,
                        self.skip_ports(&node.id),
                    ))));
                }
                let default = match &question.default {
                    Some(mapping) => {
                        let (value, sensitive) = resolve_text(mapping, sources)?;
                        if sensitive {
                            return Err(MappingError::Text(
                                "a sensitive value cannot be shown in a question".into(),
                            ));
                        }
                        Some(value)
                    }
                    None => None,
                };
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
                    default,
                }
            }
            NodeKind::Checklist(checklist) => {
                let mut items = Vec::new();
                for item in &checklist.items {
                    let shown = match &item.condition {
                        Some(predicate) => self.evaluate(predicate, context, outputs)?,
                        None => true,
                    };
                    if shown {
                        items.push(PendingItem {
                            key: item.key.clone(),
                            label: text(&item.label)?,
                            required: !item.optional,
                            checked: false,
                        });
                    }
                }
                if let Some(source) = &checklist.items_from {
                    let text = self.source_text(&node.id, &source.source, sources)?;
                    let read = super::decision::read_options(source, &text);
                    for option in match read {
                        Ok(options) => options,
                        Err(super::decision::ChoiceError::Empty) => Vec::new(),
                        Err(error) => {
                            return Err(MappingError::Text(format!(
                                "{} ({})",
                                error,
                                error.code()
                            )));
                        }
                    } {
                        if !super::mapping::is_value_key(&option.value)
                            || items.iter().any(|i| i.key == option.value)
                        {
                            return Err(MappingError::Text(
                                "an item read from data has a key that is not valid or repeats one (choice-invalid-value)"
                                    .into(),
                            ));
                        }
                        items.push(PendingItem {
                            key: option.value,
                            label: option.label,
                            required: true,
                            checked: false,
                        });
                    }
                    if items.len() > super::interactive::MAX_CHECKLIST_ITEMS {
                        return Err(MappingError::Text(format!(
                            "a checklist has at most {} items (choice-too-many)",
                            super::interactive::MAX_CHECKLIST_ITEMS
                        )));
                    }
                }
                InteractionKind::Checklist {
                    title: text(&checklist.title)?,
                    items,
                    completion: checklist.completion,
                    auto_continue: checklist.auto_continue,
                    deadline_minutes: checklist.deadline_minutes,
                    // The caller sets it when the run suspends.
                    due_at: None,
                }
            }
            NodeKind::DynamicChoice(choice) => {
                match self.dynamic_options(&node.id, choice, sources, started_ms)? {
                    Ok(options) => InteractionKind::DynamicChoice {
                        prompt: text(&choice.prompt)?,
                        description: text(&choice.description)?,
                        options,
                        multiple: choice.multiple,
                        min: choice.min,
                        max: choice.max,
                    },
                    Err(outcome) => return Ok(Asked::Resolved(Box::new(outcome))),
                }
            }
            NodeKind::WaitEvent {
                source,
                match_fields,
                timeout_minutes,
            } => InteractionKind::Event {
                source: source.clone(),
                match_fields: match_fields.clone(),
                timeout_minutes: *timeout_minutes,
                due_at: None,
            },
            NodeKind::Wait {
                minutes: Some(minutes),
            } => InteractionKind::Wait {
                minutes: *minutes,
                due_at: None,
            },
            NodeKind::Wait { minutes: None } => InteractionKind::WaitForUser {
                prompt: node.label.clone(),
            },
            _ => return Err(MappingError::Text("this node does not wait".into())),
        };
        Ok(Asked::Wait(Interaction {
            node: node.id.clone(),
            label: node.label.clone(),
            kind,
        }))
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

    /// Keeps whether `id` succeeded, for "node succeeded" conditions.
    fn note_result(&self, id: &NodeId, status: NodeStatus) {
        let mut succeeded = self
            .succeeded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if status == NodeStatus::Succeeded {
            succeeded.insert(id.clone());
        } else {
            succeeded.remove(id);
        }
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
        let id = outcome.report.node.clone();
        if let Some(kind) = outcome.pause.take() {
            // The node waits for the user; it runs (or resolves) when
            // answered, and is not recorded until then.
            let label = self
                .graph
                .node(&id)
                .map(|n| n.label.clone())
                .unwrap_or_default();
            state.waiting.insert(
                id.clone(),
                Interaction {
                    node: id,
                    label,
                    kind,
                },
            );
            return;
        }
        state.failed |= outcome.fails_workflow;
        state.stopped |= outcome.stops_workflow;
        if matches!(
            outcome.report.status,
            NodeStatus::Succeeded | NodeStatus::Failed
        ) && state.acted.is_none()
            && self.node_effect(&id) != super::ActionEffect::ReadOnly
            && !outcome.report.message.starts_with(TEST_SKIPPED)
        {
            state.acted = Some(id.clone());
        }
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
        // A command that failed by its exit code still gives its outputs
        // to the error path, and so does an action that failed with
        // outputs (`errorCode`; `terminal.run` in wait mode also `status`,
        // `exitCode`), so a condition after it can branch on them. Whether
        // the node succeeded is its result, never whether it has outputs.
        let keeps_failed_outputs = self.graph.node(&id).is_some_and(|n| {
            matches!(
                n.kind,
                NodeKind::Command(_) | NodeKind::Terminal(_) | NodeKind::Action { .. }
            )
        });
        self.note_result(&id, outcome.report.status);
        if outcome.report.status == NodeStatus::Succeeded
            || (keeps_failed_outputs && !outcome.report.output.is_empty())
        {
            state
                .outputs
                .insert(id.clone(), outcome.report.output.clone());
        }
        // The summary counts actions and sub-workflows: what a user thinks
        // of as steps.
        let is_action = self.graph.node(&id).is_some_and(|n| {
            matches!(
                n.kind,
                NodeKind::Action { .. }
                    | NodeKind::Call { .. }
                    | NodeKind::Command(_)
                    | NodeKind::Terminal(_)
            )
        });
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
        go: Go,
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
            NodeKind::Command(command) => self.run_command(
                id,
                command,
                &self.sources(outputs, &resolution),
                started_ms,
                (go, false),
            ),
            NodeKind::Terminal(command) => self.run_command(
                id,
                command,
                &self.sources(outputs, &resolution),
                started_ms,
                (go, true),
            ),
            NodeKind::BuildUrl(build) => {
                self.build_url_node(id, build, &self.sources(outputs, &resolution), started_ms)
            }
            NodeKind::Transition { to } => {
                self.transition_node(id, to, context, outputs, started_ms)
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
                let met = match self.evaluate(predicate, context, outputs) {
                    Ok(met) => met,
                    Err(error) => {
                        let mut report = idle(id, NodeStatus::Failed, started_ms);
                        report.error = Some(StepError::new(error.code(), error.message(), false));
                        let mut outcome = finished(report, vec![]);
                        outcome.fails_workflow = true;
                        return outcome;
                    }
                };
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
            // In a test run a mock replaces the nested workflow; without
            // one it runs as a test too (its nodes that act are skipped).
            NodeKind::Loop { .. } | NodeKind::Call { .. }
                if let Some(outcome) = self.test_mock(
                    id,
                    started_ms,
                    match &node.kind {
                        NodeKind::Call { policy, .. } => policy.on_error,
                        _ => OnError::Stop,
                    },
                ) =>
            {
                outcome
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
                go,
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
        go: Go,
    ) -> Outcome {
        match kind {
            NodeKind::Action {
                action,
                overrides,
                mappings,
                policy,
                confirm,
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
                if let Some(confirm) = confirm
                    && !go.confirmed
                {
                    return match self.shown_text(&confirm.prompt, sources) {
                        Ok(prompt) => paused(
                            id,
                            started_ms,
                            InteractionKind::ConfirmAction {
                                prompt,
                                target: instance.name.clone(),
                            },
                        ),
                        Err(error) => self.coded_failure(
                            id,
                            started_ms,
                            (error.code(), error.message()),
                            OnError::Stop,
                        ),
                    };
                }
                let Some(definition) = self.registry.definition(&instance.action_type) else {
                    // Its plugin is unavailable now (a run that continued
                    // after a pause, design D18): the user decides.
                    return paused(
                        id,
                        started_ms,
                        InteractionKind::Failure {
                            code: super::ACTION_UNSUPPORTED.into(),
                            message: format!(
                                "{}: its action type is not available now",
                                instance.name
                            ),
                        },
                    );
                };
                let effect = definition.node.effect;
                if let Some(outcome) = self.test_result(id, effect, started_ms, policy.on_error) {
                    return outcome;
                }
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

    /// Whether `predicate` holds in the node's context. A comparison side
    /// with no value makes it false; a numeric comparison of text that is
    /// not a number is an error (`condition-not-a-number`). Values are
    /// never part of a message.
    fn evaluate(
        &self,
        predicate: &Predicate,
        context: &ActiveProjectContext,
        outputs: &Outputs,
    ) -> Result<bool, MappingError> {
        Ok(match predicate {
            Predicate::Equals { reference, value } => lookup(outputs, reference) == Some(value),
            Predicate::NotEmpty { reference } => {
                lookup(outputs, reference).is_some_and(|v| !v.is_empty())
            }
            // Its result, not its outputs: a failed command or action keeps
            // outputs for the error path. Recorded by the time the node
            // was prepared (its outputs), and succeeded.
            Predicate::Succeeded { node } => {
                outputs.contains_key(node)
                    && self
                        .succeeded
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains(node)
            }
            Predicate::ActiveProject { key } => context
                .project(self.profile)
                .ok()
                .flatten()
                .is_some_and(|project| project.key.as_str() == key),
            Predicate::Compare { left, op, right } => {
                let (Some(left), Some(right)) = (
                    self.operand(left, context, outputs),
                    self.operand(right, context, outputs),
                ) else {
                    return Ok(false);
                };
                compare(&left, *op, &right)?
            }
            Predicate::IsEmpty { operand } => self
                .operand(operand, context, outputs)
                .is_none_or(|v| v.is_empty()),
            Predicate::All { of } => {
                for part in of {
                    if !self.evaluate(part, context, outputs)? {
                        return Ok(false);
                    }
                }
                true
            }
            Predicate::Any { of } => {
                for part in of {
                    if self.evaluate(part, context, outputs)? {
                        return Ok(true);
                    }
                }
                false
            }
            Predicate::Not { of } => !self.evaluate(of, context, outputs)?,
        })
    }

    /// The text of a comparison side: a node output, any variable through
    /// the run's resolver (as text), or a literal. `None` without a value.
    fn operand(
        &self,
        operand: &super::Operand,
        context: &ActiveProjectContext,
        outputs: &Outputs,
    ) -> Option<String> {
        match operand {
            super::Operand::Value { value } => Some(value.clone()),
            super::Operand::Reference {
                reference: crate::variables::VariableRef::Step(step),
            } => lookup(outputs, step).cloned(),
            super::Operand::Reference { reference } => {
                let resolution = self.resolution_context(context);
                match self.services.variables?.resolve(reference, &resolution) {
                    crate::variables::Resolution::Value { value, .. } => value.render_text(),
                    _ => None,
                }
            }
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

    #[allow(clippy::too_many_lines)] // The attempts, retries and a waited session, in order.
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
        let mut sensitive = std::collections::BTreeSet::new();
        let mapped: std::collections::BTreeSet<String> = mappings.keys().cloned().collect();
        let parameters = match self.mapped_parameters(
            overrides,
            mappings,
            instance,
            sources,
            (&mut redactor, &mut sensitive),
        ) {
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
            let ((status, error, message, output), handoff) = self.attempt(
                id,
                instance,
                &parameters,
                &mut working,
                (timeout, spec.retry_safe),
                (
                    sources.outputs,
                    &redactor,
                    &NodeKeys {
                        mapped: &mapped,
                        sensitive: &sensitive,
                    },
                ),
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
                if let Some(crate::terminal::TerminalHandoff::Await {
                    session, program, ..
                }) = handoff
                {
                    return self.await_session(report, (session, program), policy.on_error);
                }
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

    /// A `terminal.run` in wait mode started `session`: the run pauses
    /// until the agent says how it ended (`Answer::SessionFinished`) or
    /// the user continues; nothing blocks while it runs. A run cancelled
    /// meanwhile stops the session; a run that cannot pause (inside a
    /// Loop or Sub-workflow) leaves it running and fails the node.
    fn await_session(
        &self,
        mut report: NodeReport,
        (session, program): (u64, String),
        on_error: OnError,
    ) -> Outcome {
        let id = report.node.clone();
        if self.cancel.is_cancelled() {
            if let Some(runner) = self.services.commands {
                runner.stop_session(session);
            }
            report.status = NodeStatus::Cancelled;
            report
                .output
                .insert("status".into(), "cancelled".to_owned());
            report.error = Some(StepError::new(
                "cancelled",
                "cancelled while the terminal session started; it was stopped",
                false,
            ));
            return finished(report, vec![]);
        }
        if self.services.nested {
            let code = crate::terminal::codes::WAIT_UNAVAILABLE;
            report.status = NodeStatus::Failed;
            report.output.insert("errorCode".into(), code.to_owned());
            report.error = Some(StepError::new(
                code,
                format!(
                    "a workflow inside another cannot wait for terminal session {session}; it \
                     runs on in Terminals"
                ),
                false,
            ));
            return self.route_failure(report, on_error, &id);
        }
        paused(
            &id,
            report.started_ms,
            InteractionKind::TerminalSession { session, program },
        )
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
        (outputs, redactor, keys): (&Outputs, &Redactor, &NodeKeys<'_>),
    ) -> (Attempt, Option<crate::terminal::TerminalHandoff>) {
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
        // `steps.` references in the action's own parameters know which
        // outputs are sensitive, as mapped values do.
        let outputs = RunOutputs {
            outputs,
            executor: self,
        };
        let mut result = (self.run_action)(instance, parameters, working, &control, &outputs, keys)
            .map(|result| redactor.redact_result(result));
        let handoff = result
            .as_mut()
            .ok()
            .and_then(|result| result.terminal.take())
            .map(|handoff| *handoff);
        let late = begun.elapsed() > timeout;
        let mut attempt = classify(
            result,
            late,
            timeout,
            retry_safe,
            self.cancel.is_cancelled(),
        );
        // A session that started for an attempt that does not count (the
        // run was cancelled, or it came too late): nobody will wait for it.
        if attempt.0 != NodeStatus::Succeeded
            && let Some(crate::terminal::TerminalHandoff::Await { session, .. }) = &handoff
            && let Some(runner) = self.services.commands
        {
            runner.stop_session(*session);
        }
        // A terminal session that never started: no exit code, its launch
        // error.
        if attempt.0 == NodeStatus::Failed
            && let Some(crate::terminal::TerminalHandoff::LaunchFailed { code }) = &handoff
        {
            attempt.3.insert(
                "status".into(),
                crate::terminal::TerminalStatus::LaunchFailed
                    .as_str()
                    .to_owned(),
            );
            attempt.3.insert("errorCode".into(), code.clone());
        }
        (attempt, handoff)
    }

    /// A failed action continues through `error` if connected, through `out`
    /// with `Continue`, and otherwise fails the workflow.
    fn route_failure(&self, report: NodeReport, on_error: OnError, id: &NodeId) -> Outcome {
        if on_error == OnError::Ask && report.status == NodeStatus::Failed {
            // The user decides: retry (explicitly), continue or cancel.
            let (code, message) = report.error.as_ref().map_or_else(
                || ("action.failed".to_owned(), "the node failed".to_owned()),
                |e| (e.code.clone(), e.message.clone()),
            );
            return paused(
                id,
                report.started_ms,
                InteractionKind::Failure { code, message },
            );
        }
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
        let base = ResolutionContext {
            business_state: self.business_state(),
            revision: self.services.revision,
            trigger: self.services.trigger.cloned(),
            ..ResolutionContext::preview(self.profile.id)
                .with_project(context.project_id(), ProjectSource::Execution)
                .with_device(self.services.device.cloned())
                .with_workflow(self.workflow)
        };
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
        (redactor, sensitive): (&mut Redactor, &mut std::collections::BTreeSet<String>),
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
                other @ (MappingError::Text(_) | MappingError::Coded(..)) => other,
            })?;
            // A sensitive variable, or an earlier node's sensitive output
            // (a sensitive answer, input or action output): the key carries
            // the flag, so a handler that never passes such a value to a
            // program refuses it, and the node's report leaves it out.
            if resolved.1 || self.reads_sensitive_output(mapping) {
                collect_sensitive(mapping, &resolved.0, sources, redactor);
                sensitive.insert(key.clone());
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
                        // The mapped value is never repeated: it may be
                        // sensitive.
                        .map_err(|_| format!("`{key}` expects a whole number"))?,
                ),
                ParameterKind::Boolean => match text.trim() {
                    "true" => ParameterValue::Boolean(true),
                    "false" => ParameterValue::Boolean(false),
                    _ => {
                        return Err(format!("`{key}` expects true or false").into());
                    }
                },
                ParameterKind::Choice { .. } => ParameterValue::Choice(text),
                ParameterKind::Project => {
                    let project = self
                        .profile
                        .projects
                        .iter()
                        .find(|p| p.key.as_str() == text.trim())
                        .ok_or_else(|| format!("`{key}` names no project of this profile"))?;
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

/// The message of a node a test run did not run (it would have acted).
pub(crate) const TEST_SKIPPED: &str = "skipped (test)";

/// A comparison of two texts (`condition-not-a-number` when a numeric
/// comparison gets text that is not a number).
fn compare(left: &str, op: super::CompareOp, right: &str) -> Result<bool, MappingError> {
    use super::CompareOp as Op;
    if op.is_numeric() {
        let number = |text: &str| {
            text.trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| {
                    MappingError::Coded(
                        "condition-not-a-number",
                        "a side of the comparison is not a number".into(),
                    )
                })
        };
        let (left, right) = (number(left)?, number(right)?);
        return Ok(match op {
            Op::Lt => left < right,
            Op::Le => left <= right,
            Op::Gt => left > right,
            _ => left >= right,
        });
    }
    Ok(match op {
        Op::Eq => left == right,
        Op::Ne => left != right,
        Op::Contains => left.contains(right),
        Op::StartsWith => left.starts_with(right),
        Op::In => right.split(',').any(|item| item.trim() == left),
        Op::Lt | Op::Le | Op::Gt | Op::Ge => false,
    })
}

impl Executor<'_> {
    /// The ports a skipped question takes ([`super::interactive::skip_port`]).
    fn skip_ports(&self, id: &NodeId) -> Vec<Port> {
        let Some(NodeKind::Question(question)) = self.graph.node(id).map(|n| &n.kind) else {
            return vec![Port::Out];
        };
        let connected: std::collections::BTreeSet<Port> =
            self.graph.outgoing(id).map(|e| e.port).collect();
        super::interactive::skip_port(question, &connected)
            .into_iter()
            .collect()
    }

    /// What a node does to the computer or elsewhere, for Back: a Run
    /// Command node changes things; an action as its type declares; a
    /// sub-workflow, a loop and a transition with entry or exit actions
    /// may.
    fn node_effect(&self, id: &NodeId) -> super::ActionEffect {
        use super::ActionEffect;
        match self.graph.node(id).map(|n| &n.kind) {
            Some(
                NodeKind::Command(_)
                | NodeKind::Terminal(_)
                | NodeKind::Call { .. }
                | NodeKind::Loop { .. },
            ) => ActionEffect::Modifies,
            Some(NodeKind::Action { action, .. }) => self
                .profile
                .action(*action)
                .and_then(|instance| self.registry.definition(&instance.action_type))
                .map_or(ActionEffect::Modifies, |d| d.node.effect),
            Some(NodeKind::Transition { .. }) => {
                let actions = self
                    .profile
                    .workflow(self.workflow)
                    .and_then(|w| w.states.as_ref())
                    .is_some_and(|s| !s.on_enter.is_empty() || !s.on_exit.is_empty());
                if actions {
                    ActionEffect::Modifies
                } else {
                    ActionEffect::ReadOnly
                }
            }
            _ => ActionEffect::ReadOnly,
        }
    }

    /// Whether starting `id` is journalled: it acts, the run is not a
    /// test, and the run can pause (only such runs are continued after a
    /// restart).
    fn journalled(&self, id: &NodeId) -> bool {
        self.services.effects.is_some()
            && self.services.test.is_none()
            && self.graph.is_interactive()
            && self.node_effect(id) != super::ActionEffect::ReadOnly
    }

    /// Hands the journal a snapshot of the run now, with `in_flight` the
    /// acting nodes running.
    fn checkpoint(
        &self,
        state: &RunState,
        in_flight: &BTreeMap<NodeId, super::interactive::InFlight>,
    ) -> bool {
        let Some(journal) = self.services.effects else {
            return true;
        };
        let mut snapshot = self.snapshot_of(state);
        snapshot.in_flight = in_flight.values().cloned().collect();
        journal.checkpoint(self.services.execution, &snapshot)
    }

    /// A snapshot of the run as it is now (paused or not).
    fn snapshot_of(&self, state: &RunState) -> RunSnapshot {
        let mut snapshot = RunSnapshot {
            version: SNAPSHOT_VERSION,
            elapsed_ms: ms(state.start),
            initial: state.initial.clone(),
            taken: state.taken.clone(),
            contexts: state.contexts.clone(),
            variables: state.variables.clone(),
            initial_variables: state.initial_variables.clone(),
            outputs: state.outputs.clone(),
            reports: state.reports.clone(),
            waiting: state.waiting.clone(),
            captured: None,
            revision: self.services.revision,
            business_state: self.business_state(),
            checkpoints: state.checkpoints.clone(),
            in_flight: Vec::new(),
            test: self
                .services
                .test
                .map(|mode| super::test_mode::TestRun { mode: mode.clone() }),
        };
        self.forget_unread_private_data(&mut snapshot);
        snapshot
    }

    /// Leaves out of `snapshot` — which the agent stores until the run
    /// ends, and encrypted migration backups copy — the private data
    /// ([`super::Sensitivity::PrivateData`]: a response body, a command's
    /// output, a Website `fullUrl`) that nothing still needs (#692):
    ///
    /// * the node reports never keep it: what is shown and stored of them
    ///   ([`crate::history::safe_report`]) leaves it out anyway;
    /// * a node's outputs, and each checkpoint's, keep it only while a node
    ///   that may read it ([`WorkflowGraph::readers`]) has not run in that
    ///   state; a node that has run never runs again from it.
    ///
    /// Everything else, and private data a later node reads, is kept as it
    /// is: the run continues as it would have.
    fn forget_unread_private_data(&self, snapshot: &mut RunSnapshot) {
        let readers = self.graph.readers(self.profile, self.workflow);
        let private = |node: &NodeId, key: &str| {
            super::private_data_output(
                self.graph,
                self.profile,
                self.registry,
                &super::Reference {
                    node: node.clone(),
                    output: key.to_owned(),
                },
            )
        };
        let forget = |outputs: &mut Outputs, taken: &BTreeMap<NodeId, BTreeSet<Port>>| {
            for (node, values) in outputs.iter_mut() {
                values.retain(|key, _| {
                    !private(node, key)
                        || readers
                            .get(&super::Reference {
                                node: node.clone(),
                                output: key.clone(),
                            })
                            .is_some_and(|nodes| nodes.iter().any(|n| !taken.contains_key(n)))
                });
            }
        };
        forget(&mut snapshot.outputs, &snapshot.taken);
        for report in &mut snapshot.reports {
            report.output.retain(|key, _| !private(&report.node, key));
        }
        for checkpoint in &mut snapshot.checkpoints {
            forget(&mut checkpoint.outputs, &checkpoint.taken);
            for report in &mut checkpoint.reports {
                report.output.retain(|key, _| !private(&report.node, key));
            }
        }
    }

    /// In a test run: a node's mock, or a node that would act skipped
    /// (decision 8). `None`: the node runs.
    fn test_result(
        &self,
        id: &NodeId,
        effect: super::ActionEffect,
        started_ms: u64,
        on_error: OnError,
    ) -> Option<Outcome> {
        let test = self.services.test?;
        if let Some(outcome) = self.test_mock(id, started_ms, on_error) {
            return Some(outcome);
        }
        if effect != super::ActionEffect::ReadOnly && !test.allow_side_effects {
            let mut report = idle(id, NodeStatus::Skipped, started_ms);
            TEST_SKIPPED.clone_into(&mut report.message);
            return Some(finished(report, vec![Port::Out]));
        }
        None
    }

    /// The mock of `id` in a test run, as its outcome: its outputs (with
    /// `exitCode` when it names one), or its failure.
    fn test_mock(&self, id: &NodeId, started_ms: u64, on_error: OnError) -> Option<Outcome> {
        let mock = self.services.test?.mocks.get(id)?;
        if let Some(code) = &mock.fail {
            return Some(self.coded_failure(
                id,
                started_ms,
                (code, "the mock of this test run failed".into()),
                on_error,
            ));
        }
        let mut report = done(id, started_ms, "mocked (test)");
        report.output.clone_from(&mock.outputs);
        if let Some(exit_code) = mock.exit_code {
            report
                .output
                .insert("exitCode".into(), exit_code.to_string());
        }
        Some(finished(report, vec![Port::Out]))
    }

    /// A failure with a stable code, also given as the `errorCode` output:
    /// through `error` when connected, else as `on_error` says.
    fn coded_failure(
        &self,
        id: &NodeId,
        started_ms: u64,
        (code, message): (&str, String),
        on_error: OnError,
    ) -> Outcome {
        let mut report = idle(id, NodeStatus::Failed, started_ms);
        report.output.insert("errorCode".into(), code.to_owned());
        report.error = Some(StepError::new(code, message, false));
        self.route_failure(report, on_error, id)
    }

    /// A text shown to the user, its placeholders filled; never a
    /// sensitive value.
    #[allow(clippy::unused_self)] // A method of the run, like the other texts.
    fn shown_text(&self, template: &str, sources: &Sources<'_>) -> Result<String, MappingError> {
        if !template.contains("{{") {
            return Ok(template.to_owned());
        }
        let mapping = Mapping::Template {
            template: template.to_owned(),
        };
        let (text, sensitive) = resolve_text(&mapping, sources)?;
        if sensitive {
            return Err(MappingError::Text(
                "a sensitive value cannot be shown to the user".into(),
            ));
        }
        Ok(text)
    }

    /// Whether `mapping` puts an earlier node's sensitive output into its
    /// value, whole or inside a template.
    fn reads_sensitive_output(&self, mapping: &Mapping) -> bool {
        match mapping {
            Mapping::Output { reference, .. }
            | Mapping::Variable {
                reference: crate::variables::VariableRef::Step(reference),
                ..
            } => self.output_sensitive(reference),
            // A template that does not parse is refused when it is resolved.
            Mapping::Template { template } => crate::variables::references_in_expression(template)
                .unwrap_or_default()
                .iter()
                .any(|reference| {
                    matches!(reference, crate::variables::VariableRef::Step(step)
                            if self.output_sensitive(step))
                }),
            Mapping::Variable { .. } => false,
        }
    }

    /// Whether an earlier node's output is kept out of history.
    fn output_sensitive(&self, reference: &super::Reference) -> bool {
        let key = reference.output.as_str();
        if reference.node.as_str() == super::VARIABLES_NODE {
            return self
                .profile
                .workflow(self.workflow)
                .and_then(|w| w.variables.iter().find(|v| v.key == key))
                .is_some_and(|v| v.sensitive);
        }
        match self.graph.node(&reference.node).map(|n| &n.kind) {
            Some(NodeKind::Action { action, .. }) => self
                .profile
                .action(*action)
                .and_then(|instance| self.registry.definition(&instance.action_type))
                .and_then(|d| d.node.outputs.iter().find(|o| o.key == key))
                .is_some_and(|o| o.sensitive),
            Some(NodeKind::Trigger) => self
                .profile
                .workflow(self.workflow)
                .and_then(|w| w.inputs.iter().find(|i| i.key == key))
                .is_some_and(|i| i.sensitive),
            Some(NodeKind::Call { workflow, .. }) => self
                .profile
                .workflow(*workflow)
                .and_then(|w| w.outputs.iter().find(|o| o.key == key))
                .is_some_and(|o| o.sensitive),
            Some(kind) => super::interactive_outputs(kind)
                .iter()
                .find(|o| o.key == key)
                .is_some_and(|o| o.sensitive),
            None => false,
        }
    }

    /// The text a source of options holds and whether it is sensitive;
    /// `None` when it has no value (the producing node did not succeed).
    fn source_text(
        &self,
        id: &NodeId,
        source: &super::decision::ChoiceSource,
        sources: &Sources<'_>,
    ) -> Result<String, MappingError> {
        self.source_value(source, sources)?
            .map(|(text, _)| text)
            .ok_or_else(|| {
                MappingError::Coded(
                    "choice-source-missing",
                    format!("the source of `{id}` has no value"),
                )
            })
    }

    fn source_value(
        &self,
        source: &super::decision::ChoiceSource,
        sources: &Sources<'_>,
    ) -> Result<Option<(String, bool)>, MappingError> {
        Ok(match source {
            super::decision::ChoiceSource::Output { reference } => {
                lookup(sources.outputs, reference)
                    .map(|text| (text.clone(), self.output_sensitive(reference)))
            }
            super::decision::ChoiceSource::Variable { reference } => {
                let mapping = Mapping::Variable {
                    reference: reference.clone(),
                    default: None,
                };
                match resolve_text(&mapping, sources) {
                    Ok(value) => Some(value),
                    Err(MappingError::Reference(error))
                        if matches!(
                            error.problem,
                            crate::variables::ReferenceProblem::Missing(_)
                        ) =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                }
            }
        })
    }

    /// A Dynamic Choice's options, or what the node does instead: `empty`,
    /// `error`, or a failure (decision 4: a sensitive source only with
    /// the node's explicit flag).
    fn dynamic_options(
        &self,
        id: &NodeId,
        choice: &super::decision::DynamicChoice,
        sources: &Sources<'_>,
        started_ms: u64,
    ) -> Result<Result<Vec<super::decision::DynamicOption>, Outcome>, MappingError> {
        let fail = |code: &'static str, message: String| {
            self.coded_failure(id, started_ms, (code, message), OnError::Stop)
        };
        let Some((text, sensitive)) = self.source_value(&choice.options.source, sources)? else {
            return Ok(Err(fail(
                "choice-source-missing",
                "the source of the options has no value: the node that provides it did not succeed"
                    .into(),
            )));
        };
        // The flag admits only private data a program or service returned
        // (a command's output, a response body); a secret (a sensitive
        // answer, variable, input, called workflow's or plugin's output)
        // is never shown, whatever the node allows.
        let private_data = matches!(
            &choice.options.source,
            super::decision::ChoiceSource::Output { reference }
                if super::private_data_output(self.graph, self.profile, self.registry, reference)
        );
        if sensitive && !(private_data && choice.shows_sensitive_source) {
            let mut outcome = fail(
                "choice-sensitive-source",
                "the options come from a value kept out of history; the node does not allow showing it"
                    .into(),
            );
            // Never routed: it is the workflow's configuration.
            outcome.ports.clear();
            outcome.fails_workflow = true;
            return Ok(Err(outcome));
        }
        match super::decision::read_options(&choice.options, &text) {
            Ok(options) => Ok(Ok(options)),
            Err(super::decision::ChoiceError::Empty)
                if self.graph.outgoing(id).any(|e| e.port == Port::Empty) =>
            {
                Ok(Err(finished(
                    done(id, started_ms, "no options"),
                    vec![Port::Empty],
                )))
            }
            Err(error) => Ok(Err(fail(error.code(), error.to_string()))),
        }
    }

    /// A paused node the user answered: run it (and how), or what it does
    /// at once. `None` when the answer does not fit (it keeps waiting).
    #[allow(clippy::too_many_lines)] // One arm per kind of pause and answer.
    fn continue_paused(&self, id: &NodeId, state: &mut RunState) -> Option<Continued> {
        let answer = self.answer(id)?;
        let interaction = state.waiting.get(id)?;
        let accepted = interaction.accept(answer).ok()?;
        let kind = interaction.kind.clone();
        state.waiting.remove(id);
        let started_ms = ms(state.start);
        let error_connected = self.graph.outgoing(id).any(|e| e.port == Port::Error);
        let ended = |code: &str, message: &str| {
            let mut report = idle(id, NodeStatus::Failed, started_ms);
            report.output.insert("errorCode".into(), code.to_owned());
            report.error = Some(StepError::new(code, message, false));
            report
        };
        Some(match (kind, answer) {
            (InteractionKind::ConfirmAction { .. }, _) if accepted.port == Port::Out => {
                Continued::Run(Go {
                    confirmed: true,
                    consented: false,
                })
            }
            // Declined: the error path when there is one; else the branch
            // ends here, without failing the run.
            (InteractionKind::ConfirmAction { .. }, _) => Continued::Done(Box::new(finished(
                ended("declined", "the user declined"),
                if error_connected {
                    vec![Port::Error]
                } else {
                    vec![]
                },
            ))),
            (InteractionKind::Consent { .. }, Answer::Consent { allow: true }) => {
                Continued::Run(Go {
                    confirmed: true,
                    consented: true,
                })
            }
            (InteractionKind::Consent { .. }, _) => {
                let mut outcome = finished(
                    ended("command-not-allowed", "the user did not allow the program"),
                    vec![],
                );
                if error_connected {
                    outcome.ports = vec![Port::Error];
                } else {
                    outcome.fails_workflow = true;
                }
                Continued::Done(Box::new(outcome))
            }
            (
                InteractionKind::Failure { .. } | InteractionKind::Interrupted { .. },
                Answer::Retry,
            ) => Continued::Run(Go {
                confirmed: true,
                consented: false,
            }),
            (InteractionKind::Failure { code, message }, _) => {
                let mut report = idle(id, NodeStatus::Failed, started_ms);
                report.output.insert("errorCode".into(), code.clone());
                report.error = Some(StepError::new(&code, message, false));
                Continued::Done(Box::new(finished(
                    report,
                    vec![if error_connected {
                        Port::Error
                    } else {
                        Port::Out
                    }],
                )))
            }
            // The terminal session ended: its result decides (an exit code
            // like a command's); the user continuing goes on through `out`.
            (
                InteractionKind::TerminalSession { session, .. },
                Answer::SessionEnded { exit_code },
            ) => {
                let result = crate::terminal::TerminalResult {
                    exit_code: Some(i64::from(*exit_code)),
                    status: if *exit_code == 0 {
                        crate::terminal::TerminalStatus::Succeeded
                    } else {
                        crate::terminal::TerminalStatus::Failed
                    },
                    ..crate::terminal::TerminalResult::lost(session)
                };
                let mut outputs = accepted.outputs;
                outputs.insert("session".into(), session.to_string());
                self.session_ended(id, result, outputs, started_ms)?
            }
            (InteractionKind::TerminalSession { .. }, Answer::SessionFinished { result }) => {
                self.session_ended(id, result.clone(), accepted.outputs, started_ms)?
            }
            (InteractionKind::TerminalSession { .. }, _) => {
                let mut report = done(id, started_ms, "continued while the session ran");
                report.output = accepted.outputs;
                // `terminal.run` in wait mode: its own outputs, its action.
                if let Some(NodeKind::Action { action, .. }) = self.graph.node(id).map(|n| &n.kind)
                {
                    report.output.remove("ended");
                    report.action = Some(*action);
                }
                Continued::Done(Box::new(finished(report, vec![Port::Out])))
            }
            (InteractionKind::Interrupted { .. }, _) => {
                let mut report = done(id, started_ms, "marked as done after an interruption");
                report.output = accepted.outputs;
                Continued::Done(Box::new(finished(report, vec![Port::Out])))
            }
            _ => return None,
        })
    }

    /// A waited-for terminal session ended (an Interactive Terminal's, or a
    /// `terminal.run` in wait mode): succeeded goes on through `out`; every
    /// other end is a failure with its `errorCode` (`command-exit`,
    /// `terminal-signal`, `terminal-cancelled`, `terminal-lost`), through
    /// `error` when connected, else as the node's error policy says. An
    /// Interactive Terminal's session the user stopped or closed asks
    /// instead.
    fn session_ended(
        &self,
        id: &NodeId,
        result: crate::terminal::TerminalResult,
        mut outputs: BTreeMap<String, String>,
        started_ms: u64,
    ) -> Option<Continued> {
        let (result, on_error, action) = match self.graph.node(id).map(|n| &n.kind) {
            // The user stopped or closed an Interactive Terminal's session:
            // the run asks (retry or mark as done), as decided for it
            // (D-L2); only `terminal.run` reports these as results.
            Some(NodeKind::Terminal(_))
                if matches!(
                    result.status,
                    crate::terminal::TerminalStatus::Cancelled
                        | crate::terminal::TerminalStatus::Lost
                ) =>
            {
                return Some(Continued::Done(Box::new(paused(
                    id,
                    started_ms,
                    InteractionKind::Interrupted {
                        effect: super::ActionEffect::Modifies,
                    },
                ))));
            }
            Some(NodeKind::Terminal(command)) => (
                result.accepting(&|code| command.accepts(code)),
                command.policy.on_error,
                None,
            ),
            Some(NodeKind::Action { action, policy, .. }) => {
                // Only an Interactive Terminal says whether it ended.
                outputs.remove("ended");
                (
                    result.accepting(&crate::terminal::exit_zero),
                    policy.on_error,
                    Some(*action),
                )
            }
            _ => return None,
        };
        // The node's own accepted codes may change the status.
        outputs.extend(result.outputs());
        if result.status.error_code().is_none() {
            outputs.remove("errorCode");
        }
        if result.status == crate::terminal::TerminalStatus::Succeeded {
            let mut report = done(id, started_ms, &result.message());
            report.output = outputs;
            report.action = action;
            return Some(Continued::Done(Box::new(finished(report, vec![Port::Out]))));
        }
        let code = result
            .status
            .error_code()
            .unwrap_or(crate::terminal::codes::LOST);
        let mut outcome = self.coded_failure(id, started_ms, (code, result.message()), on_error);
        outcome.report.output.extend(outputs);
        outcome.report.action = action;
        Some(Continued::Done(Box::new(outcome)))
    }

    /// A Run Command node (design D7): the argv from its mapping, checked
    /// for what can be told here, then run by the runner, which applies
    /// this computer's policy (commands allowed, allow-list, consent,
    /// denied classes, audit). With `terminal` (an Interactive Terminal
    /// node) the runner starts it as a terminal session instead and the
    /// run waits until the session ends or the user continues.
    #[allow(clippy::too_many_lines)] // The checks in the order they apply.
    fn run_command(
        &self,
        id: &NodeId,
        command: &super::command::CommandNode,
        sources: &Sources<'_>,
        started_ms: u64,
        (go, terminal): (Go, bool),
    ) -> Outcome {
        use super::command::{
            CommandOutcome, CommandRequest, MAX_COMMAND_ITEM_CHARS, MAX_COMMAND_ITEMS,
        };
        let on_error = command.policy.on_error;
        let fail = |code: &str, message: String| {
            self.coded_failure(id, started_ms, (code, message), on_error)
        };
        // No node output with a line break becomes extra arguments (M1),
        // and no variable's either (OD-6).
        if let Some(reference) = output_line_break(&command.command, sources)
            .or_else(|| super::mapping::variable_line_break(&command.command, sources))
        {
            return fail(
                "command-line-break",
                format!("{{{{ {reference} }}}} has a line break, which would add arguments"),
            );
        }
        let secret = || {
            fail(
                "command-secret",
                "a secret or sensitive value cannot be part of a command".into(),
            )
        };
        let resolved = match resolve_value(&command.command, sources) {
            // A sensitive value would be readable by other programs on
            // this computer (the process list) and by whatever the
            // program logs.
            Ok((_, true)) => return secret(),
            Ok((resolved, false)) => resolved,
            Err(error) => return fail(error.code(), error.message()),
        };
        let reads = reads_a_value(&command.command);
        let items: Vec<String> = match resolved {
            Resolved::Value(crate::variables::VariableValue::Argv(items)) => items,
            Resolved::Value(crate::variables::VariableValue::SecretRef(_)) => return secret(),
            Resolved::Value(value) => match value.render_text() {
                Some(text) => lines(&text),
                None => {
                    return fail(
                        "reference-type",
                        format!("a {} value cannot be a command", value.value_type().name()),
                    );
                }
            },
            Resolved::Text(text) => lines(&text),
        };
        let Some((program, args)) = items.split_first() else {
            return fail("command-empty", "the command names no program".into());
        };
        if items.len() > MAX_COMMAND_ITEMS
            || items
                .iter()
                .any(|i| i.chars().count() > MAX_COMMAND_ITEM_CHARS || i.contains('\0'))
        {
            return fail(
                "invalid-arguments",
                format!(
                    "a command has at most {MAX_COMMAND_ITEMS} items of at most {MAX_COMMAND_ITEM_CHARS} characters"
                ),
            );
        }
        let working_directory = match &command.working_directory {
            Some(mapping) => match resolve_text(mapping, sources) {
                Ok((_, true)) => return secret(),
                // A folder from a variable or an earlier step that is
                // empty here is no folder: the runner would take it for an
                // unset one and run the command in the home folder, which
                // nobody chose (as `terminal.run` refuses it too).
                Ok((text, false)) if text.trim().is_empty() && reads_a_value(mapping) => {
                    let named = mapping
                        .references()
                        .ok()
                        .and_then(|references| references.into_iter().next())
                        .map_or_else(String::new, |reference| format!(" ({{{{ {reference} }}}})"));
                    return fail(
                        "command-invalid-folder",
                        format!(
                            "the working folder{named} is empty here; the command never runs in \
                             another folder in its place: give it a value or leave the working \
                             folder empty for the home folder"
                        ),
                    );
                }
                Ok((text, false)) => Some(text),
                Err(error) => return fail(error.code(), error.message()),
            },
            None => None,
        };
        if let Some(confirm) = &command.confirm
            && !go.confirmed
        {
            return match self.shown_text(&confirm.prompt, sources) {
                Ok(prompt) => paused(
                    id,
                    started_ms,
                    InteractionKind::ConfirmAction {
                        prompt,
                        // The program, never its arguments.
                        target: program.clone(),
                    },
                ),
                Err(error) => fail(error.code(), error.message()),
            };
        }
        // A mocked exit code outside the accepted ones fails like the
        // command would.
        if let Some(mock) = self.services.test.and_then(|t| t.mocks.get(id))
            && mock.fail.is_none()
            && let Some(exit_code) = mock.exit_code
            && !command.accepts(exit_code)
        {
            let mut outcome = fail(
                "command-exit",
                format!("the command exited with {exit_code} (mocked)"),
            );
            for (key, value) in &mock.outputs {
                outcome
                    .report
                    .output
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
            outcome
                .report
                .output
                .insert("exitCode".into(), exit_code.to_string());
            return outcome;
        }
        let effect = super::ActionEffect::Modifies;
        if let Some(outcome) = self.test_result(id, effect, started_ms, on_error) {
            return outcome;
        }
        let Some(runner) = self.services.commands else {
            return if terminal {
                fail(
                    crate::terminal::codes::UNAVAILABLE,
                    "terminal sessions run only in the DeckPilot agent".into(),
                )
            } else {
                fail(
                    "command-unavailable",
                    "commands run only in the DeckPilot agent".into(),
                )
            };
        };
        let request = CommandRequest {
            workflow: self.workflow,
            execution: self.services.execution,
            node: id.clone(),
            program: program.clone(),
            args: args.to_vec(),
            working_directory,
            timeout_seconds: command.timeout_seconds(),
            max_output_bytes: command.max_output_bytes(),
            interpolated: reads,
            consented: go.consented,
        };
        let outcome = if terminal {
            runner.start_session(&request, self.cancel)
        } else {
            runner.run(&request, self.cancel)
        };
        match outcome {
            CommandOutcome::SessionStarted { session } if terminal => paused(
                id,
                started_ms,
                InteractionKind::TerminalSession {
                    session,
                    program: program.clone(),
                },
            ),
            CommandOutcome::SessionStarted { .. } => fail(
                "command-failed",
                "the runner started a session for a command".into(),
            ),
            CommandOutcome::Finished {
                exit_code,
                stdout,
                stderr,
                truncated,
                timed_out,
                duration_ms,
            } => {
                let output = BTreeMap::from([
                    ("exitCode".to_owned(), exit_code.to_string()),
                    ("stdout".to_owned(), stdout),
                    ("stderr".to_owned(), stderr),
                    ("truncated".to_owned(), truncated.to_string()),
                    ("timedOut".to_owned(), timed_out.to_string()),
                    ("durationMs".to_owned(), duration_ms.to_string()),
                ]);
                if !timed_out && command.accepts(exit_code) {
                    let mut report = done(id, started_ms, &format!("exited with {exit_code}"));
                    report.output = output;
                    return finished(report, vec![Port::Out]);
                }
                let (code, message) = if timed_out {
                    ("timeout", "the command ran out of time".to_owned())
                } else {
                    (
                        "command-exit",
                        format!("the command exited with {exit_code}"),
                    )
                };
                let mut report = idle(id, NodeStatus::Failed, started_ms);
                report.output = output;
                report.output.insert("errorCode".into(), code.to_owned());
                report.error = Some(StepError::new(code, message, false));
                self.route_failure(report, on_error, id)
            }
            // Also after a consent: the program found now is not the file
            // the user allowed (it changed meanwhile), so they are asked
            // about this one.
            CommandOutcome::NeedsConsent {
                executable,
                working_directory,
            } => paused(
                id,
                started_ms,
                InteractionKind::Consent {
                    executable,
                    working_directory,
                },
            ),
            CommandOutcome::Refused { code, message }
            | CommandOutcome::Failed { code, message } => fail(&code, message),
        }
    }

    /// A Build URL node (design D10).
    fn build_url_node(
        &self,
        id: &NodeId,
        build: &super::url::BuildUrl,
        sources: &Sources<'_>,
        started_ms: u64,
    ) -> Outcome {
        let fail = |code: &str, message: String| {
            self.coded_failure(id, started_ms, (code, message), OnError::Stop)
        };
        let mut sensitive = false;
        let mut text = |mapping: &Mapping| -> Result<String, MappingError> {
            let (value, secret) = resolve_text(mapping, sources)?;
            sensitive |= secret;
            Ok(value)
        };
        let parts = (|| -> Result<_, MappingError> {
            let base = text(&build.base)?;
            let segments = build
                .path
                .iter()
                .map(&mut text)
                .collect::<Result<Vec<_>, _>>()?;
            let query = build
                .query
                .iter()
                .map(|q| Ok((q.name.clone(), text(&q.value)?)))
                .collect::<Result<Vec<_>, MappingError>>()?;
            let fragment = build.fragment.as_ref().map(&mut text).transpose()?;
            Ok((base, segments, query, fragment))
        })();
        let (base, segments, query, fragment) = match parts {
            Ok(parts) => parts,
            Err(error) => return fail(error.code(), error.message()),
        };
        if sensitive {
            return fail(
                "url-sensitive",
                "a URL cannot contain a value kept out of history".into(),
            );
        }
        match super::url::build(
            &base,
            build.allow_http,
            &segments,
            &query,
            fragment.as_deref(),
        ) {
            Ok(url) => {
                let mut report = done(id, started_ms, "built the URL");
                report.output.insert("url".into(), url);
                finished(report, vec![Port::Out])
            }
            Err(error) => fail(error.code(), error.to_string()),
        }
    }

    /// A State Transition node (design D12).
    fn transition_node(
        &self,
        id: &NodeId,
        to: &str,
        context: &ActiveProjectContext,
        outputs: &Outputs,
        started_ms: u64,
    ) -> Outcome {
        let fail = |code: &str, message: String| {
            self.coded_failure(id, started_ms, (code, message), OnError::Stop)
        };
        let Some(states) = self
            .profile
            .workflow(self.workflow)
            .and_then(|w| w.states.as_ref())
        else {
            return fail(
                "transition-not-allowed",
                "the workflow declares no states".into(),
            );
        };
        let current = self
            .business_state()
            .unwrap_or_else(|| states.initial.clone());
        let mut allowed = false;
        for transition in states.transitions_between(&current, to) {
            let holds = match &transition.when {
                Some(predicate) => match self.evaluate(predicate, context, outputs) {
                    Ok(holds) => holds,
                    Err(error) => return fail(error.code(), error.message()),
                },
                None => true,
            };
            if holds {
                allowed = true;
                break;
            }
        }
        if !allowed {
            return fail(
                "transition-not-allowed",
                format!("the workflow allows no transition from `{current}` to `{to}` now"),
            );
        }
        let mut working = context.clone();
        for action in [states.on_exit.get(&current), states.on_enter.get(to)]
            .into_iter()
            .flatten()
        {
            let run = (self.run_nested)(*action, &BTreeMap::new(), &mut working, self.cancel);
            if !matches!(
                run,
                Ok(NestedRun {
                    status: RunStatus::Succeeded,
                    ..
                })
            ) {
                return fail(
                    "transition-action-failed",
                    "an entry or exit action of the state did not succeed".into(),
                );
            }
        }
        *self
            .business
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(to.to_owned());
        let label = states.state(to).map_or(to, |s| s.label.as_str());
        let mut report = done(id, started_ms, &format!("now {label}"));
        report.output.insert("state".into(), to.to_owned());
        report.output.insert("previous".into(), current);
        finished(report, vec![Port::Out])
    }
}

/// Whether `mapping` takes its value from a reference (a variable or an
/// earlier node's output) rather than from text written as it is.
fn reads_a_value(mapping: &Mapping) -> bool {
    !matches!(mapping, Mapping::Template { template } if !template.contains("{{"))
}

/// The items of a command written one per line: line breaks split, a
/// trailing `\r` is dropped, blank lines are left out.
fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

/// Milliseconds since the Unix epoch.
fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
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
        pause: None,
    }
}

/// The nodes whose latest report says they succeeded.
pub(crate) fn succeeded_in(reports: &[NodeReport]) -> BTreeSet<NodeId> {
    let mut succeeded = BTreeSet::new();
    for report in reports {
        if report.status == NodeStatus::Succeeded {
            succeeded.insert(report.node.clone());
        } else {
            succeeded.remove(&report.node);
        }
    }
    succeeded
}

/// The node pauses with `kind`; it runs (or resolves) when answered.
fn paused(id: &NodeId, started_ms: u64, kind: InteractionKind) -> Outcome {
    let mut outcome = finished(idle(id, NodeStatus::Skipped, started_ms), vec![]);
    outcome.pause = Some(kind);
    outcome
}

/// The outcome of one attempt: status, error, message and outputs.
type Attempt = (
    NodeStatus,
    Option<StepError>,
    String,
    BTreeMap<String, String>,
);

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
) -> Attempt {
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
