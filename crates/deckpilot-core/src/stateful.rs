//! Stateful key bindings (`docs/gestures-and-work-session.md`, section 4).
//!
//! A stateful key asks a built-in state machine for an operation, and
//! which operation depends on the machine's state **at the press** and on
//! the gesture. The binding never sets state itself: it names an
//! operation, and the machine's owner checks its guards against its
//! current state before it applies it.
//!
//! - **Typed.** Each machine declares its states and operations as closed
//!   Rust enums, and its rules are `(state, gesture) → operation` data. A
//!   binding cannot name a state or operation its machine does not have
//!   (it does not decode), and there are no expressions, conditions or
//!   scripts.
//! - **Explicit transitions.** [`StateMachine::ALLOWED`] lists the
//!   operations a key may ask for in each state; every one of them is a
//!   transition of the machine's own table (for the work session,
//!   [`crate::work_session::TRANSITIONS`]; tested below).
//! - **Validated.** [`StatefulBinding::issues`] refuses an operation that
//!   is not allowed in its state, a `(state, gesture)` listed twice, a rule
//!   for a gesture the key does not bind to the machine, and what the
//!   machine itself forbids (a work session finishes only by a click,
//!   section 5.3).
//! - **Defaults.** A binding without rules follows the machine's default
//!   table, so a key works as soon as it is assigned. The table is not
//!   stored; it may depend on the machine's options (for the work session,
//!   the verify gesture of the profile's settings).
//! - **Refined states.** A machine may refine a state for its keys (the
//!   work session's `failed`, `expired` and `completed`): a refined state
//!   follows its parent's rules unless a rule names it
//!   ([`StateMachine::parent`]).
//! - **Generic later.** Nothing here is specific to the work session but
//!   the machine's tables: a user-defined machine (`StatefulBinding::Custom`,
//!   deferred) declares states, operations, rules and faces the same way.

use std::fmt::Debug;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::gesture::{BoundGestures, Gesture};
use crate::work_session::{VerifyGesture, WorkSessionEvent, WorkSessionKeyState};

/// One rule of a stateful key: in `state`, `gesture` asks for `operation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatefulRule<S, O> {
    pub state: S,
    pub gesture: Gesture,
    pub operation: O,
}

impl<S, O> StatefulRule<S, O> {
    pub const fn new(state: S, gesture: Gesture, operation: O) -> Self {
        Self {
            state,
            gesture,
            operation,
        }
    }
}

/// A built-in state machine a key can follow. Its states, operations and
/// rules are data; nothing in a binding is evaluated.
pub trait StateMachine {
    type State: Copy + Eq + Debug + Serialize + 'static;
    type Operation: Copy + Eq + Debug + Serialize + 'static;
    /// What the default rules depend on (settings of the machine's owner).
    type Options: Copy + Default + Debug;

    /// The machine's name in a binding (`"machine": …`).
    const ID: &'static str;
    /// Shown on a key that has no label of its own.
    const NAME: &'static str;
    /// Every state, a closed list.
    const STATES: &'static [Self::State];
    /// Every operation a key can ask for, a closed list.
    const OPERATIONS: &'static [Self::Operation];
    /// The operations a key may ask for in each state.
    const ALLOWED: &'static [(Self::State, Self::Operation)];

    /// The rules of a binding that lists none.
    fn default_rules(options: Self::Options) -> Vec<StatefulRule<Self::State, Self::Operation>>;

    /// The state whose rules apply to `state` where no rule names it.
    fn parent(_state: Self::State) -> Option<Self::State> {
        None
    }

    /// Whether `gesture` may ask for `operation` at all.
    fn gesture_allowed(_operation: Self::Operation, _gesture: Gesture) -> bool {
        true
    }
}

/// What is wrong with the rules of a stateful binding.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StatefulIssue {
    #[error("`{operation}` cannot be asked for in `{state}`")]
    NotAllowed { state: String, operation: String },
    #[error("`{state}` has more than one rule for {gesture:?}")]
    DuplicateRule { state: String, gesture: Gesture },
    #[error(
        "a rule reacts to {gesture:?}, but {gesture:?} on this key is not bound to the {machine}"
    )]
    GestureNotBound {
        machine: &'static str,
        gesture: Gesture,
    },
    #[error("`{operation}` cannot be asked for by {gesture:?}")]
    GestureNotAllowed { operation: String, gesture: Gesture },
}

/// The name a value has in a document, e.g. `readyToFinish`.
fn wire_name(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        other => format!("{other:?}"),
    }
}

/// The operation `gesture` asks for in `state`, if a rule has one: the
/// binding's rules, or the machine's defaults without any; a refined state
/// without a rule of its own follows its parent.
fn operation_for<M: StateMachine>(
    rules: &[StatefulRule<M::State, M::Operation>],
    options: M::Options,
    state: M::State,
    gesture: Gesture,
) -> Option<M::Operation> {
    let defaults;
    let rules = if rules.is_empty() {
        defaults = M::default_rules(options);
        defaults.as_slice()
    } else {
        rules
    };
    let find = |state: M::State| {
        rules
            .iter()
            .find(|rule| rule.state == state && rule.gesture == gesture)
            .map(|rule| rule.operation)
    };
    find(state).or_else(|| M::parent(state).and_then(find))
}

/// Checks `rules` against the machine; `bound` are the gestures of the key
/// that are bound to this machine. Default rules for gestures the key does
/// not bind simply never fire.
fn check<M: StateMachine>(
    rules: &[StatefulRule<M::State, M::Operation>],
    bound: BoundGestures,
) -> Vec<StatefulIssue> {
    let mut issues = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        if !M::ALLOWED.contains(&(rule.state, rule.operation)) {
            issues.push(StatefulIssue::NotAllowed {
                state: wire_name(&rule.state),
                operation: wire_name(&rule.operation),
            });
        }
        if !M::gesture_allowed(rule.operation, rule.gesture) {
            issues.push(StatefulIssue::GestureNotAllowed {
                operation: wire_name(&rule.operation),
                gesture: rule.gesture,
            });
        }
        if rules[..index]
            .iter()
            .any(|other| other.state == rule.state && other.gesture == rule.gesture)
        {
            issues.push(StatefulIssue::DuplicateRule {
                state: wire_name(&rule.state),
                gesture: rule.gesture,
            });
        }
        if !bound.has(rule.gesture) {
            issues.push(StatefulIssue::GestureNotBound {
                machine: M::NAME,
                gesture: rule.gesture,
            });
        }
    }
    issues
}

/// The operations of the work session a key can ask for (section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkSessionOperation {
    /// T1: start a session.
    Start,
    /// T3: cancel the start workflow (the session goes on, with the
    /// cancelled start shown).
    CancelStart,
    /// T4/T8: check whether the session may end.
    Verify,
    /// T7: cancel the running verification.
    CancelVerification,
    /// T10: finish inside the confirmation window. Only by a click.
    Finish,
    /// T9: close the confirmation window and go on working.
    ContinueWorking,
    /// Shows what the key does next; changes nothing, never the timer.
    Status,
    /// After a failure: runs the failed start again, or checks again.
    Retry,
    /// Clears the failure or expiry the key shows; changes nothing else.
    Acknowledge,
}

impl WorkSessionOperation {
    pub const ALL: [Self; 9] = [
        Self::Start,
        Self::CancelStart,
        Self::Verify,
        Self::CancelVerification,
        Self::Finish,
        Self::ContinueWorking,
        Self::Status,
        Self::Retry,
        Self::Acknowledge,
    ];

    /// The transition the operation asks for; `None` for those that change
    /// no state (`status`, `acknowledge`) and for `retry`, which is
    /// `retryStart` or `verify` depending on what failed.
    pub fn event(self) -> Option<WorkSessionEvent> {
        match self {
            Self::Start => Some(WorkSessionEvent::Start),
            Self::CancelStart => Some(WorkSessionEvent::StartFailed),
            Self::Verify => Some(WorkSessionEvent::Verify),
            Self::CancelVerification => Some(WorkSessionEvent::VerificationFailed),
            Self::Finish => Some(WorkSessionEvent::Finish),
            Self::ContinueWorking => Some(WorkSessionEvent::ApprovalInvalidated),
            Self::Status | Self::Retry | Self::Acknowledge => None,
        }
    }

    /// Whether the operation is new in DeckPilot 0.21 (protocol 27,
    /// export payload 9): an older release cannot read a rule with it.
    pub fn since_workday(self) -> bool {
        matches!(self, Self::Status | Self::Retry | Self::Acknowledge)
    }
}

/// What the work session's default rules depend on: the profile's verify
/// gesture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkSessionRuleOptions {
    pub verify: VerifyGesture,
}

/// The work session as a key's state machine.
#[derive(Debug, Clone, Copy)]
pub struct WorkSessionMachine;

impl StateMachine for WorkSessionMachine {
    type State = WorkSessionKeyState;
    type Operation = WorkSessionOperation;
    type Options = WorkSessionRuleOptions;

    const ID: &'static str = "workSession";
    const NAME: &'static str = "Work Session";
    const STATES: &'static [WorkSessionKeyState] = &WorkSessionKeyState::ALL;
    const OPERATIONS: &'static [WorkSessionOperation] = &WorkSessionOperation::ALL;
    const ALLOWED: &'static [(WorkSessionKeyState, WorkSessionOperation)] = {
        use WorkSessionKeyState as S;
        use WorkSessionOperation as O;
        &[
            (S::Idle, O::Start),
            (S::Completed, O::Start),
            (S::Starting, O::CancelStart),
            (S::Starting, O::Status),
            (S::Working, O::Verify),
            (S::Working, O::Status),
            (S::Failed, O::Verify),
            (S::Failed, O::Status),
            (S::Failed, O::Retry),
            (S::Failed, O::Acknowledge),
            (S::VerifyingEnd, O::CancelVerification),
            (S::VerifyingEnd, O::Status),
            (S::ReadyToFinish, O::Finish),
            (S::ReadyToFinish, O::Verify),
            (S::ReadyToFinish, O::ContinueWorking),
            (S::Expired, O::Verify),
            (S::Expired, O::Status),
            (S::Expired, O::Acknowledge),
        ]
    };

    /// Section 4: a click starts, shows the status while working and
    /// confirms the end inside the window; the verify gesture (long press
    /// by default, double click by choice) starts the end-of-day check in
    /// working and expired, checks again in readyToFinish and retries
    /// after a failure; a click acknowledges a failure or an expiry; a long
    /// press cancels what runs. Double click is not bound unless it is the
    /// verify gesture, so a click never waits.
    fn default_rules(
        options: WorkSessionRuleOptions,
    ) -> Vec<StatefulRule<WorkSessionKeyState, WorkSessionOperation>> {
        use Gesture as G;
        use WorkSessionKeyState as S;
        use WorkSessionOperation as O;
        let verify = options.verify.gesture();
        vec![
            StatefulRule::new(S::Idle, G::Click, O::Start),
            StatefulRule::new(S::Completed, G::Click, O::Start),
            StatefulRule::new(S::Starting, G::LongPress, O::CancelStart),
            StatefulRule::new(S::Working, G::Click, O::Status),
            StatefulRule::new(S::Working, verify, O::Verify),
            StatefulRule::new(S::Failed, G::Click, O::Acknowledge),
            StatefulRule::new(S::Failed, verify, O::Retry),
            StatefulRule::new(S::VerifyingEnd, G::LongPress, O::CancelVerification),
            StatefulRule::new(S::ReadyToFinish, G::Click, O::Finish),
            StatefulRule::new(S::ReadyToFinish, verify, O::Verify),
            StatefulRule::new(S::Expired, G::Click, O::Acknowledge),
            StatefulRule::new(S::Expired, verify, O::Verify),
        ]
    }

    fn parent(state: WorkSessionKeyState) -> Option<WorkSessionKeyState> {
        state.parent()
    }

    /// Finishing is a single click on the key only (D11, section 5.3).
    fn gesture_allowed(operation: WorkSessionOperation, gesture: Gesture) -> bool {
        operation != WorkSessionOperation::Finish || gesture == Gesture::Click
    }
}

/// What a stateful key follows, and its rules. Stored in a binding as
/// `{"type": "stateful", "machine": "workSession", "rules": [...]}`.
///
/// A key reacts to a gesture through the machine only if that gesture's
/// binding on the key is stateful; every stateful binding of one key
/// carries the same machine and rules.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "machine", rename_all = "camelCase")]
pub enum StatefulBinding {
    WorkSession {
        /// Empty: the machine's default rules.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rules: Vec<StatefulRule<WorkSessionKeyState, WorkSessionOperation>>,
    },
}

impl StatefulBinding {
    /// The work session with its default rules.
    pub fn work_session() -> Self {
        Self::WorkSession { rules: Vec::new() }
    }

    /// The machine's name in a binding.
    pub fn machine(&self) -> &'static str {
        match self {
            Self::WorkSession { .. } => WorkSessionMachine::ID,
        }
    }

    /// Shown on a key without a label of its own.
    pub fn name(&self) -> &'static str {
        match self {
            Self::WorkSession { .. } => WorkSessionMachine::NAME,
        }
    }

    /// The operation of the work session that `gesture` asks for when the
    /// key was pressed in `state`; `None`: the gesture does nothing there.
    /// `options` shape the default rules of a binding without rules.
    pub fn work_session_operation(
        &self,
        state: WorkSessionKeyState,
        gesture: Gesture,
        options: WorkSessionRuleOptions,
    ) -> Option<WorkSessionOperation> {
        match self {
            Self::WorkSession { rules } => {
                operation_for::<WorkSessionMachine>(rules, options, state, gesture)
            }
        }
    }

    /// Whether a rule uses a state or operation new in DeckPilot 0.21
    /// (export payload 9): an older release cannot read the binding.
    pub fn uses_workday_rules(&self) -> bool {
        match self {
            Self::WorkSession { rules } => rules.iter().any(|rule| {
                rule.operation.since_workday()
                    || matches!(
                        rule.state,
                        WorkSessionKeyState::Failed
                            | WorkSessionKeyState::Expired
                            | WorkSessionKeyState::Completed
                    )
            }),
        }
    }

    /// What is wrong with the rules, given the gestures of the key that
    /// are bound to this machine.
    pub fn issues(&self, bound: BoundGestures) -> Vec<StatefulIssue> {
        match self {
            Self::WorkSession { rules } => check::<WorkSessionMachine>(rules, bound),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_session::{TRANSITIONS, WorkSessionState};

    use Gesture as G;
    use WorkSessionKeyState as S;
    use WorkSessionOperation as O;

    fn bound(gestures: &[Gesture]) -> BoundGestures {
        BoundGestures {
            click: gestures.contains(&G::Click),
            double_click: gestures.contains(&G::DoubleClick),
            long_press: gestures.contains(&G::LongPress),
        }
    }

    fn rules(list: &[(S, G, O)]) -> StatefulBinding {
        StatefulBinding::WorkSession {
            rules: list
                .iter()
                .map(|(s, g, o)| StatefulRule::new(*s, *g, *o))
                .collect(),
        }
    }

    const LONG: WorkSessionRuleOptions = WorkSessionRuleOptions {
        verify: VerifyGesture::LongPress,
    };
    const DOUBLE: WorkSessionRuleOptions = WorkSessionRuleOptions {
        verify: VerifyGesture::DoubleClick,
    };

    #[test]
    fn every_allowed_operation_is_a_transition_of_the_machine() {
        for (state, operation) in WorkSessionMachine::ALLOWED {
            assert!(WorkSessionMachine::STATES.contains(state));
            assert!(WorkSessionMachine::OPERATIONS.contains(operation));
            let machine = state.machine_state();
            match operation.event() {
                Some(event) => assert!(
                    TRANSITIONS
                        .iter()
                        .any(|(from, on, _)| *from == machine && *on == event),
                    "{state:?} {operation:?}"
                ),
                // Retry is a transition of what failed: the start again
                // (`retryStart`) or a new check (`verify`).
                None if *operation == O::Retry => {
                    for event in [WorkSessionEvent::RetryStart, WorkSessionEvent::Verify] {
                        assert!(
                            TRANSITIONS
                                .iter()
                                .any(|(from, on, _)| *from == machine && *on == event)
                        );
                    }
                }
                // Status and acknowledge change no state.
                None => assert!(matches!(operation, O::Status | O::Acknowledge)),
            }
        }
        // Stopping takes no operation from a key.
        assert!(
            !WorkSessionMachine::ALLOWED
                .iter()
                .any(|(state, _)| *state == S::Stopping)
        );
        assert!(
            !WorkSessionMachine::ALLOWED
                .iter()
                .any(|(state, _)| state.machine_state() == WorkSessionState::Stopping)
        );
    }

    #[test]
    fn the_default_rules_are_valid_and_follow_the_document() {
        for options in [LONG, DOUBLE] {
            let defaults = StatefulBinding::WorkSession {
                rules: WorkSessionMachine::default_rules(options),
            };
            assert_eq!(
                defaults.issues(bound(&[G::Click, G::LongPress, options.verify.gesture()])),
                []
            );
        }
        let key = StatefulBinding::work_session();
        let op = |state, gesture| key.work_session_operation(state, gesture, LONG);
        assert_eq!(op(S::Idle, G::Click), Some(O::Start));
        assert_eq!(op(S::Idle, G::LongPress), None);
        assert_eq!(op(S::Completed, G::Click), Some(O::Start));
        assert_eq!(op(S::Starting, G::Click), None);
        assert_eq!(op(S::Starting, G::LongPress), Some(O::CancelStart));
        // A click while working only shows the status; the long press
        // starts the end-of-day check, with or without a workflow.
        assert_eq!(op(S::Working, G::Click), Some(O::Status));
        assert_eq!(op(S::Working, G::LongPress), Some(O::Verify));
        assert_eq!(op(S::Failed, G::Click), Some(O::Acknowledge));
        assert_eq!(op(S::Failed, G::LongPress), Some(O::Retry));
        // Duplicate clicks while checking do nothing.
        assert_eq!(op(S::VerifyingEnd, G::Click), None);
        assert_eq!(
            op(S::VerifyingEnd, G::LongPress),
            Some(O::CancelVerification)
        );
        assert_eq!(op(S::ReadyToFinish, G::Click), Some(O::Finish));
        assert_eq!(op(S::ReadyToFinish, G::LongPress), Some(O::Verify));
        assert_eq!(op(S::Expired, G::Click), Some(O::Acknowledge));
        assert_eq!(op(S::Expired, G::LongPress), Some(O::Verify));
        assert_eq!(op(S::Stopping, G::Click), None);
        // No default rule for double click: binding it would only delay
        // the click.
        for state in S::ALL {
            assert_eq!(op(state, G::DoubleClick), None);
        }
        // With double click as the verify gesture, it takes the long
        // press's place for checking; cancelling stays a long press.
        let op = |state, gesture| key.work_session_operation(state, gesture, DOUBLE);
        assert_eq!(op(S::Working, G::DoubleClick), Some(O::Verify));
        assert_eq!(op(S::Working, G::LongPress), None);
        assert_eq!(op(S::Expired, G::DoubleClick), Some(O::Verify));
        assert_eq!(op(S::ReadyToFinish, G::DoubleClick), Some(O::Verify));
        assert_eq!(op(S::Failed, G::DoubleClick), Some(O::Retry));
        assert_eq!(
            op(S::VerifyingEnd, G::LongPress),
            Some(O::CancelVerification)
        );
        assert_eq!(op(S::ReadyToFinish, G::Click), Some(O::Finish));
    }

    #[test]
    fn own_rules_replace_the_defaults_and_refined_states_follow_their_parent() {
        let key = rules(&[
            (S::Idle, G::DoubleClick, O::Start),
            (S::Working, G::Click, O::Verify),
            (S::ReadyToFinish, G::LongPress, O::ContinueWorking),
        ]);
        assert_eq!(
            key.issues(bound(&[G::Click, G::DoubleClick, G::LongPress])),
            []
        );
        let op = |state, gesture| key.work_session_operation(state, gesture, LONG);
        assert_eq!(op(S::Idle, G::Click), None);
        assert_eq!(op(S::Idle, G::DoubleClick), Some(O::Start));
        assert_eq!(op(S::ReadyToFinish, G::LongPress), Some(O::ContinueWorking));
        assert_eq!(op(S::ReadyToFinish, G::Click), None);
        // An existing key's own rules keep working: failed and expired
        // follow working, completed follows idle.
        assert_eq!(op(S::Failed, G::Click), Some(O::Verify));
        assert_eq!(op(S::Expired, G::Click), Some(O::Verify));
        assert_eq!(op(S::Completed, G::DoubleClick), Some(O::Start));
        // A rule for the refined state wins over its parent's.
        let key = rules(&[
            (S::Working, G::Click, O::Status),
            (S::Expired, G::Click, O::Acknowledge),
        ]);
        let op = |state, gesture| key.work_session_operation(state, gesture, LONG);
        assert_eq!(op(S::Expired, G::Click), Some(O::Acknowledge));
        assert_eq!(op(S::Failed, G::Click), Some(O::Status));
        assert!(key.uses_workday_rules());
        assert!(!rules(&[(S::Working, G::Click, O::Verify)]).uses_workday_rules());
        assert!(!StatefulBinding::work_session().uses_workday_rules());
    }

    #[test]
    fn rules_are_refused_unless_the_machine_allows_them() {
        let key = rules(&[
            // Not a transition from idle.
            (S::Idle, G::Click, O::Finish),
            // Finishing only by a click, even where it is allowed.
            (S::ReadyToFinish, G::LongPress, O::Finish),
            (S::ReadyToFinish, G::DoubleClick, O::Finish),
            // Twice the same state and gesture.
            (S::Working, G::Click, O::Verify),
            (S::Working, G::Click, O::Verify),
            // Nothing can be asked for while stopping.
            (S::Stopping, G::Click, O::Start),
            // Nothing to retry or acknowledge in plain working.
            (S::Working, G::LongPress, O::Retry),
        ]);
        let issues = key.issues(bound(&[G::Click, G::LongPress]));
        assert_eq!(
            issues,
            [
                StatefulIssue::NotAllowed {
                    state: "idle".into(),
                    operation: "finish".into()
                },
                StatefulIssue::GestureNotAllowed {
                    operation: "finish".into(),
                    gesture: G::LongPress
                },
                StatefulIssue::GestureNotAllowed {
                    operation: "finish".into(),
                    gesture: G::DoubleClick
                },
                StatefulIssue::GestureNotBound {
                    machine: "Work Session",
                    gesture: G::DoubleClick
                },
                StatefulIssue::DuplicateRule {
                    state: "working".into(),
                    gesture: G::Click
                },
                StatefulIssue::NotAllowed {
                    state: "stopping".into(),
                    operation: "start".into()
                },
                StatefulIssue::NotAllowed {
                    state: "working".into(),
                    operation: "retry".into()
                },
            ]
        );
        assert_eq!(
            issues[0].to_string(),
            "`finish` cannot be asked for in `idle`"
        );
    }

    #[test]
    fn bindings_serialize_as_documented_and_refuse_unknown_names() {
        let key = rules(&[(S::Idle, G::Click, O::Start)]);
        let json = serde_json::to_value(&key).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "machine": "workSession",
                "rules": [{"state": "idle", "gesture": "click", "operation": "start"}]
            })
        );
        assert_eq!(
            serde_json::from_value::<StatefulBinding>(json).unwrap(),
            key
        );
        // Without rules: the defaults, not stored.
        assert_eq!(
            serde_json::to_value(StatefulBinding::work_session()).unwrap(),
            serde_json::json!({"machine": "workSession"})
        );
        // The refined states and new operations have their names.
        let key = rules(&[(S::Failed, G::LongPress, O::Retry)]);
        assert_eq!(
            serde_json::to_value(&key).unwrap()["rules"][0],
            serde_json::json!({"state": "failed", "gesture": "longPress", "operation": "retry"})
        );
        // No machine, state or operation outside the closed lists; no
        // expressions.
        for bad in [
            serde_json::json!({"machine": "custom"}),
            serde_json::json!({"machine": "workSession", "rules": [
                {"state": "paused", "gesture": "click", "operation": "start"}]}),
            serde_json::json!({"machine": "workSession", "rules": [
                {"state": "idle", "gesture": "click", "operation": "deleteEverything"}]}),
            serde_json::json!({"machine": "workSession", "rules": [
                {"state": "idle", "gesture": "click", "operation": "start", "when": "true"}]}),
        ] {
            assert!(
                serde_json::from_value::<StatefulBinding>(bad.clone()).is_err(),
                "{bad}"
            );
        }
        for operation in O::ALL {
            assert_eq!(
                serde_json::to_value(operation).unwrap(),
                wire_name(&operation)
            );
        }
    }

    #[test]
    fn the_frontend_mirrors_the_operations_and_the_machine() {
        let types = include_str!("../../../apps/desktop/src/lib/types.ts");
        for name in O::ALL
            .iter()
            .map(wire_name)
            .chain(S::ALL.iter().map(wire_name))
            .chain([WorkSessionMachine::ID.to_owned(), "stateful".to_owned()])
        {
            assert!(
                types.contains(&format!("\"{name}\"")),
                "types.ts lacks \"{name}\""
            );
        }
    }
}
