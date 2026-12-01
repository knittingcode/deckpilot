//! Business states of a run (decision 5: per run): a workflow may declare
//! states such as *open*, *in progress* and *done* and the transitions
//! between them; a [`super::NodeKind::Transition`] node moves the run to
//! another state when a declared transition allows it. The state is part
//! of the run, not of anything outside it: `workflow.state` reads it, the
//! run's history shows its label. It is distinct from the execution state
//! (running, waiting, succeeded).
//!
//! A state may have entry and exit actions: a non-interactive workflow the
//! engine runs (as a sub-workflow, bounded by [`super::MAX_NESTING`]) when
//! a transition enters or leaves it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::Predicate;
use crate::WorkflowId;

/// Most states a workflow declares.
pub const MAX_STATES: usize = 16;
/// Most transitions a workflow declares.
pub const MAX_TRANSITIONS: usize = 64;

/// A business state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusinessState {
    /// 1–64 letters, digits, `_` (what `workflow.state` reads).
    pub key: String,
    /// What people see (history, pending tasks).
    pub label: String,
    /// The run's business is finished in this state; leaving it needs a
    /// transition marked `reopen`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
}

/// A transition the workflow allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateTransition {
    pub from: String,
    pub to: String,
    /// The transition is allowed only when this holds at the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Predicate>,
    /// Leaves a terminal state (reopens the run's business).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reopen: bool,
}

/// The states and transitions of a workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateMachine {
    /// The state every run starts in.
    pub initial: String,
    pub states: Vec<BusinessState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<StateTransition>,
    /// Entry actions: a workflow run when a transition enters the state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub on_enter: BTreeMap<String, WorkflowId>,
    /// Exit actions: a workflow run when a transition leaves the state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub on_exit: BTreeMap<String, WorkflowId>,
}

impl StateMachine {
    pub fn state(&self, key: &str) -> Option<&BusinessState> {
        self.states.iter().find(|s| s.key == key)
    }

    /// The transitions from `from` to `to` (several may differ in `when`).
    pub fn transitions_between<'a>(
        &'a self,
        from: &'a str,
        to: &'a str,
    ) -> impl Iterator<Item = &'a StateTransition> + 'a {
        self.transitions
            .iter()
            .filter(move |t| t.from == from && t.to == to)
    }

    /// Problems of the declaration itself, as messages (the validator
    /// reports them with code `state-unknown` or `transition-invalid`).
    pub fn problems(&self) -> Vec<(&'static str, String)> {
        let mut problems = Vec::new();
        if self.states.is_empty() || self.states.len() > MAX_STATES {
            problems.push((
                "state-unknown",
                format!("a workflow has 1 to {MAX_STATES} states"),
            ));
        }
        if self.transitions.len() > MAX_TRANSITIONS {
            problems.push((
                "transition-invalid",
                format!("a workflow has at most {MAX_TRANSITIONS} transitions"),
            ));
        }
        let mut keys = BTreeSet::new();
        for state in &self.states {
            if !super::mapping::is_value_key(&state.key) {
                problems.push((
                    "state-unknown",
                    format!(
                        "`{}` is not a valid state key: use 1–64 letters, digits and `_`",
                        state.key
                    ),
                ));
            }
            if !keys.insert(state.key.as_str()) {
                problems.push((
                    "state-unknown",
                    format!("the state `{}` is declared twice", state.key),
                ));
            }
            if state.label.trim().is_empty()
                || state.label.chars().count() > super::interactive::MAX_PROMPT
            {
                problems.push((
                    "state-unknown",
                    format!(
                        "the state `{}` needs a label of 1 to 500 characters",
                        state.key
                    ),
                ));
            }
        }
        if !keys.contains(self.initial.as_str()) {
            problems.push((
                "state-unknown",
                format!("the initial state `{}` is not declared", self.initial),
            ));
        }
        let mut pairs = BTreeSet::new();
        for transition in &self.transitions {
            for end in [&transition.from, &transition.to] {
                if !keys.contains(end.as_str()) {
                    problems.push((
                        "state-unknown",
                        format!("a transition names the undeclared state `{end}`"),
                    ));
                }
            }
            if transition.from == transition.to {
                problems.push((
                    "transition-invalid",
                    format!("the transition from `{}` leads back to it", transition.from),
                ));
            }
            if self.state(&transition.from).is_some_and(|s| s.terminal) && !transition.reopen {
                problems.push((
                    "transition-invalid",
                    format!(
                        "`{}` is a final state; a transition out of it must reopen",
                        transition.from
                    ),
                ));
            }
            if transition.when.is_none()
                && !pairs.insert((transition.from.as_str(), transition.to.as_str()))
            {
                problems.push((
                    "transition-invalid",
                    format!(
                        "the transition from `{}` to `{}` is declared twice",
                        transition.from, transition.to
                    ),
                ));
            }
        }
        for key in self.on_enter.keys().chain(self.on_exit.keys()) {
            if !keys.contains(key.as_str()) {
                problems.push((
                    "state-unknown",
                    format!("an entry or exit action names the undeclared state `{key}`"),
                ));
            }
        }
        problems
    }

    /// States no transition reaches from the initial one.
    pub fn unreachable(&self) -> Vec<&str> {
        let mut reached = BTreeSet::from([self.initial.as_str()]);
        loop {
            let before = reached.len();
            for transition in &self.transitions {
                if reached.contains(transition.from.as_str()) {
                    reached.insert(transition.to.as_str());
                }
            }
            if reached.len() == before {
                break;
            }
        }
        self.states
            .iter()
            .map(|s| s.key.as_str())
            .filter(|key| !reached.contains(key))
            .collect()
    }
}
