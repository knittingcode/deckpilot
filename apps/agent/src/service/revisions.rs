//! Decision workflows in the agent (protocol 26, `deckpilot_ipc::workflows`):
//!
//! - **Revisions** (decision 1): the app lists them, keeps a draft,
//!   publishes it, discards it, or restores an older revision (published
//!   as a copy). New runs start on the head (`ExecutionSummary::revision`);
//!   paused runs keep the definition and revision they started with.
//! - **Enabled**: a disabled workflow keeps its keys and triggers and
//!   nothing starts it (`workflowDisabled`, `executions.rs`).
//! - **Test runs** (decision 8): the draft or a revision runs with mocks
//!   (trigger `test`); a disabled workflow may be tested.
//! - **Back** (`rewindInteraction`): a paused run goes back to the
//!   previous question when nothing since opened or changed anything
//!   (`rewindRefused` otherwise).
//! - **Transcript**: what a paused run asked and was answered, sensitive
//!   answers masked. Answers are never kept after the run ends.
//! - **Checkpoints** (decision 11): the snapshot before and after a node
//!   that acts is stored ([`super::commands::Journal`]); after a restart,
//!   a run that stopped mid-way continues from it, and a node that was
//!   running asks the user (retry, mark as done, cancel).
//! - **Wait for Event**: an occurrence the agent observes
//!   ([`Agent::host_event`]) continues the runs waiting for it; its
//!   timeout continues them through `timeout` (`continue_due_waits`).

use std::collections::BTreeMap;

use deckpilot_core::graph::{Answer, Interaction, InteractionKind, NodeId, RunSnapshot};
use deckpilot_core::{ExecutionId, ExecutionTrigger, Workflow, WorkflowId};
use deckpilot_ipc::workflows::{
    MAX_WORKFLOW_FILE_BYTES, RevisionState, TestSource, TranscriptEntry, WorkflowFileImport,
    WorkflowRevisionInfo, reason,
};
use deckpilot_ipc::{ErrorCode, IpcError, Request, Response, SecurityState};
use deckpilot_portability::{PortabilityError, workflow_file};
use deckpilot_storage::ConfigStore;
use deckpilot_storage::waiting_runs::{RunPhase, WaitingMeta, WaitingRun};
use deckpilot_storage::workflow_revisions::{DRAFT, StoredRevision};
use tracing::{info, warn};

use super::interactions::due_of;
use super::triggers::Launch;
use super::{Agent, engine_error, locked, storage_error};

/// The note on a test run the agent did not continue after a restart.
pub(crate) const TEST_RUN_DISCARDED: &str =
    "test run discarded: test runs do not continue after DeckPilot restarts; start the test again";

/// What a transcript shows instead of a sensitive answer.
const MASK: &str = "••••";

fn revision_not_found() -> IpcError {
    IpcError::new(ErrorCode::NotFound, "no such workflow revision")
        .with_reason(reason::REVISION_NOT_FOUND)
}

impl Agent {
    /// The requests of protocol 26 (desktop clients only, `server.rs`).
    #[allow(clippy::too_many_lines)] // One arm per request of protocol 26.
    pub(super) fn decision_request(&mut self, request: Request) -> Result<Response, IpcError> {
        if self.security != SecurityState::Unlocked {
            return Err(locked());
        }
        let profile = self
            .runtime
            .profile()
            .map(|p| p.id)
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::NoActiveProfile))?;
        match request {
            Request::ListWorkflowRevisions { workflow } => self.revisions(workflow),
            Request::GetWorkflowRevision { workflow, revision } => {
                let stored = self
                    .store()?
                    .workflow_revision(profile, workflow, revision)
                    .map_err(|e| storage_error(&e))?
                    .ok_or_else(revision_not_found)?;
                let head = self.head(workflow);
                let paused = self.paused_by_revision(workflow);
                Ok(Response::WorkflowRevision {
                    info: info_of(&stored, head, &paused),
                    workflow: Box::new(stored.definition),
                })
            }
            Request::SaveWorkflowDraft { workflow, note } => {
                self.store()?
                    .save_workflow_draft(profile, &workflow, note.as_deref())
                    .map_err(|e| storage_error(&e))?;
                self.revisions(workflow.id)
            }
            Request::PublishWorkflowDraft { workflow, note } => {
                let draft = self
                    .store()?
                    .workflow_revision(profile, workflow, DRAFT)
                    .map_err(|e| storage_error(&e))?
                    .ok_or_else(revision_not_found)?;
                self.publish_revision(&draft.definition, note.as_deref(), true)?;
                self.revisions(workflow)
            }
            Request::DiscardWorkflowDraft { workflow } => {
                if !self
                    .store()?
                    .discard_workflow_draft(profile, workflow)
                    .map_err(|e| storage_error(&e))?
                {
                    return Err(revision_not_found());
                }
                self.revisions(workflow)
            }
            Request::RestoreWorkflowRevision { workflow, revision } => {
                let stored = self
                    .store()?
                    .workflow_revision(profile, workflow, revision)
                    .map_err(|e| storage_error(&e))?
                    .filter(|r| r.published)
                    .ok_or_else(revision_not_found)?;
                let note = format!("Restored from revision {revision}");
                self.publish_revision(&stored.definition, Some(&note), false)?;
                self.revisions(workflow)
            }
            Request::SetWorkflowEnabled { workflow, enabled } => {
                self.set_workflow_enabled(profile, workflow, enabled)?;
                Ok(Response::Ok)
            }
            Request::StartWorkflowTest { test } => {
                let revision = match test.source {
                    TestSource::Draft => DRAFT,
                    TestSource::Revision { revision } => revision,
                };
                let definition = self
                    .store()?
                    .workflow_revision(profile, test.workflow, revision)
                    .map_err(|e| storage_error(&e))?
                    .ok_or_else(revision_not_found)?
                    .definition;
                let launch = Launch {
                    inputs: test.inputs,
                    detail: Some(if revision == DRAFT {
                        "test of the draft".to_owned()
                    } else {
                        format!("test of revision {revision}")
                    }),
                    purpose: None,
                    test: Some((definition, test.mode)),
                    trigger: None,
                };
                let execution =
                    self.start_execution_with(test.workflow, ExecutionTrigger::Test, launch)?;
                Ok(Response::ExecutionStarted { execution })
            }
            Request::RewindInteraction { execution, to_node } => {
                self.rewind_interaction(execution, &to_node)?;
                Ok(Response::PendingRun { run: None })
            }
            Request::GetRunTranscript { execution } => Ok(Response::RunTranscript {
                entries: self.transcript(execution)?,
            }),
            Request::ExportWorkflowFile { workflow, revision } => Ok(Response::WorkflowFile {
                file: self.export_workflow_file(workflow, revision)?,
            }),
            Request::ImportWorkflowFile { file, replace } => Ok(Response::WorkflowImported {
                import: Box::new(self.import_workflow_file(&file, replace)?),
            }),
            other => Err(IpcError::new(
                ErrorCode::InvalidRequest,
                format!("{} is not a decision workflow request", other.name()),
            )),
        }
    }

    /// `exportWorkflowFile`: the head (or `revision`, 0 the draft) of a
    /// workflow of the active profile as a workflow file.
    fn export_workflow_file(
        &self,
        workflow: WorkflowId,
        revision: Option<u32>,
    ) -> Result<serde_json::Value, IpcError> {
        let mut profile = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::NoActiveProfile))?
            .clone();
        if let Some(revision) = revision {
            let stored = self
                .store()?
                .workflow_revision(profile.id, workflow, revision)
                .map_err(|e| storage_error(&e))?
                .ok_or_else(revision_not_found)?;
            match profile.workflows.iter_mut().find(|w| w.id == workflow) {
                Some(slot) => *slot = stored.definition,
                None => profile.workflows.push(stored.definition),
            }
        }
        let file = workflow_file::export_workflow(&profile, workflow, env!("CARGO_PKG_VERSION"))
            .map_err(|_| engine_error(&deckpilot_core::EngineError::UnknownWorkflow(workflow)))?;
        let value = serde_json::to_value(&file)
            .map_err(|e| IpcError::new(ErrorCode::Failed, e.to_string()))?;
        if value.to_string().len() > MAX_WORKFLOW_FILE_BYTES {
            return Err(IpcError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "the workflow is larger than {} KiB and cannot be exported as one file",
                    MAX_WORKFLOW_FILE_BYTES / 1024
                ),
            )
            .with_reason(reason::WORKFLOW_FILE_INVALID));
        }
        Ok(value)
    }

    /// `importWorkflowFile`: keeps the file's workflows as drafts of the
    /// active profile, triggers paused; never publishes or starts them.
    fn import_workflow_file(
        &mut self,
        file: &serde_json::Value,
        replace: Option<WorkflowId>,
    ) -> Result<WorkflowFileImport, IpcError> {
        let invalid = |message: String| {
            IpcError::new(ErrorCode::InvalidRequest, message)
                .with_reason(reason::WORKFLOW_FILE_INVALID)
        };
        let bytes = file.to_string();
        if bytes.len() > MAX_WORKFLOW_FILE_BYTES {
            return Err(invalid(format!(
                "the file is larger than {} KiB",
                MAX_WORKFLOW_FILE_BYTES / 1024
            )));
        }
        let read =
            workflow_file::read_workflow_file(bytes.as_bytes()).map_err(|error| match error {
                PortabilityError::UnsupportedVersion(format) => IpcError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "this workflow file needs a newer DeckPilot (it uses format {format}, this \
                     version reads up to {}); update DeckPilot, then import it again",
                        workflow_file::WORKFLOW_FILE_FORMAT
                    ),
                )
                .with_reason(reason::WORKFLOW_FILE_FORMAT),
                PortabilityError::NotAnArchive => {
                    invalid("this is not a DeckPilot workflow file".into())
                }
                // Where and what kind of problem only, never the file's
                // text (it may hold secrets).
                PortabilityError::Json(problem) => {
                    invalid(format!("the workflow file cannot be read: {problem}"))
                }
                other => invalid(format!("the workflow file cannot be read: {other}")),
            })?;
        let profile = self
            .runtime
            .profile()
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::NoActiveProfile))?
            .clone();
        if let Some(target) = replace
            && profile.workflow(target).is_none()
        {
            return Err(engine_error(&deckpilot_core::EngineError::UnknownWorkflow(
                target,
            )));
        }
        let import = workflow_file::import_workflow(read, &profile, replace);
        let store = self.store()?;
        let mut ids = Vec::new();
        for draft in &import.drafts {
            store
                .save_workflow_draft(profile.id, draft, Some("Imported"))
                .map_err(|e| storage_error(&e))?;
            ids.push(draft.id);
        }
        let workflow = ids[0];
        info!(%workflow, drafts = ids.len(), "a workflow file was imported as drafts");
        Ok(WorkflowFileImport {
            workflow,
            revision: DRAFT,
            existing: replace.is_some(),
            sub_workflows: ids[1..].to_vec(),
            missing_actions: import.missing_actions,
            missing_project_variables: import.missing_project_variables,
            commands_to_set: import.commands_to_set,
        })
    }

    fn head(&self, workflow: WorkflowId) -> Option<u32> {
        let profile = self.runtime.profile()?.id;
        self.store
            .as_ref()?
            .head_revision(profile, workflow)
            .ok()
            .flatten()
    }

    /// Paused runs of `workflow` by the revision they run.
    fn paused_by_revision(&self, workflow: WorkflowId) -> BTreeMap<u32, u32> {
        let mut paused = BTreeMap::new();
        let (Some(profile), Some(store)) = (self.runtime.profile(), self.store.as_ref()) else {
            return paused;
        };
        for run in store.waiting_runs(profile.id).unwrap_or_default() {
            if run.definition.id == workflow
                && run.phase == RunPhase::Paused
                && let Some(revision) = run.revision
            {
                *paused.entry(revision).or_insert(0) += 1;
            }
        }
        paused
    }

    /// `listWorkflowRevisions`: the draft first, then newest first.
    fn revisions(&self, workflow: WorkflowId) -> Result<Response, IpcError> {
        let profile = self
            .runtime
            .profile()
            .map(|p| p.id)
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::NoActiveProfile))?;
        let stored = self
            .store()?
            .workflow_revisions(profile, workflow)
            .map_err(|e| storage_error(&e))?;
        let head = self.head(workflow);
        let paused = self.paused_by_revision(workflow);
        Ok(Response::WorkflowRevisions {
            revisions: stored.iter().map(|r| info_of(r, head, &paused)).collect(),
        })
    }

    /// Publishes `definition` as the next revision of its workflow and
    /// reloads the profile: new runs start on it.
    fn publish_revision(
        &mut self,
        definition: &Workflow,
        note: Option<&str>,
        drop_draft: bool,
    ) -> Result<u32, IpcError> {
        let profile = self
            .runtime
            .profile()
            .map(|p| p.id)
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::NoActiveProfile))?;
        let head = self
            .store()?
            .publish_workflow_revision(profile, definition, note, drop_draft)
            .map_err(|e| storage_error(&e))?;
        info!(workflow = %definition.name, revision = head, "workflow revision published");
        self.reload_configuration().map_err(|e| storage_error(&e))?;
        self.after_change();
        Ok(head)
    }

    fn set_workflow_enabled(
        &mut self,
        profile: deckpilot_core::ProfileId,
        workflow: WorkflowId,
        enabled: bool,
    ) -> Result<(), IpcError> {
        let store = self.store()?;
        let mut document = store
            .load_profile(profile)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::NoActiveProfile))?;
        let slot = document
            .workflows
            .iter_mut()
            .find(|w| w.id == workflow)
            .ok_or_else(|| engine_error(&deckpilot_core::EngineError::UnknownWorkflow(workflow)))?;
        if slot.enabled == enabled {
            return Ok(());
        }
        slot.enabled = enabled;
        store
            .save_profile(&document)
            .map_err(|e| storage_error(&e))?;
        self.reload_configuration().map_err(|e| storage_error(&e))?;
        self.after_change();
        Ok(())
    }

    /// `rewindInteraction`: the paused run goes back to `to_node`, the
    /// question before the one it waits at, and asks it again.
    fn rewind_interaction(
        &mut self,
        execution: ExecutionId,
        to_node: &NodeId,
    ) -> Result<(), IpcError> {
        let mut run = self.waiting_run_of_profile(execution)?;
        let refused = |message: String| {
            IpcError::new(ErrorCode::InvalidRequest, message).with_reason(reason::REWIND_REFUSED)
        };
        match run.snapshot.back_target() {
            Ok(target) if target == *to_node => {}
            Ok(target) => {
                return Err(refused(format!("the run can only go back to {target}")));
            }
            Err(Some(blocker)) => {
                return Err(refused(format!(
                    "{blocker} opened or changed something since; going back would repeat it"
                )));
            }
            Err(None) => return Err(refused("there is no earlier question".into())),
        }
        run.snapshot
            .rewind()
            .map_err(|_| refused("the run cannot go back".into()))?;
        run.updated_at = self.now_ms();
        self.store()?
            .save_waiting_run(&run)
            .map_err(|e| storage_error(&e))?;
        info!(%execution, node = %to_node, "a paused run goes back");
        self.continue_run(run, BTreeMap::new())
    }

    /// `getRunTranscript`: the interactive nodes the run reached, with the
    /// answers while it waits (sensitive ones masked). A finished run has
    /// no answers any more: only which nodes it asked.
    fn transcript(&self, execution: ExecutionId) -> Result<Vec<TranscriptEntry>, IpcError> {
        let profile = self.runtime.profile().map(|p| p.id);
        let store = self.store()?;
        if let Some(run) = store
            .waiting_run(execution)
            .map_err(|e| storage_error(&e))?
            .filter(|run| Some(run.profile) == profile)
        {
            return Ok(transcript_of(&run.definition, &run.snapshot));
        }
        let record = store
            .execution(execution)
            .map_err(|e| storage_error(&e))?
            .filter(|r| Some(r.summary.profile) == profile)
            .ok_or_else(|| IpcError::new(ErrorCode::NotFound, "no such workflow run"))?;
        // Classified with the revision the run ran, when it is kept.
        let stored = record.summary.revision.and_then(|revision| {
            store
                .workflow_revision(record.summary.profile, record.summary.workflow, revision)
                .ok()
                .flatten()
        });
        let definition = stored.as_ref().map(|r| &r.definition).or_else(|| {
            self.runtime
                .profile()
                .and_then(|p| p.workflow(record.summary.workflow))
        });
        Ok(record
            .nodes
            .iter()
            .filter(|node| {
                definition
                    .and_then(|w| w.graph.as_ref())
                    .and_then(|g| g.node(&node.node))
                    .is_some_and(|n| n.kind.is_interactive())
            })
            .map(|node| TranscriptEntry {
                node: node.node.clone(),
                label: None,
                answer: None,
                sensitive: false,
                answered_at: None,
            })
            .collect())
    }

    /// Stores the snapshot of a running run ([`super::commands::Journal`]):
    /// its waiting-run row, phase `running`.
    pub(super) fn store_checkpoint(
        &mut self,
        execution: ExecutionId,
        mut snapshot: RunSnapshot,
    ) -> bool {
        let now = self.now_ms();
        let Some(run) = self.executions.get(execution) else {
            return false;
        };
        let Some(definition) = run.profile.workflow(run.record.summary.workflow).cloned() else {
            return false;
        };
        let Some(store) = self.store.as_ref() else {
            return false;
        };
        snapshot.captured.clone_from(&run.captured);
        let existing = store.waiting_run(execution).ok().flatten();
        let waiting = WaitingRun {
            execution,
            profile: run.record.summary.profile,
            definition_version: existing.as_ref().map_or_else(
                || deckpilot_core::graph::interactive::definition_version(&definition),
                |e| e.definition_version.clone(),
            ),
            definition: existing
                .as_ref()
                .map_or(definition, |e| e.definition.clone()),
            snapshot,
            meta: WaitingMeta {
                origin: Some(run.origin),
                trigger: Some(run.trigger.clone()),
            },
            due_at: None,
            created_at: existing.as_ref().map_or(now, |e| e.created_at),
            updated_at: now,
            revision: run.record.summary.revision,
            phase: RunPhase::Running,
            event_source: None,
        };
        match store.save_waiting_run(&waiting) {
            Ok(()) => true,
            Err(error) => {
                warn!(%error, %execution, "cannot store the run's checkpoint");
                false
            }
        }
    }

    /// After a restart: test runs (paused or stopped mid-way) never
    /// continue — their mocks belong to the editor session that started
    /// them, and the engine refuses to resume them as real runs. They end
    /// as cancelled with a note in their history ([`TEST_RUN_DISCARDED`]).
    pub(super) fn discard_test_runs(&mut self) {
        let now = self.now_ms();
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let mut stored = store
            .waiting_runs_in_phase(RunPhase::Paused)
            .unwrap_or_default();
        stored.extend(
            store
                .waiting_runs_in_phase(RunPhase::Running)
                .unwrap_or_default(),
        );
        let mut ended = Vec::new();
        for run in stored.into_iter().filter(|r| r.snapshot.test.is_some()) {
            if self.executions.get(run.execution).is_some() {
                continue;
            }
            let mut record = if let Ok(Some(record)) = store.execution(run.execution) {
                record
            } else {
                let mut profile = deckpilot_core::Profile::new("");
                profile.id = run.profile;
                deckpilot_core::ExecutionRecord::start(
                    run.execution,
                    &run.definition,
                    &profile,
                    ExecutionTrigger::Test,
                    run.created_at,
                )
            };
            record.end(
                deckpilot_core::ExecutionState::Cancelled,
                TEST_RUN_DISCARDED,
                now,
            );
            info!(execution = %run.execution, "a test run was discarded after a restart");
            if let Err(error) = store.delete_waiting_run(run.execution) {
                warn!(%error, "cannot discard a test run");
                continue;
            }
            ended.push(record);
        }
        for record in ended {
            self.persist_execution(&record);
        }
    }

    /// After a restart: runs that stopped mid-way (a checkpoint, phase
    /// `running`) wait again. A node that acts and was running asks the
    /// user (`interrupted`: retry, mark as done, cancel) and never runs
    /// again by itself (decision 11); a run that waits for nothing else
    /// continues from its checkpoint at the next check.
    pub(super) fn recover_checkpoints(&mut self) {
        let now = self.now_ms();
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let stopped = match store.waiting_runs_in_phase(RunPhase::Running) {
            Ok(stopped) => stopped,
            Err(error) => {
                warn!(%error, "cannot look for runs that stopped mid-way");
                return;
            }
        };
        for mut run in stopped {
            if self.executions.get(run.execution).is_some() {
                continue;
            }
            for in_flight in run.snapshot.in_flight.clone() {
                let label = run
                    .definition
                    .graph
                    .as_ref()
                    .and_then(|g| g.node(&in_flight.node))
                    .map(|n| n.label.clone())
                    .unwrap_or_default();
                run.snapshot
                    .waiting
                    .entry(in_flight.node.clone())
                    .or_insert(Interaction {
                        node: in_flight.node.clone(),
                        label,
                        kind: InteractionKind::Interrupted {
                            effect: in_flight.effect,
                        },
                    });
            }
            run.phase = RunPhase::Paused;
            run.due_at = if run.snapshot.waiting.is_empty() {
                Some(now)
            } else {
                due_of(&run.snapshot)
            };
            run.updated_at = now;
            info!(execution = %run.execution, "a run that stopped mid-way waits again");
            if let Err(error) = store.save_waiting_run(&run) {
                warn!(%error, "cannot keep a run that stopped mid-way");
            }
        }
    }

    /// Continues the paused runs of the active profile whose terminal
    /// session (an Interactive Terminal's, or a `terminal.run` in wait
    /// mode) ended, with its result: for **every** end — an exit code, a
    /// signal, stopped by the user — and for a session that is gone
    /// (closed before its end was seen: `lost`). Only DeckPilot answers
    /// `sessionFinished`, for the session the run waits for. Called when
    /// sessions change and by the agent's periodic check; it never waits.
    pub(super) fn continue_ended_sessions(&mut self) {
        if self.security != SecurityState::Unlocked {
            return;
        }
        let Some(profile) = self.runtime.profile().map(|p| p.id) else {
            return;
        };
        let Some(runs) = self
            .store
            .as_ref()
            .map(|store| store.waiting_runs(profile).unwrap_or_default())
        else {
            return;
        };
        if !runs.iter().any(|run| {
            run.snapshot
                .waiting
                .values()
                .any(|i| matches!(i.kind, InteractionKind::TerminalSession { .. }))
        }) {
            return;
        }
        let sessions = self.handle.terminals.list();
        for mut run in runs {
            if run.phase != RunPhase::Paused || self.executions.get(run.execution).is_some() {
                continue;
            }
            let mut answers = session_answers(&run, &sessions);
            // An Interactive Terminal's session the user stopped or closed:
            // the run asks at once (retry or mark as done, D-L2), without
            // running on; only `terminal.run` takes these as results.
            if ask_for_stopped_sessions(&mut run, &mut answers) {
                if let Some(store) = self.store.as_ref()
                    && let Err(error) = store.save_waiting_run(&run)
                {
                    warn!(%error, "cannot keep a run whose terminal session was stopped");
                }
                self.announce_pending(Some(run.execution));
            }
            if answers.is_empty() {
                continue;
            }
            let execution = run.execution;
            if let Err(error) = self.continue_run(run, answers) {
                info!(%execution, %error, "the ended session does not continue the run yet");
            }
        }
    }

    /// Stops the sessions `run` waits for that a `terminal.run` in wait
    /// mode started: the run is cancelled (or expired), so nobody waits
    /// for them any more. An Interactive Terminal's session is the user's
    /// to stop and keeps running.
    pub(super) fn stop_waited_sessions(&self, run: &WaitingRun) {
        self.stop_sessions_of(run.execution, run.definition.graph.as_ref(), &run.snapshot);
    }

    /// [`Agent::stop_waited_sessions`] for a run's state, stored or not
    /// (a paused run that could not be kept); how many it stopped.
    pub(super) fn stop_sessions_of(
        &self,
        execution: deckpilot_core::ExecutionId,
        graph: Option<&deckpilot_core::graph::WorkflowGraph>,
        snapshot: &RunSnapshot,
    ) -> usize {
        let sessions = match graph {
            Some(_) => waited_action_sessions(graph, &snapshot.waiting),
            // Without the graph, the session itself says whether a
            // `terminal.run` action started it.
            None => waited_sessions(&snapshot.waiting)
                .filter(|&session| self.handle.terminals.is_action_run(session))
                .collect(),
        };
        for &session in &sessions {
            info!(%execution, session, "nobody waits for the run's terminal session; it is stopped");
            if let Err(error) = self.handle.terminals.stop_for_run(session) {
                info!(session, error = %error.message, "the terminal session is already gone");
            }
        }
        sessions.len()
    }

    /// After a restart: a run that waits for an Interactive Terminal
    /// session that no longer exists (sessions end with the agent) waits
    /// instead for the user: retry (a new session) or mark as done. It is
    /// never shown as running and never restarted by itself.
    pub(super) fn mark_lost_sessions(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let sessions = self.handle.terminals.list();
        for mut run in store
            .waiting_runs_in_phase(RunPhase::Paused)
            .unwrap_or_default()
        {
            if close_lost_sessions(&mut run, &sessions) {
                info!(execution = %run.execution, "a run's terminal session is gone; it asks");
                if let Err(error) = store.save_waiting_run(&run) {
                    warn!(%error, "cannot keep a run whose terminal session is gone");
                }
            }
        }
    }

    /// Continues the paused runs of the active profile that wait for an
    /// event of `source` (occurrence `id`) whose `match` its fields meet.
    pub(super) fn deliver_event(
        &mut self,
        source: &str,
        id: &str,
        fields: &BTreeMap<String, String>,
    ) {
        if self.security != SecurityState::Unlocked {
            return;
        }
        let Some(profile) = self.runtime.profile().map(|p| p.id) else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let runs = store.waiting_runs(profile).unwrap_or_default();
        for run in runs {
            if run.phase != RunPhase::Paused || self.executions.get(run.execution).is_some() {
                continue;
            }
            let answers: BTreeMap<NodeId, Answer> = run
                .snapshot
                .waiting
                .values()
                .filter(|i| {
                    // Every field the wait names has that value (`id`: the
                    // occurrence's id).
                    matches!(&i.kind, InteractionKind::Event { source: wanted, match_fields, .. }
                    if wanted == source
                        && match_fields.iter().all(|(key, value)| {
                            fields.get(key) == Some(value) || (key == "id" && value == id)
                        }))
                })
                .map(|i| {
                    (
                        i.node.clone(),
                        Answer::Event {
                            id: id.to_owned(),
                            fields: fields.clone(),
                        },
                    )
                })
                .collect();
            if answers.is_empty() {
                continue;
            }
            let execution = run.execution;
            if let Err(error) = self.continue_run(run, answers) {
                info!(%execution, %error, "the event does not continue the run yet");
            }
        }
    }
}

/// The sessions `snapshot` waits for that a `terminal.run` action node in
/// wait mode started (never an Interactive Terminal's, which is the
/// user's); none when the graph is not known.
pub(super) fn waited_action_sessions(
    graph: Option<&deckpilot_core::graph::WorkflowGraph>,
    waiting: &BTreeMap<NodeId, Interaction>,
) -> Vec<u64> {
    let Some(graph) = graph else {
        return Vec::new();
    };
    waiting
        .values()
        .filter_map(|interaction| {
            let InteractionKind::TerminalSession { session, .. } = interaction.kind else {
                return None;
            };
            graph
                .node(&interaction.node)
                .is_some_and(|n| matches!(n.kind, deckpilot_core::graph::NodeKind::Action { .. }))
                .then_some(session)
        })
        .collect()
}

/// Every session `waiting` waits for.
fn waited_sessions(waiting: &BTreeMap<NodeId, Interaction>) -> impl Iterator<Item = u64> + '_ {
    waiting
        .values()
        .filter_map(|interaction| match interaction.kind {
            InteractionKind::TerminalSession { session, .. } => Some(session),
            _ => None,
        })
}

/// The `sessionFinished` answers of `run`'s waits for terminal sessions
/// that ended (with their result, however they ended) or are gone (`lost`).
fn session_answers(
    run: &WaitingRun,
    sessions: &[deckpilot_ipc::terminal::TerminalSession],
) -> BTreeMap<NodeId, Answer> {
    use deckpilot_core::terminal::{SessionExit, TerminalResult};
    run.snapshot
        .waiting
        .values()
        .filter_map(|i| {
            let InteractionKind::TerminalSession { session, .. } = i.kind else {
                return None;
            };
            let result = match sessions.iter().find(|s| s.id == session) {
                None => TerminalResult::lost(session),
                Some(found) => {
                    let exit = found.exit.as_ref()?;
                    TerminalResult::ended(
                        session,
                        found.started_at,
                        &SessionExit {
                            code: exit.code,
                            signal: exit.signal.clone(),
                            terminated: exit.terminated,
                            ended_at: exit.ended_at,
                        },
                    )
                }
            };
            Some((i.node.clone(), Answer::SessionFinished { result }))
        })
        .collect()
}

/// Turns `run`'s waits at Interactive Terminal steps whose session the
/// user stopped or closed (`cancelled`, `lost`) into questions to the user
/// and takes their answers out; whether any did.
fn ask_for_stopped_sessions(run: &mut WaitingRun, answers: &mut BTreeMap<NodeId, Answer>) -> bool {
    use deckpilot_core::terminal::TerminalStatus;
    let graph = run.definition.graph.clone();
    let mut asked = false;
    answers.retain(|node, answer| {
        let stopped = matches!(answer, Answer::SessionFinished { result }
            if matches!(result.status, TerminalStatus::Cancelled | TerminalStatus::Lost));
        let terminal_step = graph
            .as_ref()
            .and_then(|g| g.node(node))
            .is_some_and(|n| matches!(n.kind, deckpilot_core::graph::NodeKind::Terminal(_)));
        if !(stopped && terminal_step) {
            return true;
        }
        if let Some(interaction) = run.snapshot.waiting.get_mut(node) {
            interaction.kind = InteractionKind::Interrupted {
                effect: deckpilot_core::graph::ActionEffect::Modifies,
            };
            asked = true;
        }
        false
    });
    asked
}

/// After a restart: turns the waits of `run` for sessions that no longer
/// exist (sessions end with the agent, and their ids start again) into
/// questions to the user (retry or mark as done); whether any did.
fn close_lost_sessions(
    run: &mut WaitingRun,
    sessions: &[deckpilot_ipc::terminal::TerminalSession],
) -> bool {
    let mut lost = false;
    for interaction in run.snapshot.waiting.values_mut() {
        if let InteractionKind::TerminalSession { session, .. } = interaction.kind
            && !sessions.iter().any(|s| s.id == session)
        {
            interaction.kind = InteractionKind::Interrupted {
                effect: deckpilot_core::graph::ActionEffect::Modifies,
            };
            lost = true;
        }
    }
    lost
}

fn info_of(
    stored: &StoredRevision,
    head: Option<u32>,
    paused: &BTreeMap<u32, u32>,
) -> WorkflowRevisionInfo {
    WorkflowRevisionInfo {
        revision: stored.revision,
        state: if stored.published {
            RevisionState::Published
        } else {
            RevisionState::Draft
        },
        definition_version: stored.definition_version.clone(),
        created_at: stored.created_at,
        published_at: stored.published_at,
        note: stored.note.clone(),
        head: stored.published && Some(stored.revision) == head,
        paused_runs: paused.get(&stored.revision).copied().unwrap_or(0),
    }
}

/// The transcript of a paused run: its interactive nodes in the order
/// they were resolved, then those it waits at.
fn transcript_of(definition: &Workflow, snapshot: &RunSnapshot) -> Vec<TranscriptEntry> {
    let Some(graph) = &definition.graph else {
        return Vec::new();
    };
    // Reports and outputs are runtime state of the snapshot; read through
    // its stored form.
    let json = serde_json::to_value(snapshot).unwrap_or_default();
    let outputs: BTreeMap<String, BTreeMap<String, String>> =
        serde_json::from_value(json["outputs"].clone()).unwrap_or_default();
    let reports: Vec<deckpilot_core::graph::NodeReport> =
        serde_json::from_value(json["reports"].clone()).unwrap_or_default();
    let mut entries = Vec::new();
    for report in &reports {
        let Some(node) = graph.node(&report.node) else {
            continue;
        };
        if !node.kind.is_interactive() {
            continue;
        }
        let specs = deckpilot_core::graph::interactive_outputs(&node.kind);
        let values = outputs
            .get(report.node.as_str())
            .cloned()
            .unwrap_or_default();
        let sensitive = specs
            .iter()
            .any(|spec| spec.sensitive && values.contains_key(&spec.key));
        let answer = if sensitive {
            Some(MASK.to_owned())
        } else {
            ["answer", "value", "values", "label"]
                .iter()
                .find_map(|key| values.get(*key).cloned())
                .or_else(|| {
                    (!values.is_empty()).then(|| {
                        values
                            .iter()
                            .map(|(k, v)| format!("{k}: {v}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                })
        };
        entries.push(TranscriptEntry {
            node: report.node.clone(),
            label: (!node.label.is_empty()).then(|| node.label.clone()),
            answer,
            sensitive,
            answered_at: None,
        });
    }
    for interaction in snapshot.waiting.values() {
        entries.push(TranscriptEntry {
            node: interaction.node.clone(),
            label: (!interaction.label.is_empty()).then(|| interaction.label.clone()),
            answer: None,
            sensitive: false,
            answered_at: None,
        });
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waits(sessions: &[(&str, u64)]) -> BTreeMap<NodeId, Interaction> {
        sessions
            .iter()
            .map(|(node, session)| {
                let node = NodeId::new(*node).unwrap();
                (
                    node.clone(),
                    Interaction {
                        node,
                        label: String::new(),
                        kind: InteractionKind::TerminalSession {
                            session: *session,
                            program: "sh".into(),
                        },
                    },
                )
            })
            .collect()
    }

    /// Only a `terminal.run` action's session is DeckPilot's to stop when
    /// nobody waits for it; an Interactive Terminal's is the user's, and
    /// without the graph nothing is guessed.
    #[test]
    fn only_sessions_of_action_nodes_are_stopped() {
        let graph: deckpilot_core::graph::WorkflowGraph = serde_json::from_value(serde_json::json!({
            "version": 2,
            "nodes": [
                {"id": "start", "type": "trigger"},
                {"id": "run", "type": "action", "action": deckpilot_core::ActionInstanceId::new()},
                {"id": "shell", "type": "terminal",
                 "command": {"type": "template", "template": "sh"},
                 "policy": {"timeoutMs": 1000, "retries": 0, "retryDelayMs": 0, "onError": "stop"}},
            ],
            "edges": [{"from": "start", "to": "run"}, {"from": "start", "to": "shell"}],
        }))
        .unwrap();
        let waiting = waits(&[("run", 4), ("shell", 5)]);
        assert_eq!(waited_action_sessions(Some(&graph), &waiting), [4]);
        assert_eq!(waited_action_sessions(None, &waiting), Vec::<u64>::new());
    }
}
