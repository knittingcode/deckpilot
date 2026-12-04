//! Runs paused at a question, checklist or wait
//! (`deckpilot_core::graph::interactive`, protocol 24).
//!
//! A run that reaches an interactive node ends its thread with a snapshot
//! ([`deckpilot_core::graph::RunSnapshot`]). The agent stores it in the
//! encrypted database together with the workflow definition the run
//! started with (`deckpilot_storage::waiting_runs`), records the execution
//! as `waiting`, and announces `pendingInteractionsChanged`. Nothing runs
//! and no thread is held while it waits.
//!
//! - **Answers** (`answerInteraction`) are checked against what the node
//!   asked ([`deckpilot_core::graph::Interaction::accept`]); a fitting
//!   answer continues the run on a new thread from the snapshot, with the
//!   stored definition — an edited workflow does not change a run that
//!   started before the edit.
//! - **Checklist ticks** (`setChecklistItem`) are stored at once, so they
//!   survive a closed window and a restart. A checklist that continues by
//!   itself does so with the tick that completes it.
//! - **Waits** are due at a wall-clock time; the agent's periodic check
//!   continues due runs of the active profile (a wait that passed while the
//!   agent did not run continues at its next start).
//! - **Restarts.** Paused runs survive: their rows stay. A run that was
//!   continuing when the agent stopped waits again where it paused (the
//!   nodes it ran since run again when it continues).
//! - **Bounded** (decision 2). A workflow has at most
//!   [`MAX_PAUSED_PER_WORKFLOW`] paused runs started by hand (the app, a
//!   key); while it has one, a schedule, an event or a work session does
//!   not start it (`workflowPaused`), so repeated events never pile up
//!   runs. A profile has at most
//!   [`MAX_PAUSED_RUNS`] paused runs (`workflowPausedLimit`), and a paused
//!   run nobody touched for [`PAUSED_RUN_LIFETIME`] is cancelled as
//!   expired (checked when the database opens and hourly).
//! - **Scope.** Lists and answers are limited to the active profile and to
//!   the configuration app (desktop clients, `server.rs`); answers are
//!   never in events or history, and reach a plugin only when the
//!   workflow maps them into one of its actions' parameters.

use std::collections::BTreeMap;
use std::sync::Arc;

use deckpilot_core::graph::interactive::definition_version;
use deckpilot_core::graph::{Answer, GraphReport, InteractionKind, NodeId};
use deckpilot_core::{
    ActiveProjectContext, ExecutionId, ExecutionRecord, ExecutionState, ExecutionTrigger,
    WorkflowRefusal, safe_report,
};
use deckpilot_ipc::interactions::PendingRun;
use deckpilot_ipc::{AgentEvent, ErrorCode, IpcError, Response, SecurityState};
use deckpilot_storage::waiting_runs::{RunPhase, WaitingMeta, WaitingRun};
use tracing::{info, warn};

use super::executions::{MAX_RUNNING, RunExtras, RunStart, Running, spawn_run};
use super::work_session::RunEnd;
use super::{Agent, engine_error, failed, locked, storage_error};

/// Paused runs a profile may have at most.
pub(crate) const MAX_PAUSED_RUNS: usize = 64;
/// Paused runs of one workflow started by hand (decision 2).
pub(crate) const MAX_PAUSED_PER_WORKFLOW: usize = 4;
/// A paused run nobody answered, ticked or continued for this long is
/// cancelled as expired.
pub(crate) const PAUSED_RUN_LIFETIME: std::time::Duration =
    std::time::Duration::from_secs(30 * 24 * 60 * 60);
/// How often expired paused runs are looked for while the agent runs.
const EXPIRY_CHECK_MS: u64 = 60 * 60 * 1000;
const EXPIRED: &str = "expired: nobody answered for 30 days";

fn not_found() -> IpcError {
    IpcError::new(ErrorCode::NotFound, "no such paused workflow run")
}

impl Agent {
    /// The run's thread ended with the run paused: store it and wait.
    #[allow(clippy::too_many_lines)] // One arm per kind of node or answer.
    pub(super) fn pause_execution(
        &mut self,
        execution: ExecutionId,
        mut run: Running,
        mut report: GraphReport,
        context: &ActiveProjectContext,
    ) {
        let now = self.now_ms();
        let Some(mut snapshot) = report.suspended.take() else {
            warn!(%execution, "a paused run came without its state");
            self.fail_paused(execution, run, "the paused run could not be kept");
            return;
        };
        let workflow = run.record.summary.workflow;
        let Some(definition) = run.profile.workflow(workflow).cloned() else {
            // Which waits are `terminal.run`'s is not known without it: a
            // session it waits for keeps running, and the user is told.
            let message = if waits_for_terminal(&snapshot) {
                "the workflow no longer exists; its terminal session keeps running in Terminals"
            } else {
                "the workflow no longer exists"
            };
            self.fail_paused(execution, run, message);
            return;
        };
        // A Wait's time (and a Wait for Event's timeout) counts from when
        // the run reached it.
        for interaction in snapshot.waiting.values_mut() {
            if let InteractionKind::Wait {
                minutes,
                due_at: due @ None,
            }
            | InteractionKind::Event {
                timeout_minutes: Some(minutes),
                due_at: due @ None,
                ..
            }
            | InteractionKind::Checklist {
                deadline_minutes: Some(minutes),
                due_at: due @ None,
                ..
            } = &mut interaction.kind
            {
                *due = Some(now + u64::from(*minutes) * 60_000);
            }
        }
        let waits_for_session = snapshot
            .waiting
            .values()
            .any(|i| matches!(i.kind, InteractionKind::TerminalSession { .. }));
        let event_source = snapshot.waiting.values().find_map(|i| match &i.kind {
            InteractionKind::Event { source, .. } => Some(source.clone()),
            _ => None,
        });
        run.record.summary.business_state = state_label(&run.profile, workflow, &snapshot);
        let due_at = due_of(&snapshot);
        // What the run started with goes with it (snapshot version 2).
        snapshot.captured.clone_from(&run.captured);
        let Some(store) = self.store.as_ref() else {
            // Nobody would continue the run: the `terminal.run` session it
            // waits for stops, never left running unobserved.
            let stopped = self.stop_sessions_of(execution, definition.graph.as_ref(), &snapshot);
            self.fail_paused(
                execution,
                run,
                &not_kept(
                    "the database is locked; the paused run could not be kept",
                    stopped,
                ),
            );
            return;
        };
        let created_at = store
            .waiting_run(execution)
            .ok()
            .flatten()
            .map_or(now, |existing| existing.created_at);
        let waiting = WaitingRun {
            execution,
            profile: run.record.summary.profile,
            definition_version: definition_version(&definition),
            definition,
            snapshot: *snapshot,
            meta: WaitingMeta {
                origin: Some(run.origin),
                trigger: Some(run.trigger.clone()),
            },
            due_at,
            created_at,
            updated_at: now,
            revision: run.record.summary.revision,
            phase: RunPhase::Paused,
            event_source,
        };
        if let Err(error) = store.save_waiting_run(&waiting) {
            warn!(%error, "cannot store a paused workflow run");
            let stopped = self.stop_sessions_of(
                execution,
                waiting.definition.graph.as_ref(),
                &waiting.snapshot,
            );
            self.fail_paused(
                execution,
                run,
                &not_kept("the paused run could not be stored", stopped),
            );
            return;
        }
        let nodes = report
            .nodes
            .iter()
            .map(|node| safe_report(node, &run.profile, run.engine.registry()))
            .collect();
        run.record.pause(nodes);
        info!(workflow = %run.record.summary.workflow_name, %execution, "workflow waits for the user");
        // `runWorkflow` callers learn that the run paused.
        let answer = Ok(Response::WorkflowReport {
            report: report.clone().into_steps(),
        });
        for waiter in run.waiters.drain(..) {
            let _ = waiter.send(answer.clone());
        }
        self.persist_execution(&run.record);
        let summary = run.record.summary.clone();
        let _ = self.handle.events.send(AgentEvent::ExecutionFinished {
            execution: summary.clone(),
        });
        self.announce_pending(Some(execution));
        self.notify_paused(&summary.workflow_name);
        self.switch_run_ended(&summary);
        self.publish_execution_context(execution, context.project_id());
        if let Some(purpose) = run.purpose {
            // A pause is not a failure: the work session waits for the
            // answer, and the run's end applies when it continues.
            self.work_session_run_paused(purpose, execution);
        }
        self.execution_left_folder(execution);
        self.calls_execution_finished(execution, summary.state);
        self.after_change();
        // A session that ended before the run paused for it continues the
        // run now, not at the next periodic check.
        if waits_for_session {
            self.continue_ended_sessions();
        }
    }

    /// Tells the user that a workflow waits for them: in the app's status
    /// bar and as a desktop notification. Only the workflow's name — never
    /// the question, which may hold values from the run.
    fn notify_paused(&self, workflow_name: &str) {
        let mut notification = deckpilot_core::notify::Notification::new(
            &format!("{workflow_name} waits for you"),
            "Answer it in Workflows, Pending tasks.",
            deckpilot_core::notify::Severity::Info,
        )
        .with_code("workflowWaiting");
        notification.desktop = true;
        notification.status_bar = true;
        let notifier = crate::notifications::AgentNotifier {
            events: self.handle.events.clone(),
            desktop_clients: self.handle.desktop_clients.clone(),
            native: self.options.notifier.clone(),
        };
        if let Err(problem) = deckpilot_core::notify::Notifier::notify(&notifier, &notification) {
            tracing::debug!(%problem, "the paused workflow was not announced");
        }
    }

    /// A paused run that cannot be kept fails.
    fn fail_paused(&mut self, execution: ExecutionId, mut run: Running, message: &str) {
        let now = self.now_ms();
        run.record.end(ExecutionState::Failed, message, now);
        for waiter in run.waiters.drain(..) {
            let _ = waiter.send(Err(failed(message.to_owned())));
        }
        self.forget_waiting_run(execution);
        self.persist_execution(&run.record);
        let summary = run.record.summary.clone();
        let _ = self.handle.events.send(AgentEvent::ExecutionFinished {
            execution: summary.clone(),
        });
        self.switch_run_ended(&summary);
        if let Some(purpose) = run.purpose {
            self.work_session_run_ended(purpose, &RunEnd::failed(message.to_owned()));
        }
        self.execution_left_folder(execution);
        self.calls_execution_finished(execution, summary.state);
        self.after_change();
    }

    /// `execution` of `workflow` starts or continues: what its actions
    /// set on keys ranks from now, and Clear Key Effect's `workflow` scope
    /// finds it.
    pub(super) fn begin_run_effects(
        &self,
        execution: ExecutionId,
        workflow: deckpilot_core::WorkflowId,
    ) {
        deckpilot_core::key_effects::KeyEffects::begin(
            &self.handle.key_effects(),
            &deckpilot_core::key_effects::EffectOwner::Execution(execution),
            Some(workflow),
        );
    }

    /// Whether `execution` has a stored paused state.
    pub(super) fn has_waiting_run(&self, execution: ExecutionId) -> bool {
        self.store
            .as_ref()
            .and_then(|store| store.waiting_run(execution).ok().flatten())
            .is_some()
    }

    /// The run ended (finished, failed, cancelled, expired): its paused
    /// state, if any, is deleted, and its key effects end (results run out
    /// their own time; persistent ones stay until cleared or timed out).
    pub(super) fn forget_waiting_run(&mut self, execution: ExecutionId) {
        deckpilot_core::key_effects::KeyEffects::end(
            &self.handle.key_effects(),
            &deckpilot_core::key_effects::EffectOwner::Execution(execution),
        );
        // Its consent questions too (cancelled, failed or finished).
        self.handle
            .terminals
            .forget_consents(&execution.to_string());
        if let Some(store) = self.store.as_ref() {
            match store.delete_waiting_run(execution) {
                Ok(true) => self.announce_pending(Some(execution)),
                Ok(false) => {}
                Err(error) => warn!(%error, "cannot remove a paused workflow run"),
            }
        }
    }

    pub(super) fn announce_pending(&self, execution: Option<ExecutionId>) {
        let _ = self
            .handle
            .events
            .send(AgentEvent::PendingInteractionsChanged { execution });
    }

    /// The paused run `execution` of the active profile, not continuing
    /// right now.
    pub(super) fn waiting_run_of_profile(
        &self,
        execution: ExecutionId,
    ) -> Result<WaitingRun, IpcError> {
        if self.security != SecurityState::Unlocked {
            return Err(locked());
        }
        let profile = self.runtime.profile().map(|p| p.id);
        let run = self
            .store()?
            .waiting_run(execution)
            .map_err(|e| storage_error(&e))?
            .filter(|run| Some(run.profile) == profile)
            .ok_or_else(not_found)?;
        if self.executions.get(execution).is_some() {
            return Err(failed(
                "the workflow is continuing; wait until it asks again".into(),
            ));
        }
        Ok(run)
    }

    /// `listPendingInteractions`: the paused runs of the active profile.
    pub(super) fn list_pending_interactions(&self) -> Result<Vec<PendingRun>, IpcError> {
        if self.security != SecurityState::Unlocked {
            return Err(locked());
        }
        let Some(profile) = self.runtime.profile() else {
            return Ok(Vec::new());
        };
        let store = self.store()?;
        let runs = store
            .waiting_runs(profile.id)
            .map_err(|e| storage_error(&e))?;
        Ok(runs
            .into_iter()
            .filter(|run| self.executions.get(run.execution).is_none())
            .map(|run| {
                let record = store.execution(run.execution).ok().flatten();
                self.pending_run(run, record.as_ref())
            })
            .collect())
    }

    pub(super) fn pending_run(
        &self,
        run: WaitingRun,
        record: Option<&ExecutionRecord>,
    ) -> PendingRun {
        let current = self
            .runtime
            .profile()
            .and_then(|p| p.workflow(run.definition.id));
        let back = match run.snapshot.back_target() {
            Ok(to) => Some(deckpilot_ipc::interactions::BackTarget {
                to: Some(to),
                blocked_by: None,
            }),
            Err(Some(blocker)) => Some(deckpilot_ipc::interactions::BackTarget {
                to: None,
                blocked_by: Some(blocker),
            }),
            Err(None) => None,
        };
        let mut interactions: Vec<_> = run.snapshot.waiting.into_values().collect();
        // In the order of the graph the run started with.
        if let Some(graph) = &run.definition.graph {
            let order: Vec<&NodeId> = graph.topological_order().unwrap_or_default();
            interactions.sort_by_key(|i| order.iter().position(|id| **id == i.node));
        }
        let terminal_session_id = interactions.iter().find_map(|i| match i.kind {
            InteractionKind::TerminalSession { session, .. } => Some(session),
            _ => None,
        });
        PendingRun {
            execution: run.execution,
            workflow: run.definition.id,
            workflow_name: record.map_or_else(
                || run.definition.name.clone(),
                |r| r.summary.workflow_name.clone(),
            ),
            trigger: record.map_or(ExecutionTrigger::App, |r| r.summary.trigger),
            started_at: record.map_or(run.created_at, |r| r.summary.started_at),
            updated_at: run.updated_at,
            definition_changed: current
                .is_some_and(|w| definition_version(w) != run.definition_version),
            workflow_deleted: current.is_none(),
            interactions,
            revision: record.and_then(|r| r.summary.revision).or(run.revision),
            business_state: record.and_then(|r| r.summary.business_state.clone()),
            test: record.is_some_and(|r| r.summary.test),
            unsupported: false,
            back,
            terminal_session_id,
            terminal_sessions: record
                .map(|r| r.summary.terminal_sessions.clone())
                .unwrap_or_default(),
        }
    }

    /// `answerInteraction`: checks the answer and continues the run.
    pub(super) fn answer_interaction(
        &mut self,
        execution: ExecutionId,
        node: &NodeId,
        answer: Answer,
    ) -> Result<(), IpcError> {
        // What only DeckPilot itself observes (a session's end, a deadline,
        // an event) is never an answer the app sends.
        if matches!(
            answer,
            Answer::SessionEnded { .. }
                | Answer::SessionFinished { .. }
                | Answer::TimedOut
                | Answer::Event { .. }
        ) {
            return Err(IpcError::new(
                ErrorCode::InvalidRequest,
                "only DeckPilot itself gives this answer (a session's end, a deadline or an event)",
            ));
        }
        let run = self.waiting_run_of_profile(execution)?;
        let interaction = run.snapshot.interaction(node).ok_or_else(|| {
            IpcError::new(ErrorCode::NotFound, "the run does not wait at this node")
        })?;
        interaction
            .accept(&answer)
            .map_err(|message| IpcError::new(ErrorCode::InvalidRequest, message))?;
        // A consent counts for exactly the file the question showed
        // (`commands.rs`), and is audited.
        if let (InteractionKind::Consent { executable, .. }, Answer::Consent { allow }) =
            (&interaction.kind, &answer)
        {
            let key = (execution.to_string(), node.to_string());
            self.handle.terminals.answer_consent(
                key.clone(),
                std::path::PathBuf::from(executable),
                *allow,
            );
            let workflow = run.definition.id.to_string();
            self.handle
                .terminals
                .audit_command(&crate::terminal::CommandAudit {
                    event: if *allow {
                        crate::terminal::CommandEvent::Consented
                    } else {
                        crate::terminal::CommandEvent::Declined
                    },
                    workflow: &workflow,
                    execution: Some(&key.0),
                    node: &key.1,
                    executable,
                    cwd: None,
                    reason: None,
                    code: None,
                });
        }
        self.continue_run(run, BTreeMap::from([(node.clone(), answer)]))
    }

    /// `setChecklistItem`: stores the tick; a complete checklist that
    /// continues by itself continues the run. Returns the run as it is
    /// now, or `None` when it continued.
    pub(super) fn set_checklist_item(
        &mut self,
        execution: ExecutionId,
        node: &NodeId,
        item: &str,
        checked: bool,
    ) -> Result<Option<PendingRun>, IpcError> {
        let mut run = self.waiting_run_of_profile(execution)?;
        let interaction = run.snapshot.interaction_mut(node).ok_or_else(|| {
            IpcError::new(ErrorCode::NotFound, "the run does not wait at this node")
        })?;
        interaction
            .set_checked(item, checked)
            .map_err(|message| IpcError::new(ErrorCode::InvalidRequest, message))?;
        let complete = interaction
            .auto_continues()
            .then(|| interaction.checklist_answer())
            .flatten();
        run.updated_at = self.now_ms();
        self.store()?
            .save_waiting_run(&run)
            .map_err(|e| storage_error(&e))?;
        if let Some(answer) = complete {
            self.continue_run(run, BTreeMap::from([(node.clone(), answer)]))?;
            return Ok(None);
        }
        self.announce_pending(Some(execution));
        let record = self.store()?.execution(execution).ok().flatten();
        Ok(Some(self.pending_run(run, record.as_ref())))
    }

    /// Cancels a paused run of the active profile (`cancelExecution`).
    pub(super) fn cancel_waiting_run(&mut self, execution: ExecutionId) -> Result<(), IpcError> {
        let run = self
            .waiting_run_of_profile(execution)
            .map_err(|error| match error.code {
                ErrorCode::NotFound => {
                    IpcError::new(ErrorCode::NotFound, "no such running workflow")
                }
                _ => error,
            })?;
        let now = self.now_ms();
        let mut record = self
            .store()?
            .execution(execution)
            .map_err(|e| storage_error(&e))?
            .unwrap_or_else(|| {
                // Only its id is read: the record belongs to the run's profile.
                let mut profile = deckpilot_core::Profile::new("");
                profile.id = run.profile;
                ExecutionRecord::start(
                    execution,
                    &run.definition,
                    &profile,
                    ExecutionTrigger::App,
                    run.created_at,
                )
            });
        record.end(ExecutionState::Cancelled, "cancelled", now);
        info!(%execution, "a paused workflow run was cancelled");
        // Nobody waits for its `terminal.run` session any more: it stops
        // (and ends as `cancelled`).
        self.stop_waited_sessions(&run);
        self.forget_waiting_run(execution);
        self.persist_execution(&record);
        let _ = self.handle.events.send(AgentEvent::ExecutionFinished {
            execution: record.summary,
        });
        // A work session waiting for it learns that it ended.
        self.work_session_paused_run_ended(execution);
        self.after_change();
        Ok(())
    }

    /// Why `workflow` may not start now because of paused runs: it has
    /// one (only workflows that can pause have one), or `profile` has
    /// [`MAX_PAUSED_RUNS`] and this workflow could pause too. `None` when
    /// the database cannot tell (it is locked; starts are refused then
    /// anyway).
    pub(super) fn paused_refusal(
        &self,
        profile: deckpilot_core::ProfileId,
        workflow: deckpilot_core::WorkflowId,
        definition: &deckpilot_core::Workflow,
        trigger: ExecutionTrigger,
    ) -> Option<WorkflowRefusal> {
        let store = self.store.as_ref()?;
        let paused = store
            .paused_run_count_of_workflow(profile, workflow)
            .unwrap_or(0);
        // By hand: up to four paused runs; by a schedule or an event: none
        // while one waits (decision 2).
        let by_hand = matches!(
            trigger,
            ExecutionTrigger::App
                | ExecutionTrigger::Device
                | ExecutionTrigger::Simulated
                | ExecutionTrigger::Test
        );
        let allowed = if by_hand { MAX_PAUSED_PER_WORKFLOW } else { 1 };
        if paused >= allowed {
            return Some(WorkflowRefusal::Paused);
        }
        let interactive = definition
            .graph
            .as_ref()
            .is_some_and(deckpilot_core::graph::WorkflowGraph::is_interactive);
        (interactive
            && store
                .waiting_run_count(profile)
                .is_ok_and(|count| count >= MAX_PAUSED_RUNS))
        .then_some(WorkflowRefusal::PausedLimit)
    }

    /// Cancels paused runs nobody touched for [`PAUSED_RUN_LIFETIME`], of
    /// every profile.
    pub(super) fn expire_paused_runs(&mut self) {
        let now = self.now_ms();
        self.interactions_checked_at = now;
        let lifetime = u64::try_from(PAUSED_RUN_LIFETIME.as_millis()).unwrap_or(u64::MAX);
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let stale = match store.stale_waiting_runs(now.saturating_sub(lifetime)) {
            Ok(stale) => stale,
            Err(error) => {
                warn!(%error, "cannot look for expired paused workflow runs");
                return;
            }
        };
        for run in stale {
            if self.executions.get(run.execution).is_some() {
                continue;
            }
            let Some(store) = self.store.as_ref() else {
                return;
            };
            let mut record = if let Ok(Some(record)) = store.execution(run.execution) {
                record
            } else {
                let mut profile = deckpilot_core::Profile::new("");
                profile.id = run.profile;
                ExecutionRecord::start(
                    run.execution,
                    &run.definition,
                    &profile,
                    ExecutionTrigger::App,
                    run.created_at,
                )
            };
            record.end(ExecutionState::Cancelled, EXPIRED, now);
            info!(execution = %run.execution, "a paused workflow run expired");
            self.stop_waited_sessions(&run);
            self.forget_waiting_run(run.execution);
            self.persist_execution(&record);
            let _ = self.handle.events.send(AgentEvent::ExecutionFinished {
                execution: record.summary,
            });
            self.work_session_paused_run_ended(run.execution);
        }
    }

    /// Continues the paused runs of the active profile whose Wait is over,
    /// and (hourly) cancels expired ones. Called by the agent's periodic
    /// check.
    pub(super) fn continue_due_waits(&mut self) {
        if self.security != SecurityState::Unlocked {
            return;
        }
        if self.now_ms().saturating_sub(self.interactions_checked_at) >= EXPIRY_CHECK_MS {
            self.expire_paused_runs();
        }
        let Some(profile) = self.runtime.profile().map(|p| p.id) else {
            return;
        };
        let now = self.now_ms();
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let due = match store.due_waiting_runs(now) {
            Ok(due) => due,
            Err(error) => {
                warn!(%error, "cannot read paused workflow runs");
                return;
            }
        };
        for run in due {
            if run.profile != profile || self.executions.get(run.execution).is_some() {
                continue;
            }
            let answers: BTreeMap<NodeId, Answer> = run
                .snapshot
                .waiting
                .values()
                .filter_map(|i| match i.kind {
                    InteractionKind::Wait {
                        due_at: Some(at), ..
                    } if at <= now => Some((i.node.clone(), Answer::Continue)),
                    InteractionKind::Event {
                        due_at: Some(at), ..
                    }
                    | InteractionKind::Checklist {
                        due_at: Some(at), ..
                    } if at <= now => Some((i.node.clone(), Answer::TimedOut)),
                    _ => None,
                })
                .collect();
            // A run recovered mid-way waits for nothing: it continues from
            // its checkpoint.
            if answers.is_empty() && !run.snapshot.waiting.is_empty() {
                continue;
            }
            let execution = run.execution;
            if let Err(error) = self.continue_run(run, answers) {
                // Tried again at the next check (for example when four
                // workflows run).
                info!(%execution, %error, "a due wait does not continue yet");
            }
        }
    }

    /// Continues a paused run with `answers`, on a new thread, with the
    /// definition it started with.
    #[allow(clippy::too_many_lines)] // One arm per kind of node or answer.
    pub(super) fn continue_run(
        &mut self,
        run: WaitingRun,
        answers: BTreeMap<NodeId, Answer>,
    ) -> Result<(), IpcError> {
        let execution = run.execution;
        let workflow = run.definition.id;
        if run
            .definition
            .graph
            .as_ref()
            .is_some_and(|g| g.version > deckpilot_core::graph::GRAPH_VERSION)
        {
            return Err(failed(
                "the run's revision needs a newer DeckPilot; cancel it or update DeckPilot".into(),
            )
            .with_reason(WorkflowRefusal::RevisionIncompatible.code()));
        }
        if self.is_running(workflow) {
            return Err(
                failed("this workflow is already running; answer when it finished".into())
                    .with_reason(WorkflowRefusal::AlreadyRunning.code()),
            );
        }
        if self.executions.running.len() >= MAX_RUNNING {
            return Err(failed(format!(
                "{MAX_RUNNING} workflows are already running; wait for one to finish"
            ))
            .with_reason(WorkflowRefusal::Limit.code()));
        }
        let current = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::NoActiveProfile))?;
        // Today's profile (actions, projects, other workflows) with this
        // run's own version of its workflow.
        let mut profile = current.clone();
        match profile.workflows.iter_mut().find(|w| w.id == workflow) {
            Some(existing) => *existing = run.definition.clone(),
            None => profile.workflows.push(run.definition.clone()),
        }
        // The project data the run started with (decision OD-5): its
        // project variables, repositories and folders, whatever changed
        // while it waited. A run paused by an older version (snapshot 1)
        // has none and continues with today's, which it keeps from now on.
        let mut machine = self.runtime.machine().clone();
        let captured = match &run.snapshot.captured {
            Some(captured) => {
                captured.apply(&mut profile, &mut machine);
                captured.clone()
            }
            None => deckpilot_core::graph::CapturedContext::capture(
                &profile,
                &machine,
                i64::try_from(self.now_ms()).unwrap_or(i64::MAX),
            ),
        };
        let profile = Arc::new(profile);
        let engine = self.runtime.shared_engine();
        let mut record = self
            .store()?
            .execution(execution)
            .map_err(|e| storage_error(&e))?
            .unwrap_or_else(|| {
                ExecutionRecord::start(
                    execution,
                    &run.definition,
                    &profile,
                    ExecutionTrigger::App,
                    run.created_at,
                )
            });
        record.resume();
        let scope = record.summary.project_scope.unwrap_or_else(|| {
            run.definition
                .effective_project_scope(&profile, engine.registry())
        });
        let start_project = record.summary.initial_project;
        let origin = run.meta.origin.unwrap_or(deckpilot_core::RunOrigin::App);
        // What started it, as it was when it started (a run an older
        // version paused: the kind its record says, without a key).
        let trigger = run
            .meta
            .trigger
            .clone()
            .unwrap_or_else(|| deckpilot_core::TriggerContext::of(record.summary.trigger));
        let context = run.snapshot.initial_context().clone();
        let cancel = deckpilot_core::graph::CancellationToken::new();
        let extras = RunExtras {
            revision: run.revision.or(run.snapshot.revision),
            test: run.snapshot.test.clone().map(|t| t.mode),
            trigger: Some(trigger.clone()),
        };
        // Its key effects rank as the run's (kept while it was paused; none
        // after a restart).
        self.begin_run_effects(execution, workflow);
        spawn_run(
            execution,
            workflow,
            engine.clone(),
            profile.clone(),
            machine,
            context,
            RunStart::Resume {
                snapshot: Box::new(run.snapshot),
                answers,
            },
            origin,
            cancel.clone(),
            self.handle.commands.clone(),
            extras,
        )
        .map_err(|error| failed(format!("cannot continue the workflow: {error}")))?;
        info!(workflow = %record.summary.workflow_name, %execution, "workflow continues");
        self.persist_execution(&record);
        let summary = record.summary.clone();
        // A work session's run continues for it, if the session still
        // waits for this run.
        let purpose = self.work_session_resumed(execution);
        self.executions.running.push((
            execution,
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
                trigger,
            },
        ));
        let _ = self
            .handle
            .events
            .send(AgentEvent::ExecutionStarted { execution: summary });
        self.announce_pending(Some(execution));
        self.render_all();
        Ok(())
    }
}

/// When the first Wait of `snapshot` (or a Wait for Event's timeout) is
/// over.
/// Whether `snapshot` waits for a terminal session.
fn waits_for_terminal(snapshot: &deckpilot_core::graph::RunSnapshot) -> bool {
    snapshot
        .waiting
        .values()
        .any(|i| matches!(i.kind, InteractionKind::TerminalSession { .. }))
}

/// Why a paused run failed, and that the sessions it waited for stopped.
fn not_kept(why: &str, stopped: usize) -> String {
    match stopped {
        0 => why.to_owned(),
        1 => format!("{why}; the terminal session it waited for was stopped"),
        n => format!("{why}; the {n} terminal sessions it waited for were stopped"),
    }
}

pub(super) fn due_of(snapshot: &deckpilot_core::graph::RunSnapshot) -> Option<u64> {
    snapshot
        .waiting
        .values()
        .filter_map(|i| match i.kind {
            InteractionKind::Wait { due_at, .. }
            | InteractionKind::Event { due_at, .. }
            | InteractionKind::Checklist { due_at, .. } => due_at,
            _ => None,
        })
        .min()
}

/// The label of the run's business state, if it has one.
fn state_label(
    profile: &deckpilot_core::Profile,
    workflow: deckpilot_core::WorkflowId,
    snapshot: &deckpilot_core::graph::RunSnapshot,
) -> Option<String> {
    let key = snapshot.business_state.as_deref()?;
    let states = profile.workflow(workflow)?.states.as_ref()?;
    Some(
        states
            .state(key)
            .map_or_else(|| key.to_owned(), |state| state.label.clone()),
    )
}
