//! Test runs (decision 8): a workflow runs with mocked results for the
//! nodes that would act outside DeckPilot. A node with a mock returns it
//! and never runs. Without a mock, a Run Command node and an action that
//! opens or changes something ([`super::ActionEffect`] other than
//! read-only) are skipped with empty outputs, unless the user allowed side
//! effects for this run; read-only actions run for real. Questions and
//! checklists are asked as in any run.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::NodeId;

/// The result a node gives in a test run instead of running.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mock {
    /// The node's outputs (for a Run Command node: `stdout`, …).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, String>,
    /// A Run Command node's exit code (0 when unset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The node fails with this code instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail: Option<String>,
}

/// How a test run treats nodes with effects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestMode {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mocks: BTreeMap<NodeId, Mock>,
    /// Nodes without a mock that open or change something run for real.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_side_effects: bool,
}

/// What a paused test run keeps (snapshot version 3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestRun {
    #[serde(flatten)]
    pub mode: TestMode,
}
