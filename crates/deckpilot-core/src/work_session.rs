//! Work sessions: a timer started, verified and finished from a key.
//!
//! Contract only (see `docs/gestures-and-work-session.md`): the state
//! machine as data, the verification workflow contract, the read-only
//! variables and the snapshot the agent publishes. Nothing uses them yet.
//!
//! Invariants the transition table guarantees (tested below):
//!
//! - The timer may run in [`WorkSessionState::Starting`] (from the press,
//!   [`CountFrom::Press`]), and runs in [`WorkSessionState::Working`],
//!   [`WorkSessionState::VerifyingEnd`] and
//!   [`WorkSessionState::ReadyToFinish`]. Whether it runs is whether the
//!   session has an open interval ([`WorkSessionSnapshot::counting`]).
//! - The only transition that stops a running timer is
//!   [`WorkSessionEvent::Finish`] from `ReadyToFinish`. A failed start, a
//!   failed or negative verification, an expired confirmation window, a
//!   disconnect or a restart never stops it, and never ends the session.
//!
//! Which session and which verification an event belongs to is checked by
//! the agent before it applies the event (see the document); the table only
//! says which state changes exist.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::graph::{ValueKind, WorkflowOutput};
use crate::variables::VariableType;
use crate::{ProfileId, ProjectId, VerificationId, WorkSessionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkSessionState {
    /// No session is active.
    Idle,
    /// The start workflow runs. The session exists from the press on; with
    /// [`CountFrom::Press`] its time counts from the press too.
    Starting,
    Working,
    /// The end-verification workflow runs.
    VerifyingEnd,
    /// The last verification allowed finishing: the confirmation window is
    /// open, and one click inside it finishes.
    ReadyToFinish,
    /// Finishing was committed; the stop time is fixed.
    Stopping,
}

impl WorkSessionState {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::Starting,
        Self::Working,
        Self::VerifyingEnd,
        Self::ReadyToFinish,
        Self::Stopping,
    ];

    /// Whether time may be counted in this state. It is counted once the
    /// session has an open interval: from the press with
    /// [`CountFrom::Press`], else from the end of the start workflow
    /// ([`WorkSessionSnapshot::counting`]).
    pub fn timer_running(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Working | Self::VerifyingEnd | Self::ReadyToFinish
        )
    }

    /// Whether a session exists (persisted as the active one).
    pub fn has_session(self) -> bool {
        self != Self::Idle
    }

    /// The name used in storage, events and `system.work.session.state`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::Working => "working",
            Self::VerifyingEnd => "verifyingEnd",
            Self::ReadyToFinish => "readyToFinish",
            Self::Stopping => "stopping",
        }
    }
}

/// What can happen to a session. User operations and workflow results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkSessionEvent {
    /// User: start a session.
    Start,
    /// The start workflow succeeded (or none is configured).
    StartSucceeded,
    /// The start workflow failed, was cancelled or was interrupted. The
    /// session goes on working, with the failure shown.
    StartFailed,
    /// User: run the start workflow again after it failed (Retry).
    RetryStart,
    /// User: check whether the session may end.
    Verify,
    /// The verification returned `canFinish = true`.
    VerificationPassed,
    /// The verification returned `canFinish = false`.
    VerificationRejected,
    /// The verification failed, returned no valid `canFinish`, was cancelled
    /// or was interrupted.
    VerificationFailed,
    /// The approval no longer holds: it expired, the computer slept, the
    /// agent restarted, the settings changed, or the user chose to go on
    /// working.
    ApprovalInvalidated,
    /// User: finish, with the current approval.
    Finish,
    /// The stop was recorded completely.
    StopCompleted,
}

/// Every state change there is. Anything else is refused.
pub const TRANSITIONS: &[(WorkSessionState, WorkSessionEvent, WorkSessionState)] = {
    use WorkSessionEvent as E;
    use WorkSessionState as S;
    &[
        (S::Idle, E::Start, S::Starting),
        (S::Starting, E::StartSucceeded, S::Working),
        (S::Starting, E::StartFailed, S::Working),
        (S::Working, E::RetryStart, S::Starting),
        (S::Working, E::Verify, S::VerifyingEnd),
        (S::VerifyingEnd, E::VerificationPassed, S::ReadyToFinish),
        (S::VerifyingEnd, E::VerificationRejected, S::Working),
        (S::VerifyingEnd, E::VerificationFailed, S::Working),
        (S::ReadyToFinish, E::Verify, S::VerifyingEnd),
        (S::ReadyToFinish, E::ApprovalInvalidated, S::Working),
        (S::ReadyToFinish, E::Finish, S::Stopping),
        (S::Stopping, E::StopCompleted, S::Idle),
    ]
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a work session cannot go from {} on {event:?}", from.name())]
pub struct InvalidTransition {
    pub from: WorkSessionState,
    pub event: WorkSessionEvent,
}

impl WorkSessionState {
    /// The state after `event`, if [`TRANSITIONS`] has that change.
    pub fn next(self, event: WorkSessionEvent) -> Result<Self, InvalidTransition> {
        TRANSITIONS
            .iter()
            .find(|(from, on, _)| *from == self && *on == event)
            .map(|(_, _, to)| *to)
            .ok_or(InvalidTransition { from: self, event })
    }
}

/// One stretch of counted time, in wall-clock milliseconds since the Unix
/// epoch. The open interval of a running session has no end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkInterval {
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<i64>,
}

/// Counted time of `intervals` at `now_ms`. Computed, never stored: an
/// open interval counts up to `now_ms`, and an interval whose end lies
/// before its start (the clock was set back) counts as zero.
pub fn elapsed_ms(intervals: &[WorkInterval], now_ms: i64) -> u64 {
    intervals
        .iter()
        .map(|interval| {
            let end = interval.ended_at_ms.unwrap_or(now_ms);
            u64::try_from(end.saturating_sub(interval.started_at_ms)).unwrap_or(0)
        })
        .fold(0, u64::saturating_add)
}

/// Where the counted time of a new session begins (a profile setting).
///
/// Decided 2026-12-03, reversing D10 for new and default configurations:
/// the time counts from the key press. `Started` keeps the earlier
/// behaviour (from the end of the start workflow). Stored history is never
/// rewritten either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CountFrom {
    /// From the press that starts the session.
    #[default]
    Press,
    /// From the end of the start workflow (succeeded or not).
    Started,
}

impl CountFrom {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Started => "started",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "press" => Some(Self::Press),
            "started" => Some(Self::Started),
            _ => None,
        }
    }
}

/// The gesture that starts the end-of-day verification on a key with the
/// machine's default rules (a profile setting). A click stays the status
/// and confirm gesture, so it is not offered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VerifyGesture {
    #[default]
    LongPress,
    DoubleClick,
}

impl VerifyGesture {
    pub fn gesture(self) -> crate::gesture::Gesture {
        match self {
            Self::LongPress => crate::gesture::Gesture::LongPress,
            Self::DoubleClick => crate::gesture::Gesture::DoubleClick,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LongPress => "longPress",
            Self::DoubleClick => "doubleClick",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "longPress" => Some(Self::LongPress),
            "doubleClick" => Some(Self::DoubleClick),
            _ => None,
        }
    }
}

/// Bounds of the confirmation window, in milliseconds.
pub const CONFIRM_WINDOW_MS: std::ops::RangeInclusive<u32> = 2_000..=60_000;
/// The confirmation window of a profile that never set one.
pub const DEFAULT_CONFIRM_WINDOW_MS: u32 = 5_000;

/// The open confirmation window: after an accepted verification, one click
/// before `deadline_ms` finishes the session. It exists only in the agent
/// instance that opened it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmationWindow {
    /// The verification it was opened for.
    pub approval: VerificationId,
    /// Wall-clock ms when it opened (the verification's result).
    pub opened_at_ms: i64,
    /// Wall-clock ms when it closes.
    pub deadline_ms: i64,
    pub window_ms: u32,
}

/// The session that ended last, shown while idle until the next starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletedSession {
    pub session: WorkSessionId,
    pub elapsed_ms: u64,
    pub stopped_at_ms: i64,
}

/// What a work session key shows and which rules it follows: the machine
/// state, refined where the face and the gestures differ. `failed`,
/// `expired` and `completed` follow their parent's rules (`working`,
/// `working`, `idle`) unless a rule names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkSessionKeyState {
    Idle,
    Starting,
    Working,
    /// Working, with a failed start or check to acknowledge or retry.
    Failed,
    VerifyingEnd,
    /// The confirmation window is open.
    ReadyToFinish,
    /// Working, after the confirmation window closed unused (or the
    /// computer slept or the agent restarted in it).
    Expired,
    Stopping,
    /// Idle after a finished session; its duration is shown.
    Completed,
}

impl WorkSessionKeyState {
    pub const ALL: [Self; 9] = [
        Self::Idle,
        Self::Starting,
        Self::Working,
        Self::Failed,
        Self::VerifyingEnd,
        Self::ReadyToFinish,
        Self::Expired,
        Self::Stopping,
        Self::Completed,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::Working => "working",
            Self::Failed => "failed",
            Self::VerifyingEnd => "verifyingEnd",
            Self::ReadyToFinish => "readyToFinish",
            Self::Expired => "expired",
            Self::Stopping => "stopping",
            Self::Completed => "completed",
        }
    }

    /// The state whose rules apply where none names this one.
    pub fn parent(self) -> Option<Self> {
        match self {
            Self::Failed | Self::Expired => Some(Self::Working),
            Self::Completed => Some(Self::Idle),
            _ => None,
        }
    }

    /// The machine state this key state refines.
    pub fn machine_state(self) -> WorkSessionState {
        match self {
            Self::Idle | Self::Completed => WorkSessionState::Idle,
            Self::Starting => WorkSessionState::Starting,
            Self::Working | Self::Failed | Self::Expired => WorkSessionState::Working,
            Self::VerifyingEnd => WorkSessionState::VerifyingEnd,
            Self::ReadyToFinish => WorkSessionState::ReadyToFinish,
            Self::Stopping => WorkSessionState::Stopping,
        }
    }

    /// The key state of `snapshot`.
    pub fn of(snapshot: &WorkSessionSnapshot) -> Self {
        match snapshot.state {
            WorkSessionState::Idle
                if snapshot.completed.is_some() && snapshot.notices.is_empty() =>
            {
                Self::Completed
            }
            WorkSessionState::Idle => Self::Idle,
            WorkSessionState::Starting => Self::Starting,
            WorkSessionState::Working => match snapshot.attention() {
                Some(problem) if problem.is_failure() => Self::Failed,
                Some(problem) if problem.is_expiry() => Self::Expired,
                _ => Self::Working,
            },
            WorkSessionState::VerifyingEnd => Self::VerifyingEnd,
            WorkSessionState::ReadyToFinish => Self::ReadyToFinish,
            WorkSessionState::Stopping => Self::Stopping,
        }
    }
}

/// The output a verification workflow must declare, as a boolean.
pub const CAN_FINISH_OUTPUT: &str = "canFinish";
/// An optional text output shown to the user with the result.
pub const DETAILS_OUTPUT: &str = "details";
/// Longest `details` kept, in characters.
pub const MAX_DETAILS: usize = 200;

/// Why a workflow cannot be the verification workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "camelCase")]
pub enum VerificationContractIssue {
    #[error("the workflow does not declare the output `canFinish`")]
    MissingCanFinish,
    #[error("the output `canFinish` must be a boolean")]
    CanFinishNotBoolean,
    #[error("the output `details` must be text")]
    DetailsNotText,
}

/// Checks a workflow's declared outputs against the verification contract.
pub fn verification_contract(declared: &[WorkflowOutput]) -> Result<(), VerificationContractIssue> {
    let can_finish = declared
        .iter()
        .find(|output| output.key == CAN_FINISH_OUTPUT)
        .ok_or(VerificationContractIssue::MissingCanFinish)?;
    if can_finish.kind != ValueKind::Boolean {
        return Err(VerificationContractIssue::CanFinishNotBoolean);
    }
    if declared
        .iter()
        .any(|output| output.key == DETAILS_OUTPUT && output.kind != ValueKind::Text)
    {
        return Err(VerificationContractIssue::DetailsNotText);
    }
    Ok(())
}

/// The typed result of a verification run that succeeded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationOutcome {
    pub can_finish: bool,
    /// Shown to the user; absent when not set or declared sensitive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VerificationError {
    #[error(transparent)]
    Contract(#[from] VerificationContractIssue),
    #[error("the verification workflow did not set `canFinish`")]
    NoCanFinish,
    #[error("`canFinish` must be true or false")]
    InvalidCanFinish,
}

impl VerificationOutcome {
    /// Reads the outcome from the declared outputs of a run that
    /// succeeded. `canFinish` must be exactly `true` or `false`; anything
    /// else is an error, never a "no".
    pub fn from_outputs(
        declared: &[WorkflowOutput],
        values: &BTreeMap<String, String>,
    ) -> Result<Self, VerificationError> {
        verification_contract(declared)?;
        let can_finish = match values.get(CAN_FINISH_OUTPUT).map(String::as_str) {
            None => return Err(VerificationError::NoCanFinish),
            Some("true") => true,
            Some("false") => false,
            Some(_) => return Err(VerificationError::InvalidCanFinish),
        };
        let shown = declared
            .iter()
            .any(|output| output.key == DETAILS_OUTPUT && !output.sensitive);
        let details = values
            .get(DETAILS_OUTPUT)
            .filter(|_| shown)
            .map(|text| {
                text.chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_DETAILS)
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .filter(|text| !text.is_empty());
        Ok(Self {
            can_finish,
            details,
        })
    }
}

/// The read-only variables of the active work session.
///
/// Each is a [`crate::variables::SystemVariable`] (`system.work.session.…`,
/// D5). Only the agent knows the session: its resolver supplies the values
/// from the live snapshot, and every other resolver reports
/// `missing(noValue)`, as for no session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkSessionVariable {
    Id,
    State,
    StartedAt,
    ElapsedSeconds,
    ProjectId,
    CanFinish,
}

impl WorkSessionVariable {
    pub const ALL: [Self; 6] = [
        Self::Id,
        Self::State,
        Self::StartedAt,
        Self::ElapsedSeconds,
        Self::ProjectId,
        Self::CanFinish,
    ];

    pub fn path(self) -> &'static str {
        match self {
            Self::Id => "system.work.session.id",
            Self::State => "system.work.session.state",
            Self::StartedAt => "system.work.session.startedAt",
            Self::ElapsedSeconds => "system.work.session.elapsedSeconds",
            Self::ProjectId => "system.work.session.projectId",
            Self::CanFinish => "system.work.session.canFinish",
        }
    }

    pub fn value_type(self) -> VariableType {
        match self {
            Self::Id | Self::State | Self::StartedAt => VariableType::String,
            Self::ElapsedSeconds => VariableType::Integer,
            Self::ProjectId => VariableType::ProjectId,
            Self::CanFinish => VariableType::Boolean,
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Id => "Id of the active work session",
            Self::State => "State of the work session (idle, working, …)",
            Self::StartedAt => "When the work session started (RFC 3339, UTC)",
            Self::ElapsedSeconds => "Counted time of the work session, in seconds",
            Self::ProjectId => "Project the work session was started for",
            Self::CanFinish => "Result of the last end verification",
        }
    }
}

/// Why the last operation of a session did not do what was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkSessionProblem {
    StartFailed,
    /// The agent stopped while the start workflow ran.
    StartInterrupted,
    VerificationFailed,
    /// The agent stopped while the verification ran.
    VerificationInterrupted,
    /// The verification answered `canFinish = false`.
    NotReady,
    ApprovalExpired,
    /// The computer slept or the agent restarted after the approval.
    ApprovalInvalidated,
    /// A gap without a running agent or a jump of the clock needs a
    /// decision whether it counts.
    NeedsReview,
}

impl WorkSessionProblem {
    /// A start or a check that failed: shown as an error, with Retry and
    /// Acknowledge.
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            Self::StartFailed
                | Self::StartInterrupted
                | Self::VerificationFailed
                | Self::VerificationInterrupted
                | Self::NotReady
        )
    }

    /// A failure of the start workflow: Retry runs it again.
    pub fn is_start_failure(self) -> bool {
        matches!(self, Self::StartFailed | Self::StartInterrupted)
    }

    /// The confirmation window closed, or could no longer be trusted.
    pub fn is_expiry(self) -> bool {
        matches!(self, Self::ApprovalExpired | Self::ApprovalInvalidated)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSessionNotice {
    pub problem: WorkSessionProblem,
    /// Safe to show: never a value of a sensitive output or variable.
    pub message: String,
    pub at_ms: i64,
}

/// The last verification of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationRecord {
    pub id: VerificationId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<VerificationOutcome>,
    pub at_ms: i64,
}

/// What the agent publishes about the work session; the app and the keys
/// draw elapsed time from `elapsed_ms` at `as_of_ms` without asking again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSessionSnapshot {
    pub state: WorkSessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<WorkSessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    pub elapsed_ms: u64,
    pub as_of_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<VerificationRecord>,
    /// The verification a click in `readyToFinish` finishes with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<VerificationId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<WorkSessionNotice>,
    /// Whether time is counted now (the session has an open interval).
    /// Since protocol 27; an older peer derives it from the state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub counting: bool,
    /// The open confirmation window. Since protocol 27.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<ConfirmationWindow>,
    /// While idle: the session that ended last, if it finished. Since
    /// protocol 27.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<CompletedSession>,
    /// The start or verification run waits for the user (a question or
    /// consent in the app). Since protocol 27.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
}

impl WorkSessionSnapshot {
    /// The notice that changes what the key shows (a failure or an
    /// expiry): the newest one other than `needsReview`.
    pub fn attention(&self) -> Option<WorkSessionProblem> {
        self.notices
            .iter()
            .rev()
            .map(|notice| notice.problem)
            .find(|problem| *problem != WorkSessionProblem::NeedsReview)
    }

    /// The snapshot as a peer before protocol 27 knows it: without the
    /// fields that protocol added.
    #[must_use]
    pub fn without_confirmation_window(mut self) -> Self {
        self.counting = false;
        self.confirmation = None;
        self.completed = None;
        self.waiting = false;
        self
    }

    pub fn idle(now_ms: i64) -> Self {
        Self {
            state: WorkSessionState::Idle,
            session: None,
            profile: None,
            project: None,
            started_at_ms: None,
            elapsed_ms: 0,
            as_of_ms: now_ms,
            verification: None,
            approval: None,
            notices: Vec::new(),
            counting: false,
            confirmation: None,
            completed: None,
            waiting: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_no_duplicates_and_reaches_every_state() {
        for (index, (from, event, _)) in TRANSITIONS.iter().enumerate() {
            assert!(
                !TRANSITIONS[..index]
                    .iter()
                    .any(|(f, e, _)| f == from && e == event),
                "{from:?} on {event:?} is listed twice"
            );
        }
        for state in WorkSessionState::ALL {
            assert!(
                state == WorkSessionState::Idle
                    || TRANSITIONS.iter().any(|(_, _, to)| *to == state),
                "{state:?} is unreachable"
            );
            assert!(
                TRANSITIONS.iter().any(|(from, _, _)| *from == state),
                "{state:?} is a dead end"
            );
        }
    }

    #[test]
    fn only_finish_from_ready_stops_a_running_timer() {
        for (from, event, to) in TRANSITIONS {
            if from.timer_running() && !to.timer_running() {
                assert_eq!(
                    (*from, *event),
                    (WorkSessionState::ReadyToFinish, WorkSessionEvent::Finish)
                );
            }
        }
    }

    #[test]
    fn verification_never_ends_the_session() {
        use WorkSessionEvent as E;
        use WorkSessionState as S;
        assert_eq!(
            S::VerifyingEnd.next(E::VerificationRejected),
            Ok(S::Working)
        );
        assert_eq!(S::VerifyingEnd.next(E::VerificationFailed), Ok(S::Working));
        assert_eq!(
            S::VerifyingEnd.next(E::VerificationPassed),
            Ok(S::ReadyToFinish)
        );
        for state in [
            S::Idle,
            S::Starting,
            S::Working,
            S::VerifyingEnd,
            S::Stopping,
        ] {
            assert!(state.next(E::Finish).is_err(), "finish from {state:?}");
        }
        assert_eq!(
            S::Working.next(E::VerificationPassed),
            Err(InvalidTransition {
                from: S::Working,
                event: E::VerificationPassed
            })
        );
    }

    #[test]
    fn the_full_cycle() {
        use WorkSessionEvent as E;
        let mut state = WorkSessionState::Idle;
        for event in [
            E::Start,
            E::StartSucceeded,
            E::Verify,
            E::VerificationRejected,
            E::Verify,
            E::VerificationPassed,
            E::ApprovalInvalidated,
            E::Verify,
            E::VerificationPassed,
            E::Finish,
            E::StopCompleted,
        ] {
            state = state.next(event).unwrap();
        }
        assert_eq!(state, WorkSessionState::Idle);
        // A failed start keeps the session (and its time); Retry runs the
        // start again.
        assert_eq!(
            WorkSessionState::Starting.next(E::StartFailed),
            Ok(WorkSessionState::Working)
        );
        assert_eq!(
            WorkSessionState::Working.next(E::RetryStart),
            Ok(WorkSessionState::Starting)
        );
    }

    #[test]
    fn only_finish_ends_a_session() {
        for (from, event, to) in TRANSITIONS {
            if from.has_session() && !to.has_session() {
                assert_eq!(
                    *event,
                    WorkSessionEvent::StopCompleted,
                    "{from:?} {event:?}"
                );
                assert_eq!(*from, WorkSessionState::Stopping);
            }
        }
    }

    fn with_notice(
        state: WorkSessionState,
        problem: Option<WorkSessionProblem>,
    ) -> WorkSessionSnapshot {
        let mut snapshot = WorkSessionSnapshot::idle(1);
        snapshot.state = state;
        if let Some(problem) = problem {
            snapshot.notices.push(WorkSessionNotice {
                problem,
                message: String::new(),
                at_ms: 1,
            });
        }
        snapshot
    }

    #[test]
    fn key_states_refine_the_machine_state() {
        use WorkSessionKeyState as K;
        use WorkSessionProblem as P;
        use WorkSessionState as S;
        let of = |state, problem| K::of(&with_notice(state, problem));
        assert_eq!(of(S::Working, None), K::Working);
        assert_eq!(of(S::Working, Some(P::NeedsReview)), K::Working);
        for problem in [
            P::StartFailed,
            P::StartInterrupted,
            P::VerificationFailed,
            P::VerificationInterrupted,
            P::NotReady,
        ] {
            assert_eq!(of(S::Working, Some(problem)), K::Failed, "{problem:?}");
        }
        assert_eq!(of(S::Working, Some(P::ApprovalExpired)), K::Expired);
        assert_eq!(of(S::Working, Some(P::ApprovalInvalidated)), K::Expired);
        assert_eq!(of(S::Idle, None), K::Idle);
        let mut done = with_notice(S::Idle, None);
        done.completed = Some(CompletedSession {
            session: WorkSessionId::new(),
            elapsed_ms: 1,
            stopped_at_ms: 1,
        });
        assert_eq!(K::of(&done), K::Completed);
        for state in WorkSessionState::ALL {
            assert_eq!(of(state, None).machine_state(), state);
        }
        for key in K::ALL {
            assert_eq!(serde_json::to_value(key).unwrap(), key.name());
            if let Some(parent) = key.parent() {
                assert_eq!(parent.machine_state(), key.machine_state());
                assert_eq!(parent.parent(), None);
            }
        }
        // The machine's own names decode as key states unchanged.
        for state in WorkSessionState::ALL {
            let key: K = serde_json::from_value(serde_json::json!(state.name())).unwrap();
            assert_eq!(key.name(), state.name());
        }
    }

    #[test]
    fn settings_values_have_stable_names() {
        for count in [CountFrom::Press, CountFrom::Started] {
            assert_eq!(serde_json::to_value(count).unwrap(), count.as_str());
            assert_eq!(CountFrom::parse(count.as_str()), Some(count));
        }
        for verify in [VerifyGesture::LongPress, VerifyGesture::DoubleClick] {
            assert_eq!(serde_json::to_value(verify).unwrap(), verify.as_str());
            assert_eq!(VerifyGesture::parse(verify.as_str()), Some(verify));
            assert_eq!(
                serde_json::to_value(verify.gesture()).unwrap(),
                verify.as_str()
            );
        }
        assert_eq!(CountFrom::default(), CountFrom::Press);
        assert!(CONFIRM_WINDOW_MS.contains(&DEFAULT_CONFIRM_WINDOW_MS));
        assert_eq!(
            (*CONFIRM_WINDOW_MS.start(), *CONFIRM_WINDOW_MS.end()),
            (2_000, 60_000)
        );
    }

    #[test]
    fn elapsed_time_comes_from_intervals() {
        let intervals = [
            WorkInterval {
                started_at_ms: 1_000,
                ended_at_ms: Some(61_000),
            },
            // The clock was set back: counts as nothing.
            WorkInterval {
                started_at_ms: 100_000,
                ended_at_ms: Some(90_000),
            },
            WorkInterval {
                started_at_ms: 200_000,
                ended_at_ms: None,
            },
        ];
        assert_eq!(elapsed_ms(&intervals, 230_000), 60_000 + 30_000);
        // An open interval that starts after "now" counts as nothing.
        assert_eq!(elapsed_ms(&intervals, 150_000), 60_000);
        assert_eq!(elapsed_ms(&[], 5), 0);
    }

    fn declared(kind: ValueKind) -> Vec<WorkflowOutput> {
        vec![
            WorkflowOutput::new(CAN_FINISH_OUTPUT, kind),
            WorkflowOutput::new(DETAILS_OUTPUT, ValueKind::Text),
        ]
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn the_verification_contract_is_checked() {
        assert_eq!(verification_contract(&declared(ValueKind::Boolean)), Ok(()));
        assert_eq!(
            verification_contract(&declared(ValueKind::Text)),
            Err(VerificationContractIssue::CanFinishNotBoolean)
        );
        assert_eq!(
            verification_contract(&[]),
            Err(VerificationContractIssue::MissingCanFinish)
        );
        let details_number = vec![
            WorkflowOutput::new(CAN_FINISH_OUTPUT, ValueKind::Boolean),
            WorkflowOutput::new(DETAILS_OUTPUT, ValueKind::Integer),
        ];
        assert_eq!(
            verification_contract(&details_number),
            Err(VerificationContractIssue::DetailsNotText)
        );
    }

    #[test]
    fn can_finish_is_read_strictly() {
        let declared = declared(ValueKind::Boolean);
        assert_eq!(
            VerificationOutcome::from_outputs(
                &declared,
                &values(&[("canFinish", "false"), ("details", " 2 tests fail\n ")])
            ),
            Ok(VerificationOutcome {
                can_finish: false,
                details: Some("2 tests fail".into())
            })
        );
        assert_eq!(
            VerificationOutcome::from_outputs(&declared, &values(&[("canFinish", "true")])),
            Ok(VerificationOutcome {
                can_finish: true,
                details: None
            })
        );
        for bad in ["yes", "True", "1", ""] {
            assert_eq!(
                VerificationOutcome::from_outputs(&declared, &values(&[("canFinish", bad)])),
                Err(VerificationError::InvalidCanFinish),
                "{bad:?}"
            );
        }
        assert_eq!(
            VerificationOutcome::from_outputs(&declared, &values(&[])),
            Err(VerificationError::NoCanFinish)
        );
    }

    #[test]
    fn sensitive_details_are_not_shown() {
        let mut declared = declared(ValueKind::Boolean);
        declared[1].sensitive = true;
        let outcome = VerificationOutcome::from_outputs(
            &declared,
            &values(&[("canFinish", "true"), ("details", "token=abc")]),
        )
        .unwrap();
        assert_eq!(outcome.details, None);
    }

    #[test]
    fn variables_have_unique_paths_under_system() {
        let mut paths: Vec<_> = WorkSessionVariable::ALL
            .map(WorkSessionVariable::path)
            .to_vec();
        assert!(paths.iter().all(|p| p.starts_with("system.work.session.")));
        paths.sort_unstable();
        paths.dedup();
        assert_eq!(paths.len(), WorkSessionVariable::ALL.len());
        assert_eq!(
            WorkSessionVariable::CanFinish.value_type(),
            VariableType::Boolean
        );
    }

    #[test]
    fn snapshots_serialize_in_camel_case() {
        let json = serde_json::to_value(WorkSessionSnapshot::idle(42)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"state": "idle", "elapsedMs": 0, "asOfMs": 42})
        );
        for state in WorkSessionState::ALL {
            assert_eq!(serde_json::to_value(state).unwrap(), state.name());
        }
    }

    /// The app's mirror of these types; every serialized name must be there.
    const FRONTEND_TYPES: &str = include_str!("../../../apps/desktop/src/lib/types.ts");

    #[test]
    fn the_frontend_mirrors_every_variant() {
        let names = WorkSessionState::ALL
            .map(|s| s.name().to_owned())
            .into_iter()
            .chain(
                [
                    WorkSessionProblem::StartFailed,
                    WorkSessionProblem::StartInterrupted,
                    WorkSessionProblem::VerificationFailed,
                    WorkSessionProblem::VerificationInterrupted,
                    WorkSessionProblem::NotReady,
                    WorkSessionProblem::ApprovalExpired,
                    WorkSessionProblem::ApprovalInvalidated,
                    WorkSessionProblem::NeedsReview,
                ]
                .map(|p| {
                    serde_json::to_value(p)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_owned()
                }),
            )
            .chain(crate::gesture::Gesture::ALL.map(|g| {
                serde_json::to_value(g)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            }))
            .chain(WorkSessionVariable::ALL.map(|v| v.path().to_owned()))
            .chain(WorkSessionKeyState::ALL.map(|k| k.name().to_owned()))
            .chain(["press", "started", "longPress", "doubleClick"].map(str::to_owned));
        for name in names {
            assert!(
                FRONTEND_TYPES.contains(&format!("\"{name}\"")),
                "types.ts lacks \"{name}\""
            );
        }
    }
}
