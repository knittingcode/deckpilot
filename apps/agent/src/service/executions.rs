//! Workflows running in the background.
//!
//! A run gets an [`ExecutionId`] and executes on its own thread against a
//! snapshot of the active profile, the machine configuration and the
//! project selection, so the agent keeps serving devices and clients while
//! it runs, and no configuration app has to be open. Progress comes back to
//! the agent task as [`Command::Execution`] and goes out to subscribers as
//! execution events.
//!
//! - **Project context.** A run starts with the active project of the moment
//!   as its own context and changes only that (see `deckpilot_core::graph`);
//!   other runs never see its changes. Only a workflow whose project scope is
//!   `application` (a permission per workflow) changes the active project,
//!   when it ends, and only by compare-and-set: if the active profile or
//!   project changed during the run — by the user, a device or another run —
//!   the change is not made and the run records why. The Projects module
//!   must be enabled. What happened is recorded as the run's
//!   `ProjectOutcome`.
//! - **Concurrency.** A workflow runs at most once at a time; at most
//!   [`MAX_RUNNING`] workflows run together.
//! - **Cancellation** stops a run between nodes (see
//!   [`deckpilot_core::graph`]); locking the configuration cancels every run.
//! - **History.** Records are written when a run starts and when it ends.
//!   A record still marked running when the database is opened belongs to
//!   an agent that stopped: it is marked interrupted. Records written while
//!   the database is locked are kept in memory until it opens again.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use deckpilot_core::graph::{CancellationToken, ExecutionEvent, GraphReport};
use deckpilot_core::{
    ActiveProjectContext, Engine, EngineError, ExecutionId, ExecutionRecord, ExecutionState,
    ExecutionSummary, ExecutionTrigger, Profile, ProjectId, ProjectOutcome, ProjectScope,
    WorkflowId, WorkflowRefusal, safe_event, safe_report,
};
use deckpilot_ipc::{AgentEvent, ErrorCode, IpcError, MAX_EXECUTION_LIST, Response, SecurityState};
use deckpilot_storage::executions::{ExecutionQuery, Retention};
use tokio::sync::oneshot;
use tracing::{info, warn};

use super::work_session::{RunEnd, RunPurpose};
use super::{Agent, Command, WORKFLOW_SUMMARY_WINDOW, engine_error, failed, locked, storage_error};

/// How long a cancelled run may take to stop by default.
pub(crate) const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Workflows that may run at the same time.
pub(crate) const MAX_RUNNING: usize = 4;
/// Executions listed when a client does not ask for a number.
const DEFAULT_LIST: usize = 50;
/// Records kept in memory while the database is locked.
const MAX_UNSAVED: usize = 100;
const INTERRUPTED: &str = "the agent stopped before the workflow finished";

pub(super) type Waiter = oneshot::Sender<Result<Response, IpcError>>;

/// Sent from a run's thread to the agent task.
#[derive(Debug)]
pub(crate) enum ExecutionUpdate {
    Event {
        execution: ExecutionId,
        event: ExecutionEvent,
    },
    Finished {
        execution: ExecutionId,
        outcome: Result<GraphReport, IpcError>,
        /// The run's project selection at the end.
        context: ActiveProjectContext,
    },
}

pub(super) struct Running {
    pub(super) record: ExecutionRecord,
    pub(super) cancel: CancellationToken,
    /// `runWorkflow` requests, answered when the run ends.
    pub(super) waiters: Vec<Waiter>,
    /// What the run executes with, to make its reports safe.
    pub(super) profile: Arc<Profile>,
    pub(super) engine: Arc<Engine>,
    /// The project selection when the run started.
    pub(super) start_project: Option<ProjectId>,
    /// Whether the run may change the active project.
    pub(super) scope: ProjectScope,
    /// When cancellation was requested.
    pub(super) cancel_requested: Option<std::time::Instant>,
    /// What a work session started the run for; its end is handed to the
    /// work session service.
    pub(super) purpose: Option<RunPurpose>,
    /// What started the run, kept when it pauses.
    pub(super) origin: deckpilot_core::RunOrigin,
    /// The project data it started with (decision OD-5), stored with it
    /// when it pauses so it continues with the same values.
    pub(super) captured: Option<deckpilot_core::graph::CapturedContext>,
    /// What started it (`workflow.trigger.…`), frozen for the run and
    /// stored with it when it pauses.
    pub(super) trigger: deckpilot_core::TriggerContext,
}

#[derive(Default)]
pub(crate) struct Executions {
    pub(super) running: Vec<(ExecutionId, Running)>,
    /// Records not written yet because the database was locked.
    pub(super) unsaved: Vec<ExecutionRecord>,
    pub(super) retention: Retention,
}

impl Executions {
    /// How many workflows are running.
    pub(crate) fn running_count(&self) -> usize {
        self.running.len()
    }
}

impl std::fmt::Debug for Executions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Executions")
            .field("running", &self.running.len())
            .field("unsaved", &self.unsaved.len())
            .finish_non_exhaustive()
    }
}

impl Executions {
    pub(super) fn get(&self, id: ExecutionId) -> Option<&Running> {
        self.running.iter().find(|(i, _)| *i == id).map(|(_, r)| r)
    }

    pub(super) fn get_mut(&mut self, id: ExecutionId) -> Option<&mut Running> {
        self.running
            .iter_mut()
            .find(|(i, _)| *i == id)
            .map(|(_, r)| r)
    }

    pub(super) fn take(&mut self, id: ExecutionId) -> Option<Running> {
        let index = self.running.iter().position(|(i, _)| *i == id)?;
        Some(self.running.remove(index).1)
    }

    fn keep_unsaved(&mut self, record: &ExecutionRecord) {
        self.unsaved.retain(|r| r.summary.id != record.summary.id);
        self.unsaved.push(record.clone());
        if self.unsaved.len() > MAX_UNSAVED {
            // Drop the oldest finished record; running ones stay.
            if let Some(index) = self
                .unsaved
                .iter()
                .position(|r| r.summary.state.is_finished())
            {
                self.unsaved.remove(index);
            }
        }
    }

    /// How far the running run of `workflow` is, in percent of its nodes
    /// (0 until it knows its nodes); `None` if it is not running.
    pub(super) fn progress_of(&self, workflow: WorkflowId) -> Option<u8> {
        let (_, run) = self
            .running
            .iter()
            .find(|(_, run)| run.record.summary.workflow == workflow)?;
        let summary = &run.record.summary;
        let percent = (u64::from(summary.completed_nodes) * 100)
            .checked_div(u64::from(summary.total_nodes))
            .unwrap_or(0)
            .min(100);
        Some(u8::try_from(percent).unwrap_or(100))
    }

    /// Ids of runs that are not over yet, or whose final record is not
    /// written yet.
    fn pending_ids(&self) -> Vec<ExecutionId> {
        self.running
            .iter()
            .map(|(id, _)| *id)
            .chain(self.unsaved.iter().map(|r| r.summary.id))
            .collect()
    }
}

impl Agent {
    pub(super) fn now_ms(&self) -> u64 {
        (self.options.clock)()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    /// Starts `workflow` of the active profile in the background.
    pub(super) fn start_execution(
        &mut self,
        workflow: WorkflowId,
        trigger: ExecutionTrigger,
    ) -> Result<ExecutionSummary, IpcError> {
        self.start_execution_with(workflow, trigger, super::triggers::Launch::default())
    }

    /// Whether a run of `workflow` is not over yet.
    pub(super) fn is_running(&self, workflow: WorkflowId) -> bool {
        self.executions
            .running
            .iter()
            .any(|(_, r)| r.record.summary.workflow == workflow)
    }

    /// [`Agent::start_execution`] with input values and the trigger's
    /// details (schedules, lifecycle events).
    #[allow(clippy::too_many_lines)] // One start path: checks, record, thread, announcements.
    pub(super) fn start_execution_with(
        &mut self,
        workflow: WorkflowId,
        trigger: ExecutionTrigger,
        launch: super::triggers::Launch,
    ) -> Result<ExecutionSummary, IpcError> {
        if self.security != SecurityState::Unlocked {
            return Err(locked());
        }
        let mut launch = launch;
        let test = launch.test.take();
        // A test run runs its own definition (the draft or a revision) in
        // today's profile; a disabled workflow may be tested.
        let tested_profile = if let Some((definition, _)) = &test {
            Some(self.tested_profile(workflow, definition, &launch.inputs)?)
        } else {
            self.check_start(workflow, trigger, &launch.inputs)?;
            None
        };
        let profile = match &tested_profile {
            Some(profile) => profile,
            None => self
                .runtime
                .profile()
                .ok_or_else(|| engine_error(&EngineError::NoActiveProfile))?,
        };
        let definition = profile
            .workflow(workflow)
            .ok_or_else(|| engine_error(&EngineError::UnknownWorkflow(workflow)))?;
        let engine = self.runtime.shared_engine();
        let id = ExecutionId::new();
        let scope = definition.effective_project_scope(profile, engine.registry());
        let mut record = ExecutionRecord::start(id, definition, profile, trigger, self.now_ms());
        // The revision new runs start on (decision 1); a test run of a
        // draft has none.
        let revision = test
            .is_none()
            .then(|| {
                self.store
                    .as_ref()?
                    .head_revision(profile.id, workflow)
                    .ok()?
            })
            .flatten();
        record.summary.revision = revision;
        record.summary.test = test.is_some();
        // What started it, frozen for the run: the key a press captured,
        // else the trigger's kind without a key.
        let started_by = launch
            .trigger
            .take()
            .unwrap_or_else(|| deckpilot_core::TriggerContext::of(trigger));
        let extras = RunExtras {
            revision,
            test: test.map(|(_, mode)| mode),
            trigger: Some(started_by.clone()),
        };
        // What its actions see as the run's origin (plugins: `run.context`,
        // and whether `url.open` may open a page).
        let origin = deckpilot_core::RunOrigin::Workflow {
            cause: deckpilot_core::WorkflowCause::of(trigger, launch.detail.as_deref()),
        };
        record.summary.trigger_detail = launch.detail;
        let profile = Arc::new(profile.clone());
        // The run holds this profile (its project variables and
        // repositories) and this computer's folders as they are now; a
        // pause stores them with it.
        let captured = deckpilot_core::graph::CapturedContext::capture(
            &profile,
            self.runtime.machine(),
            i64::try_from(self.now_ms()).unwrap_or(i64::MAX),
        );
        let context = self
            .runtime
            .project_context()
            .cloned()
            .unwrap_or_else(|| ActiveProjectContext::new(&profile));
        let start_project = context.project_id();
        record.summary.initial_project = start_project;
        record.summary.project_scope = Some(scope);
        let cancel = CancellationToken::new();
        let purpose = launch.purpose;
        self.begin_run_effects(id, workflow);
        spawn_run(
            id,
            workflow,
            engine.clone(),
            profile.clone(),
            self.runtime.machine().clone(),
            context,
            RunStart::New(launch.inputs),
            origin,
            cancel.clone(),
            self.handle.commands.clone(),
            extras,
        )
        .map_err(|error| failed(format!("cannot start the workflow: {error}")))?;

        info!(workflow = %record.summary.workflow_name, execution = %id, ?trigger, "workflow started");
        self.persist_execution(&record);
        let summary = record.summary.clone();
        self.executions.running.push((
            id,
            Running {
                record,
                cancel,
                waiters: Vec::new(),
                profile,
                engine,
                start_project,
                scope,
                cancel_requested: None,
                purpose,
                origin,
                captured: Some(captured),
                trigger: started_by,
            },
        ));
        // Started from a key of a folder: the folder waits for the whole
        // run, not for its first step.
        if let Some(hold) = self.hold_folder_for_run() {
            self.folder_runs.executions.insert(id, hold);
        }
        // From a key of a device that went back to work: its return
        // session waits for the run's end (`calls.rs`).
        self.calls_execution_started(id);
        let _ = self.handle.events.send(AgentEvent::ExecutionStarted {
            execution: summary.clone(),
        });
        self.publish_execution_context(id, start_project);
        // Keys bound to the workflow show that it runs.
        self.render_all();
        Ok(summary)
    }

    /// Whether `workflow` may start now for `trigger`. Every start
    /// re-resolves what the key or the app named: nothing is cached in a
    /// binding. Refusals carry a stable reason (`WorkflowRefusal::code`)
    /// the caller reports.
    fn check_start(
        &self,
        workflow: WorkflowId,
        trigger: ExecutionTrigger,
        inputs: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), IpcError> {
        let refused = |error: IpcError, refusal: WorkflowRefusal| error.with_reason(refusal.code());
        let profile = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&EngineError::NoActiveProfile))?;
        let scope = self.runtime.workflow_scope();
        let Some(definition) = profile.workflow(workflow) else {
            let refusal = scope
                .refusal(profile, None, workflow)
                .unwrap_or(WorkflowRefusal::Missing);
            return Err(refused(
                engine_error(&EngineError::UnknownWorkflow(workflow)),
                refusal,
            ));
        };
        // A disabled workflow keeps its keys and triggers; nothing starts
        // it (protocol 26).
        if !definition.enabled {
            return Err(refused(
                failed(WorkflowRefusal::Disabled.message().to_owned()),
                WorkflowRefusal::Disabled,
            ));
        }
        // Disabled plugins keep bindings without running them: while the
        // Workflows plugin is off, keys and gestures do not start graph
        // workflows (Multi Actions are the core's and still run).
        if super::workflow_keys::from_key(trigger)
            && scope.refusal(profile, None, workflow) == Some(WorkflowRefusal::PluginOff)
        {
            return Err(refused(
                failed(WorkflowRefusal::PluginOff.message().to_owned()),
                WorkflowRefusal::PluginOff,
            ));
        }
        let engine = self.runtime.shared_engine();
        if let Err(error) = engine.check_runnable_with(profile, workflow, inputs) {
            let refusal =
                match deckpilot_core::workflow_block(definition, profile, engine.registry()) {
                    Some(block)
                        if block.code == deckpilot_core::WorkflowBlockCode::NeedsInputs
                            && inputs.is_empty() =>
                    {
                        WorkflowRefusal::NeedsInputs
                    }
                    Some(block)
                        if block.code == deckpilot_core::WorkflowBlockCode::NeedsConfiguration =>
                    {
                        WorkflowRefusal::Incomplete
                    }
                    _ => WorkflowRefusal::Invalid,
                };
            return Err(refused(engine_error(&error), refusal));
        }
        if self.is_running(workflow) {
            return Err(refused(
                failed("this workflow is already running".into()),
                WorkflowRefusal::AlreadyRunning,
            ));
        }
        if self.executions.running.len() >= MAX_RUNNING {
            return Err(refused(
                failed(format!(
                    "{MAX_RUNNING} workflows are already running; wait for one to finish"
                )),
                WorkflowRefusal::Limit,
            ));
        }
        if let Some(refusal) = self.paused_refusal(profile.id, workflow, definition, trigger) {
            return Err(refused(failed(refusal.message().to_owned()), refusal));
        }
        Ok(())
    }

    /// Today's profile with `definition` (a draft or a revision) as its
    /// workflow `workflow`, checked for a test run.
    fn tested_profile(
        &self,
        workflow: WorkflowId,
        definition: &deckpilot_core::Workflow,
        inputs: &std::collections::BTreeMap<String, String>,
    ) -> Result<Profile, IpcError> {
        let mut profile = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&EngineError::NoActiveProfile))?
            .clone();
        match profile.workflows.iter_mut().find(|w| w.id == workflow) {
            Some(slot) => *slot = definition.clone(),
            None => profile.workflows.push(definition.clone()),
        }
        self.check_test_start(&profile, workflow, inputs)?;
        Ok(profile)
    }

    /// Whether a test run of `workflow` in `profile` (with the tested
    /// definition) may start now: runnable, not running, under the limits.
    fn check_test_start(
        &self,
        profile: &Profile,
        workflow: WorkflowId,
        inputs: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), IpcError> {
        let engine = self.runtime.shared_engine();
        engine
            .check_runnable_with(profile, workflow, inputs)
            .map_err(|error| engine_error(&error).with_reason(WorkflowRefusal::Invalid.code()))?;
        if self.is_running(workflow) {
            return Err(failed("this workflow is already running".into())
                .with_reason(WorkflowRefusal::AlreadyRunning.code()));
        }
        if self.executions.running.len() >= MAX_RUNNING {
            return Err(failed(format!(
                "{MAX_RUNNING} workflows are already running; wait for one to finish"
            ))
            .with_reason(WorkflowRefusal::Limit.code()));
        }
        Ok(())
    }

    /// `runWorkflow`: starts the run and answers `reply` when it ends.
    pub(super) fn run_execution(&mut self, workflow: WorkflowId, reply: Waiter) {
        match self.start_execution(workflow, ExecutionTrigger::App) {
            Ok(summary) => {
                if let Some(run) = self.executions.get_mut(summary.id) {
                    run.waiters.push(reply);
                }
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    pub(super) fn handle_execution(&mut self, update: ExecutionUpdate) {
        match update {
            ExecutionUpdate::Event { execution, event } => {
                let Some(run) = self.executions.get_mut(execution) else {
                    return;
                };
                // A terminal session the run started: the app can open it.
                if let ExecutionEvent::NodeFinished { report } = &event
                    && let Some(session) = started_terminal(&run.profile, report)
                    && !run.record.summary.terminal_sessions.contains(&session)
                {
                    run.record.summary.terminal_sessions.push(session);
                }
                let event = safe_event(event, &run.profile, run.engine.registry());
                run.record.apply(&event);
                let (completed, total) = (
                    run.record.summary.completed_nodes,
                    run.record.summary.total_nodes,
                );
                let _ = self.handle.events.send(AgentEvent::ExecutionProgress {
                    execution,
                    event,
                    completed,
                    total,
                });
                // Only keys whose progress changed are redrawn.
                self.render_all();
            }
            ExecutionUpdate::Finished {
                execution,
                outcome,
                context,
            } => self.finish_execution(execution, outcome, &context),
        }
    }

    fn finish_execution(
        &mut self,
        execution: ExecutionId,
        outcome: Result<GraphReport, IpcError>,
        context: &ActiveProjectContext,
    ) {
        let Some(mut run) = self.executions.take(execution) else {
            return;
        };
        let outcome = match outcome {
            Ok(report) if report.status == deckpilot_core::graph::RunStatus::Waiting => {
                self.pause_execution(execution, run, report, context);
                return;
            }
            other => other,
        };
        // The run is over: a paused state it had is gone.
        self.forget_waiting_run(execution);
        let now = self.now_ms();
        // A work session reads the declared outputs before the report is
        // made safe for history.
        let ended = run.purpose.map(|purpose| {
            let end = match &outcome {
                Ok(report) => RunEnd::from_report(
                    &run.profile,
                    run.profile.workflow(run.record.summary.workflow),
                    report,
                ),
                Err(error) => RunEnd::failed(error.message.clone()),
            };
            (purpose, end)
        });
        let answer = match outcome {
            Ok(mut report) => {
                for node in &mut report.nodes {
                    *node = safe_report(node, &run.profile, run.engine.registry());
                }
                let steps = report.clone().into_steps();
                let conflict = report.context_conflict.clone();
                run.record.finish(report, now);
                run.record.summary.project =
                    Some(self.settle_project(&run, context, conflict.as_deref()));
                for step in &steps.steps {
                    self.report_action(step.action, &step.result);
                }
                self.last_workflow = Some(steps.clone());
                Ok(Response::WorkflowReport { report: steps })
            }
            Err(error) => {
                run.record.end(ExecutionState::Failed, &error.message, now);
                Err(error)
            }
        };
        let summary = run.record.summary.clone();
        info!(workflow = %summary.workflow_name, %execution, state = ?summary.state, "workflow finished");
        for waiter in run.waiters.drain(..) {
            let _ = waiter.send(answer.clone());
        }
        self.persist_execution(&run.record);
        // A workflow started from the deck has no window of its own; show
        // what failed.
        if summary.trigger == ExecutionTrigger::Device
            && summary.state == ExecutionState::Failed
            && self.security == SecurityState::Unlocked
            && let Err(error) = self.request_window(WORKFLOW_SUMMARY_WINDOW)
        {
            warn!(%error, "cannot show the workflow summary");
        }
        let _ = self.handle.events.send(AgentEvent::ExecutionFinished {
            execution: summary.clone(),
        });
        self.switch_run_ended(&summary);
        self.publish_execution_context(execution, context.project_id());
        if let Some((purpose, end)) = ended {
            self.work_session_run_ended(purpose, &end);
        }
        // Whatever its end (succeeded, failed, cancelled), the run is over:
        // its folder goes on or is left.
        self.execution_left_folder(execution);
        self.calls_execution_finished(execution, summary.state);
        self.after_change();
    }

    /// Decides what the project a run ended with means for the active
    /// project, and makes the change where the run may.
    fn settle_project(
        &mut self,
        run: &Running,
        context: &ActiveProjectContext,
        conflict: Option<&str>,
    ) -> ProjectOutcome {
        let after = context.project_id();
        let not_applied = |project, reason: &str| ProjectOutcome::NotApplied {
            project,
            reason: reason.to_owned(),
        };
        if after == run.start_project {
            return match (run.scope, conflict) {
                (ProjectScope::Application, Some(conflict)) => not_applied(None, conflict),
                _ => ProjectOutcome::Unchanged,
            };
        }
        if run.scope == ProjectScope::Execution {
            return ProjectOutcome::KeptInRun { project: after };
        }
        let Some(project) = after else {
            return not_applied(after, "the run ended without a project");
        };
        let outcome = if self.runtime.profile().map(|p| p.id) != Some(run.profile.id) {
            not_applied(after, "the active profile changed during the run")
        } else if self.runtime.active_project_id() != run.start_project {
            // Someone else changed the active project meanwhile: their
            // change stands.
            not_applied(after, "the active project changed during the run")
        } else if !self.project_context_active() {
            not_applied(after, "the Projects plugin is off")
        } else if self.runtime.select_project(project).is_err() {
            not_applied(after, "the project no longer exists")
        } else {
            ProjectOutcome::Applied { project }
        };
        info!(workflow = %run.record.summary.workflow_name, outcome = ?outcome, "project after a workflow");
        outcome
    }

    pub(super) fn cancel_execution(&mut self, id: ExecutionId) -> Result<(), IpcError> {
        let profile = self.runtime.profile().map(|p| p.id);
        match self.executions.get_mut(id) {
            Some(run) if Some(run.record.summary.profile) == profile => {
                info!(execution = %id, "cancelling a workflow");
                run.cancel.cancel();
                run.cancel_requested
                    .get_or_insert_with(std::time::Instant::now);
                Ok(())
            }
            Some(_) => Err(IpcError::new(
                ErrorCode::NotFound,
                "no such running workflow",
            )),
            None => self.cancel_waiting_run(id),
        }
    }

    /// Cancels the runs started by a work session for which `matches`
    /// holds. Returns whether there was one.
    pub(super) fn cancel_tagged_runs(&mut self, matches: impl Fn(&RunPurpose) -> bool) -> bool {
        let mut found = false;
        for (id, run) in &mut self.executions.running {
            if run.purpose.as_ref().is_some_and(&matches) {
                info!(execution = %id, "cancelling a work session workflow");
                run.cancel.cancel();
                run.cancel_requested
                    .get_or_insert_with(std::time::Instant::now);
                found = true;
            }
        }
        found
    }

    /// Cancels every run, e.g. when the configuration is locked. The runs
    /// end shortly after; their records are written once the database is
    /// open again.
    pub(super) fn cancel_all_executions(&mut self) {
        for (_, run) in &mut self.executions.running {
            run.cancel.cancel();
            run.cancel_requested
                .get_or_insert_with(std::time::Instant::now);
        }
    }

    /// Records runs that were cancelled more than the grace period ago as
    /// cancelled, although an action that cannot be interrupted is still
    /// finishing. Its result arrives later and is discarded; nothing of it
    /// is applied.
    pub(super) fn expire_cancelled_executions(&mut self) {
        let grace = self.options.cancel_grace;
        let expired: Vec<ExecutionId> = self
            .executions
            .running
            .iter()
            .filter(|(_, run)| run.cancel_requested.is_some_and(|at| at.elapsed() >= grace))
            .map(|(id, _)| *id)
            .collect();
        if expired.is_empty() {
            return;
        }
        for id in expired {
            let Some(mut run) = self.executions.take(id) else {
                continue;
            };
            let now = self.now_ms();
            run.record.end(
                ExecutionState::Cancelled,
                "cancelled; an action that cannot be interrupted was still running, and its result is discarded",
                now,
            );
            warn!(execution = %id, "a cancelled workflow did not stop in time");
            self.forget_waiting_run(id);
            for waiter in run.waiters.drain(..) {
                let _ = waiter.send(Err(failed("the workflow was cancelled".into())));
            }
            self.persist_execution(&run.record);
            let _ = self.handle.events.send(AgentEvent::ExecutionFinished {
                execution: run.record.summary.clone(),
            });
            self.switch_run_ended(&run.record.summary);
            self.execution_left_folder(id);
            self.calls_execution_finished(id, run.record.summary.state);
            if let Some(purpose) = run.purpose {
                self.work_session_run_ended(purpose, &RunEnd::cancelled());
            }
        }
        // Like a run that finished: keys bound to the workflow stop showing
        // progress and subscribers see the new running count.
        self.after_change();
    }

    /// The agent stops: runs still going are recorded as interrupted. A
    /// run that was continuing from a pause goes back to waiting: its
    /// paused state is kept, and it continues from there after the restart
    /// (nodes that ran after the pause run again).
    pub(super) fn interrupt_executions(&mut self) {
        let now = self.now_ms();
        for (id, mut run) in std::mem::take(&mut self.executions.running) {
            run.cancel.cancel();
            if self.has_waiting_run(id) {
                let nodes = std::mem::take(&mut run.record.nodes);
                run.record.pause(nodes);
            } else {
                run.record
                    .end(ExecutionState::Interrupted, INTERRUPTED, now);
            }
            for waiter in run.waiters.drain(..) {
                let _ = waiter.send(Err(failed("agent is shutting down".into())));
            }
            self.persist_execution(&run.record);
        }
    }

    /// Writes `record`, or keeps it until the database is open.
    pub(super) fn persist_execution(&mut self, record: &ExecutionRecord) {
        let Some(store) = self.store.as_ref() else {
            self.executions.keep_unsaved(record);
            return;
        };
        let mut unsaved = std::mem::take(&mut self.executions.unsaved);
        unsaved.retain(|r| r.summary.id != record.summary.id);
        unsaved.push(record.clone());
        let mut failed_records = Vec::new();
        for record in unsaved {
            if let Err(error) = store.save_execution(&record) {
                warn!(%error, "cannot record a workflow run");
                failed_records.push(record);
            }
        }
        if record.summary.state.is_finished()
            && let Err(error) = store.prune_executions(self.executions.retention)
        {
            warn!(%error, "cannot prune the execution history");
        }
        for record in &failed_records {
            self.executions.keep_unsaved(record);
        }
    }

    /// After the database opened: marks runs of an agent that stopped as
    /// interrupted and writes records kept while it was locked.
    pub(super) fn recover_executions(&mut self) {
        if self.store.is_none() {
            return;
        }
        // Runs that stopped mid-way wait again from their checkpoint
        // (decision 11).
        // Test runs never continue after a restart.
        self.discard_test_runs();
        self.recover_checkpoints();
        // Sessions do not survive the agent.
        self.mark_lost_sessions();
        let Some(store) = self.store.as_ref() else {
            return;
        };
        // Runs that were continuing from a pause when the agent stopped
        // wait again (their paused state was kept).
        match store.restore_waiting_executions(&self.executions.pending_ids()) {
            Ok(0) => {}
            Ok(count) => info!(count, "paused workflow runs wait again"),
            Err(error) => warn!(%error, "cannot check for paused workflow runs"),
        }
        match store.interrupt_stale_executions(&self.executions.pending_ids(), self.now_ms()) {
            Ok(0) => {}
            Ok(count) => info!(count, "marked interrupted workflow runs"),
            Err(error) => warn!(%error, "cannot check for interrupted workflow runs"),
        }
        if let Some(record) = self.executions.unsaved.pop() {
            self.persist_execution(&record);
        }
        self.expire_paused_runs();
    }

    /// Running and recorded executions of the active profile, newest first.
    pub(super) fn list_executions(
        &self,
        workflow: Option<WorkflowId>,
        limit: Option<u32>,
    ) -> Result<Vec<ExecutionSummary>, IpcError> {
        let store = self.store()?;
        let profile = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&EngineError::NoActiveProfile))?
            .id;
        let limit = limit.map_or(DEFAULT_LIST, |l| {
            usize::try_from(l.min(MAX_EXECUTION_LIST)).unwrap_or(DEFAULT_LIST)
        });
        let matches = |record: &ExecutionRecord| {
            record.summary.profile == profile
                && workflow.is_none_or(|w| record.summary.workflow == w)
        };
        let mut records: Vec<ExecutionSummary> = self
            .executions
            .running
            .iter()
            .map(|(_, r)| &r.record)
            .chain(&self.executions.unsaved)
            .filter(|r| matches(r))
            .map(|r| r.summary.clone())
            .collect();
        let stored = store
            .executions(ExecutionQuery {
                profile,
                workflow,
                limit,
            })
            .map_err(|e| storage_error(&e))?;
        for record in stored {
            if !records.iter().any(|r| r.id == record.summary.id) {
                records.push(record.summary);
            }
        }
        records.sort_by(|a, b| b.started_at.cmp(&a.started_at).then(a.id.cmp(&b.id)));
        records.truncate(limit);
        Ok(records)
    }

    /// One execution of the active profile.
    pub(super) fn execution(&self, id: ExecutionId) -> Result<ExecutionRecord, IpcError> {
        let store = self.store()?;
        let profile = self.runtime.profile().map(|p| p.id);
        let record = match self
            .executions
            .get(id)
            .map(|r| &r.record)
            .or_else(|| self.executions.unsaved.iter().find(|r| r.summary.id == id))
        {
            Some(record) => Some(record.clone()),
            None => store.execution(id).map_err(|e| storage_error(&e))?,
        };
        record
            .filter(|r| Some(r.summary.profile) == profile)
            .ok_or_else(|| IpcError::new(ErrorCode::NotFound, "no such execution"))
    }

    pub(super) fn clear_execution_history(
        &mut self,
        workflow: Option<WorkflowId>,
    ) -> Result<(), IpcError> {
        let profile = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&EngineError::NoActiveProfile))?
            .id;
        let removed = self
            .store()?
            .clear_executions(profile, workflow)
            .map_err(|e| storage_error(&e))?;
        self.executions.unsaved.retain(|r| {
            !(r.summary.state.is_finished()
                && r.summary.profile == profile
                && workflow.is_none_or(|w| r.summary.workflow == w))
        });
        info!(removed, "execution history cleared");
        Ok(())
    }
}

/// How a run starts: new with its inputs, or continuing from a pause with
/// the answers that arrived.
pub(super) enum RunStart {
    New(std::collections::BTreeMap<String, String>),
    Resume {
        snapshot: Box<deckpilot_core::graph::RunSnapshot>,
        answers: std::collections::BTreeMap<
            deckpilot_core::graph::NodeId,
            deckpilot_core::graph::Answer,
        >,
    },
}

/// The terminal session a `terminal.run` node started, if `report` is one.
fn started_terminal(profile: &Profile, report: &deckpilot_core::graph::NodeReport) -> Option<u64> {
    let action = profile.action(report.action?)?;
    (action.action_type.as_str() == deckpilot_modules::terminal::RUN)
        .then(|| report.output.get("session")?.parse().ok())
        .flatten()
}

/// What a run carries besides its definition: the revision it started on,
/// a test run's mocks and what started it.
#[derive(Debug, Clone, Default)]
pub(super) struct RunExtras {
    pub(super) revision: Option<u32>,
    pub(super) test: Option<deckpilot_core::graph::test_mode::TestMode>,
    /// `workflow.trigger.…`; a key's device is also the run's device
    /// (`system.device.current.id`).
    pub(super) trigger: Option<deckpilot_core::TriggerContext>,
}

/// Runs a workflow on its own thread and reports back through `commands`.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_run(
    id: ExecutionId,
    workflow: WorkflowId,
    engine: Arc<Engine>,
    profile: Arc<Profile>,
    machine: deckpilot_core::MachineConfig,
    mut context: ActiveProjectContext,
    start: RunStart,
    origin: deckpilot_core::RunOrigin,
    cancel: CancellationToken,
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    extras: RunExtras,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(format!("workflow-{id}"))
        .spawn(move || {
            let events = commands.clone();
            let on_event = move |event| {
                let _ = events.send(Command::Execution(ExecutionUpdate::Event {
                    execution: id,
                    event,
                }));
            };
            // A panicking action must not leave the run open forever.
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                // References of its actions see this run's id
                // (`workflow.execution.id`) and what started it
                // (`workflow.trigger.…`, the key's device).
                let mut invocation = deckpilot_core::resolution::Invocation::default()
                    .with_execution(Some(id))
                    .with_origin(origin)
                    .with_trigger(extras.trigger);
                invocation.revision = extras.revision;
                invocation.test = extras.test;
                match &start {
                    RunStart::New(inputs) => engine.execute_workflow_as(
                        &profile,
                        &machine,
                        &mut context,
                        workflow,
                        inputs,
                        &invocation,
                        &cancel,
                        &on_event,
                    ),
                    RunStart::Resume { snapshot, answers } => engine.resume_workflow_as(
                        &profile,
                        &machine,
                        &mut context,
                        workflow,
                        snapshot,
                        answers,
                        &invocation,
                        &cancel,
                        &on_event,
                    ),
                }
            }));
            let outcome = match outcome {
                Ok(Ok(report)) => Ok(report),
                Ok(Err(error)) => Err(engine_error(&error)),
                Err(_) => Err(failed("the workflow stopped unexpectedly".into())),
            };
            let _ = commands.send(Command::Execution(ExecutionUpdate::Finished {
                execution: id,
                outcome,
                context,
            }));
        })
        .map(|_| ())
}
