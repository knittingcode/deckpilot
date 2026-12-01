//! Interactive workflows of protocol 24 (capability
//! `interactiveWorkflows`): runs paused at a question, checklist or wait
//! (`deckpilot_core::graph::interactive`, `docs/workflow-graphs.md`).
//!
//! The app lists the paused runs of the active profile
//! (`listPendingInteractions`), answers a question or completes a
//! checklist (`answerInteraction`), and ticks checklist items one by one
//! (`setChecklistItem`); every change is announced with
//! `pendingInteractionsChanged` (desktop clients only, never with an
//! answer). Answers are checked by the agent; a refused answer leaves the
//! run waiting and the error says what is wrong.
//!
//! A client of protocol 23 or older never sends these requests (refused
//! locally, and by the agent from such a connection), receives no
//! `pendingInteractionsChanged` event, and sees a paused run's state as
//! `running` ([`crate::protocol::Response::for_protocol`]).

use serde::{Deserialize, Serialize};

use deckpilot_core::graph::Interaction;
use deckpilot_core::{ExecutionId, ExecutionTrigger, WorkflowId};

/// The protocol of interactive workflows.
pub const INTERACTIVE_WORKFLOWS_PROTOCOL: u32 = 24;

/// A run of the active profile that waits for the user (or for a Wait).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent flags on the wire.
pub struct PendingRun {
    pub execution: ExecutionId,
    pub workflow: WorkflowId,
    /// The workflow's name when the run started.
    pub workflow_name: String,
    pub trigger: ExecutionTrigger,
    /// Milliseconds since the Unix epoch.
    pub started_at: u64,
    /// When the run paused or its progress last changed.
    pub updated_at: u64,
    /// The workflow was edited since the run started: the run continues
    /// with the version it started with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub definition_changed: bool,
    /// The workflow was deleted since; the run can still be answered or
    /// cancelled.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workflow_deleted: bool,
    /// What it waits for, in the order of the graph.
    pub interactions: Vec<Interaction>,
    /// The workflow revision it runs (protocol 26).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    /// The label of its business state (protocol 26).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_state: Option<String>,
    /// A test run (protocol 26).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test: bool,
    /// Nodes this client cannot show were left out: it can still cancel
    /// the run (a client older than protocol 26).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsupported: bool,
    /// Whether the run can go back (`rewindInteraction`), and to where
    /// (protocol 26). `None`: there is no earlier question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<BackTarget>,
    /// Terminal sessions the run started, by id (protocol 26): the app
    /// offers to open them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_sessions: Vec<u64>,
    /// The session an Interactive Terminal node of the run waits for
    /// (protocol 26): the app opens it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_session_id: Option<u64>,
}

/// Where a paused run can go back to, or what prevents it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackTarget {
    /// The question going back returns to (`rewindInteraction`'s `toNode`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<deckpilot_core::graph::NodeId>,
    /// The node since that question that opened or changed something:
    /// going back would repeat it, so it is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<deckpilot_core::graph::NodeId>,
}

impl PendingRun {
    /// The run as a client before protocol 26 knows it: the interactions
    /// of decision nodes left out (flagged `unsupported`), the trigger
    /// `test` as `other`, no revision, state or test flag.
    pub fn without_decisions(&mut self) {
        let before = self.interactions.len();
        self.interactions.retain(|i| !i.kind.is_version_2());
        self.unsupported = self.interactions.len() != before;
        self.revision = None;
        self.business_state = None;
        self.test = false;
        self.back = None;
        self.terminal_sessions.clear();
        self.terminal_session_id = None;
        if self.trigger == ExecutionTrigger::Test {
            self.trigger = ExecutionTrigger::Other;
        }
    }
}
