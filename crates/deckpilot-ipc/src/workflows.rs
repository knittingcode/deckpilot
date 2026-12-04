//! Decision workflows of protocol 26 (capability `decisionWorkflows`,
//! `docs/workflow-graphs.md`): workflow revisions, enabling and disabling a
//! workflow, test runs, going back in a paused run and its transcript.
//!
//! - **Revisions** (decision 1): saving a workflow publishes a new
//!   revision, as before; a draft is kept apart until it is published or
//!   discarded. Published revisions never change; restoring revision N
//!   publishes a copy of it. Runs keep the revision they started on.
//! - **Enabled** (`setWorkflowEnabled`): a disabled workflow keeps its keys
//!   and triggers but nothing starts it (`workflowDisabled`).
//! - **Test runs** (decision 8, `startWorkflowTest`): the draft or a
//!   revision with mocked results for the nodes that act outside DeckPilot;
//!   recorded with the trigger `test`.
//! - **Back** (`rewindInteraction`): a paused run returns to an earlier
//!   question when nothing after it opened or changed anything.
//! - **Transcript** (`getRunTranscript`): what a run asked and the answers
//!   given, sensitive answers masked.
//!
//! Desktop clients only. A client of protocol 25 or older never sends these
//! requests (refused locally, and by the agent from such a connection),
//! receives a paused run without the interactions it cannot show (flagged
//! `unsupported`, so it can still be cancelled), and sees the trigger
//! `test` as `other` ([`crate::protocol::Response::for_protocol`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use deckpilot_core::graph::NodeId;
use deckpilot_core::graph::test_mode::TestMode;

/// The protocol of decision workflows.
pub const WORKFLOW_DECISIONS_PROTOCOL: u32 = deckpilot_core::variables::DECISION_WORKFLOWS_PROTOCOL;

/// Refusal reasons of protocol 26.
pub mod reason {
    /// The workflow is disabled: nothing starts it.
    pub const WORKFLOW_DISABLED: &str = "workflowDisabled";
    /// A paused run's revision uses something this build cannot run.
    pub const WORKFLOW_REVISION_INCOMPATIBLE: &str = "workflowRevisionIncompatible";
    /// The profile already has as many paused runs as it may (64). A
    /// workflow with as many paused runs as it may (four started by hand,
    /// or one for a trigger) is `workflowPaused`.
    pub const WORKFLOW_PAUSED_LIMIT: &str = "workflowPausedLimit";
    /// A workflow at its paused-run limit.
    pub const WORKFLOW_PAUSED: &str = "workflowPaused";
    /// Going back would repeat something that opened or changed anything.
    pub const REWIND_REFUSED: &str = "rewindRefused";
    /// No such revision (or no draft).
    pub const REVISION_NOT_FOUND: &str = "revisionNotFound";
    /// A workflow file of a format this build cannot read (a newer one).
    pub const WORKFLOW_FILE_FORMAT: &str = "workflowFileFormat";
    /// Not a workflow file, or one that is damaged or too large.
    pub const WORKFLOW_FILE_INVALID: &str = "workflowFileInvalid";
}

/// The largest workflow file `exportWorkflowFile` and `importWorkflowFile`
/// carry (within one IPC message).
pub const MAX_WORKFLOW_FILE_BYTES: usize = 48 * 1024;

/// What `importWorkflowFile` kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowFileImport {
    /// The workflow whose draft the file became: a new id, or the
    /// workflow named by `replace`.
    pub workflow: deckpilot_core::WorkflowId,
    /// Always the draft (0): an import is never published.
    pub revision: u32,
    /// Whether the draft is of a workflow the profile has (`replace`).
    pub existing: bool,
    /// Sub-workflows kept as drafts too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_workflows: Vec<deckpilot_core::WorkflowId>,
    /// Action types the profile has no action of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_actions: Vec<String>,
    /// Project variables the profile does not define.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_project_variables: Vec<String>,
    /// Nodes (`<workflow id>/<node id>`) whose command the user sets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands_to_set: Vec<String>,
}

/// Whether a revision is published or the workflow's draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RevisionState {
    Published,
    Draft,
}

/// One revision of a workflow, without its definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRevisionInfo {
    /// 1, 2, …: published revisions; 0: the draft (`state` `draft`).
    pub revision: u32,
    pub state: RevisionState,
    /// The definition's version (SHA-256 of its canonical JSON).
    pub definition_version: String,
    /// Milliseconds since the Unix epoch.
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The published revision new runs start on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub head: bool,
    /// Runs that are paused on it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub paused_runs: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's signature
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// Which definition a test run uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TestSource {
    /// The workflow's draft.
    Draft,
    /// A revision (published or not).
    Revision { revision: u32 },
}

/// A test run as `startWorkflowTest` asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTest {
    pub workflow: deckpilot_core::WorkflowId,
    pub source: TestSource,
    /// Values of the workflow's inputs, by key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, String>,
    /// Mocks and whether unmocked nodes with effects run for real.
    #[serde(default)]
    pub mode: TestMode,
}

/// One step of a run's transcript: what it asked and the answer given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEntry {
    pub node: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The answer as text; `••••` for a sensitive one. `None` while it is
    /// still waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The answer was sensitive (masked).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    /// Milliseconds since the Unix epoch, when it was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interactions::PendingRun;
    use crate::protocol::{Capability, Request, Response};
    use deckpilot_core::{ExecutionId, ExecutionTrigger, WorkflowId};

    fn run(trigger: ExecutionTrigger) -> PendingRun {
        let interactions = serde_json::from_value(serde_json::json!([
            {"node": "ask", "type": "question", "prompt": "Go?", "answer": {"type": "yesNo"}},
            {"node": "pick", "type": "dynamicChoice", "prompt": "Which task?", "options": []},
            {"node": "allow", "type": "consent", "executable": "/opt/bonprix/bin/bonprix"},
            {"node": "list", "type": "checklist", "items": [], "completion": {"type": "all"},
             "autoContinue": true},
        ]))
        .unwrap();
        PendingRun {
            execution: ExecutionId::new(),
            workflow: WorkflowId::new(),
            workflow_name: "After meeting".into(),
            trigger,
            started_at: 1,
            updated_at: 2,
            definition_changed: false,
            workflow_deleted: false,
            interactions,
            revision: Some(3),
            business_state: Some("Planning".into()),
            test: true,
            unsupported: false,
            back: None,
            terminal_sessions: vec![3],
            terminal_session_id: Some(3),
        }
    }

    /// A client of protocol 25 sees a paused run with only the questions
    /// and checklists it knows (flagged `unsupported`, so it can still
    /// cancel it), the trigger `test` as `other`, and no revision, state
    /// or test flag; a client of 26 sees everything.
    #[test]
    fn protocol_25_client_sees_v24_v25_interactions_only() {
        let full = Response::PendingInteractions {
            runs: vec![run(ExecutionTrigger::Test)],
        };
        assert_eq!(full.clone().for_protocol(26), full);
        let Response::PendingInteractions { runs } = full.for_protocol(25) else {
            panic!()
        };
        let nodes: Vec<&str> = runs[0]
            .interactions
            .iter()
            .map(|i| i.node.as_str())
            .collect();
        assert_eq!(nodes, ["ask", "list"]);
        assert!(runs[0].unsupported);
        assert_eq!(runs[0].trigger, ExecutionTrigger::Other);
        assert_eq!(
            (
                runs[0].revision,
                runs[0].business_state.as_ref(),
                runs[0].test
            ),
            (None, None, false)
        );
        // Nothing to leave out: not flagged.
        let mut plain = run(ExecutionTrigger::Device);
        plain.interactions.retain(|i| !i.kind.is_version_2());
        let Response::PendingRun { run: Some(older) } = (Response::PendingRun {
            run: Some(Box::new(plain)),
        })
        .for_protocol(25) else {
            panic!()
        };
        assert!(!older.unsupported);
        assert_eq!(older.trigger, ExecutionTrigger::Device);
    }

    /// Events too: a client below 26 gets run summaries without the
    /// fields of decision workflows.
    #[test]
    fn execution_events_are_downgraded_below_26() {
        use crate::protocol::AgentEvent;
        let mut summary: deckpilot_core::ExecutionSummary =
            serde_json::from_value(serde_json::json!({
                "id": ExecutionId::new().to_string(), "workflow": WorkflowId::new().to_string(),
                "workflowName": "w", "profile": deckpilot_core::ProfileId::new().to_string(),
                "trigger": "test", "state": "waiting", "startedAt": 1, "totalNodes": 1,
                "completedNodes": 0
            }))
            .unwrap();
        summary.revision = Some(2);
        summary.business_state = Some("Planning".into());
        summary.test = true;
        summary.terminal_sessions = vec![7];
        let event = AgentEvent::ExecutionStarted {
            execution: summary.clone(),
        };
        assert_eq!(event.clone().for_protocol(26), Some(event.clone()));
        let Some(AgentEvent::ExecutionStarted { execution }) = event.for_protocol(25) else {
            panic!()
        };
        assert_eq!(execution.trigger, ExecutionTrigger::Other);
        assert_eq!(
            (execution.revision, execution.business_state, execution.test),
            (None, None, false)
        );
        assert_eq!(execution.terminal_sessions, Vec::<u64>::new());
    }

    #[test]
    fn the_requests_and_the_capability_are_protocol_26() {
        let workflow = WorkflowId::new();
        for request in [
            Request::ListWorkflowRevisions { workflow },
            Request::SetWorkflowEnabled {
                workflow,
                enabled: false,
            },
            Request::GetRunTranscript {
                execution: ExecutionId::new(),
            },
        ] {
            assert_eq!(request.since_protocol(), WORKFLOW_DECISIONS_PROTOCOL);
        }
        assert!(!Capability::of_protocol(25).contains(&Capability::DecisionWorkflows));
        assert!(Capability::of_protocol(26).contains(&Capability::DecisionWorkflows));
        assert_eq!(
            serde_json::to_value(Capability::DecisionWorkflows).unwrap(),
            "decisionWorkflows"
        );
    }

    #[test]
    fn the_wire_names_are_stable() {
        assert_eq!(
            serde_json::to_value(TestSource::Revision { revision: 3 }).unwrap(),
            serde_json::json!({"type": "revision", "revision": 3})
        );
        assert_eq!(
            serde_json::to_value(RevisionState::Draft).unwrap(),
            serde_json::json!("draft")
        );
        let info = WorkflowRevisionInfo {
            revision: 2,
            state: RevisionState::Published,
            definition_version: "abc".into(),
            created_at: 1,
            published_at: Some(2),
            note: None,
            head: true,
            paused_runs: 0,
        };
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            serde_json::json!({
                "revision": 2, "state": "published", "definitionVersion": "abc",
                "createdAt": 1, "publishedAt": 2, "head": true,
            })
        );
    }
}
