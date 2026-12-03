//! The Workday confirmation window (`docs/gestures-and-work-session.md`,
//! "Workday", 0.21): the twenty scenarios of the milestone.
//!
//! Two kinds of tests:
//!
//! - **Timing** (scenarios 6–17): the agent's work session runs on an
//!   injected monotonic clock that moves only when the test moves it, and
//!   its wall clock follows that clock exactly (`pass`), unless the test
//!   moves the wall clock alone (a sleep, a changed clock). Presses carry
//!   their own instant on that clock, so a deadline is hit to the
//!   millisecond, never by waiting. Operations go through the
//!   `test-hooks` entry point, as the key's rules would ask.
//! - **Gestures and devices** (scenarios 1–5 and 18–20): a simulated MK.2
//!   whose key 0 follows the work session, fed press and release edges
//!   (`simulateInput`-style), with the real clocks. Every gesture is
//!   awaited through the agent's gesture hooks, and "nothing happened" is
//!   checked after a barrier key, so nothing depends on how long a runner
//!   takes.
//!
//! No workflow here runs anything outside the test: the start and check
//! workflows wait, fail or set an output, and nothing else.

mod support;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deckpilot_agent::service::work_session::{ARMING_DELAY, RunPurpose};
use deckpilot_agent::{
    GestureHooks, Ignored, PressContext, WorkSessionOperation as Op, WorkSessionOutcome,
};
use deckpilot_core::gesture::{
    BoundGestures, Gesture, GestureFired, GestureTimings, KeyGestureSettings,
};
use deckpilot_core::graph::{ValueKind, WorkflowOutput};
use deckpilot_core::stateful::{StatefulBinding, StatefulRule, WorkSessionRuleOptions};
use deckpilot_core::work_session::{
    CountFrom, VerifyGesture, WorkSessionKeyState as K, WorkSessionProblem, WorkSessionSnapshot,
    WorkSessionState as S,
};
use deckpilot_core::{
    ActionParameters, BindingTarget, ControlBinding, DeviceLayout, LayoutPage, PageId,
    ParameterValue, Profile, RuntimeOutcome, Trigger, Workflow,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{ConnectionState, ControlId, ControlInput, DeviceId, models};
use deckpilot_ipc::{AgentPaths, Request};
use deckpilot_modules::general;
use deckpilot_storage::DatabaseKey;
use deckpilot_storage::work_sessions::{SessionStatus, WorkSessionSettings};
use serde_json::json;
use support::{
    FakeInstant, TIMEOUT, TempDir, TestAgent, data_dir, graph, graph_workflow, waiting_workflow,
};

/// The work session key.
const KEY: ControlId = ControlId::Key { index: 0 };
/// Opens the folder page (whose automatic Back key is key 0).
const FOLDER: ControlId = ControlId::Key { index: 1 };
/// A click-only key that logs "mark" on its press: a barrier, and an
/// ordinary action next to the session key.
const MARK: ControlId = ControlId::Key { index: 4 };
const LONG_MS: u16 = 300;
const WINDOW_MS: u32 = 5_000;
const MINUTE: i64 = 60_000;

// ----------------------------------------------------------------------
// Workflows

/// `start → out`: answers `canFinish`.
fn check(can_finish: &str) -> Workflow {
    let mut workflow = graph_workflow(
        "Ready check",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "out", "type": "output", "values": {
                    "canFinish": {"type": "template", "template": can_finish}
                }},
            ]),
            &json!([{"from": "start", "to": "out"}]),
        ),
    );
    workflow.outputs = vec![WorkflowOutput::new("canFinish", ValueKind::Boolean)];
    workflow
}

/// A start workflow whose run fails: its output is not a number.
fn failing_start() -> Workflow {
    let mut workflow = graph_workflow(
        "Broken start",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "out", "type": "output", "values": {
                    "count": {"type": "template", "template": "many"}
                }},
            ]),
            &json!([{"from": "start", "to": "out"}]),
        ),
    );
    workflow.outputs = vec![WorkflowOutput::new("count", ValueKind::Integer)];
    workflow
}

// ----------------------------------------------------------------------
// Timing: injected clocks, test-hook presses

/// The agent's wall clock in the timing tests: it moves with the injected
/// monotonic clock, plus what the test moves it alone (`by`).
#[derive(Clone)]
struct Wall {
    base: SystemTime,
    mono: FakeInstant,
    mono_base: Instant,
    offset: Arc<AtomicI64>,
}

impl Wall {
    fn new(mono: &FakeInstant) -> Self {
        Self {
            base: UNIX_EPOCH + Duration::from_secs(1_800_000_000),
            mono: mono.clone(),
            mono_base: mono.now(),
            offset: Arc::default(),
        }
    }

    fn now(&self) -> SystemTime {
        let moved = self.base + (self.mono.now() - self.mono_base);
        let offset = self.offset.load(Ordering::SeqCst);
        let shift = Duration::from_millis(offset.unsigned_abs());
        if offset >= 0 {
            moved + shift
        } else {
            moved - shift
        }
    }

    fn now_ms(&self) -> i64 {
        i64::try_from(self.now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
    }

    /// The wall clock alone moves (a sleep, a changed clock).
    fn by(&self, ms: i64) {
        self.offset.fetch_add(ms, Ordering::SeqCst);
    }

    fn clock(&self) -> deckpilot_agent::Clock {
        let wall = self.clone();
        Arc::new(move || wall.now())
    }
}

/// An agent whose work session runs on clocks the test moves.
struct Timed {
    _dir: TempDir,
    paths: AgentPaths,
    key: DatabaseKey,
    mock: MockBackend,
    profile: Profile,
    jump: Wall,
    mono: FakeInstant,
}

impl Timed {
    fn new(workflows: Vec<Workflow>, change: impl FnOnce(&mut WorkSessionSettings)) -> Self {
        let dir = TempDir::new("deckpilot-workday");
        let mut profile = Profile::new("Work");
        profile.workflows = workflows;
        let (paths, key) = data_dir(&dir, &profile, &[]);
        let store = support::open_store(&paths, &key);
        let mut settings = WorkSessionSettings::defaults(profile.id);
        change(&mut settings);
        store.save_work_session_settings(&settings, 0).unwrap();
        drop(store);
        let mono = FakeInstant::default();
        Self {
            _dir: dir,
            paths,
            key,
            mock: MockBackend::new(),
            profile,
            jump: Wall::new(&mono),
            mono,
        }
    }

    async fn agent(&self) -> TestAgent {
        self.agent_checking(Duration::from_millis(50)).await
    }

    /// An agent whose periodic checks (sleep, the window's backstop) run
    /// only every `periodic`: what happens between them is then up to the
    /// window's own timer and the press.
    async fn agent_checking(&self, periodic: Duration) -> TestAgent {
        let agent = TestAgent::start_with_work_session_clock(
            &self.paths,
            &self.key,
            &self.mock,
            Some(self.jump.clock()),
            &self.mono,
            periodic,
        );
        agent.unlock().await;
        agent
    }

    /// Time passes on both clocks, as it does for a computer that is awake.
    fn pass(&self, ms: u64) {
        self.mono.advance(Duration::from_millis(ms));
    }

    /// A press now, on the work session's clock, as the key saw it.
    fn press(&self, agent: &TestAgent) -> PressContext {
        PressContext::of(&snapshot(agent), self.mono.now())
    }
}

async fn op(agent: &TestAgent, operation: Op, gesture: Gesture) -> WorkSessionOutcome {
    agent
        .handle
        .work_session_operation(operation, gesture, None)
        .await
        .expect("the agent answers")
}

async fn press(
    agent: &TestAgent,
    operation: Op,
    gesture: Gesture,
    press: &PressContext,
) -> WorkSessionOutcome {
    agent
        .handle
        .work_session_operation(operation, gesture, Some(press.clone()))
        .await
        .expect("the agent answers")
}

fn snapshot(agent: &TestAgent) -> WorkSessionSnapshot {
    agent.handle.work_session().borrow().clone()
}

async fn wait_for(
    agent: &TestAgent,
    what: &str,
    predicate: impl Fn(&WorkSessionSnapshot) -> bool,
) -> WorkSessionSnapshot {
    let mut updates = agent.handle.work_session();
    let reached = tokio::time::timeout(TIMEOUT, async {
        loop {
            {
                let current = updates.borrow_and_update();
                if predicate(&current) {
                    return current.clone();
                }
            }
            updates.changed().await.expect("the agent runs");
        }
    })
    .await;
    reached.unwrap_or_else(|_| panic!("{what}: not reached, {:#?}", snapshot(agent)))
}

async fn wait_state(agent: &TestAgent, state: S) -> WorkSessionSnapshot {
    wait_for(agent, state.name(), |s| s.state == state).await
}

fn has_notice(snapshot: &WorkSessionSnapshot, problem: WorkSessionProblem) -> bool {
    snapshot.notices.iter().any(|n| n.problem == problem)
}

/// The events of the session's audit log.
fn events(agent: &TestAgent, session: &WorkSessionSnapshot) -> Vec<String> {
    agent
        .store()
        .work_session_transitions(session.session.unwrap())
        .unwrap()
        .into_iter()
        .map(|t| t.event)
        .collect()
}

/// Starts a session (no start workflow) and opens its window with the
/// verify gesture (no verification workflow, D12).
async fn open_window(t: &Timed, agent: &TestAgent) -> WorkSessionSnapshot {
    if snapshot(agent).state == S::Idle {
        assert_eq!(
            op(agent, Op::Start, Gesture::Click).await,
            WorkSessionOutcome::Applied
        );
    }
    wait_state(agent, S::Working).await;
    t.pass(1_000);
    assert_eq!(
        op(agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let ready = wait_state(agent, S::ReadyToFinish).await;
    let window = ready.confirmation.clone().expect("the window is open");
    assert_eq!(window.approval, ready.approval.unwrap());
    let configured = agent
        .store()
        .work_session_settings(t.profile.id)
        .unwrap()
        .confirm_window_ms;
    assert_eq!(window.window_ms, configured);
    assert_eq!(
        window.deadline_ms - window.opened_at_ms,
        i64::from(configured)
    );
    ready
}

/// Scenario 6: the timer starts at the press, not when the press was
/// handled, and not when the start workflow ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s06_the_timer_starts_at_the_press() {
    let t = Timed::new(Vec::new(), |_| {});
    let agent = t.agent().await;
    // Pressed now; handled 30 s later (a click fires on its release, and
    // the service task may be busy).
    let pressed = t.press(&agent);
    let pressed_wall = t.jump.now_ms();
    t.pass(30_000);
    assert_eq!(
        press(&agent, Op::Start, Gesture::Click, &pressed).await,
        WorkSessionOutcome::Applied
    );
    let working = wait_state(&agent, S::Working).await;
    let started = working.started_at_ms.unwrap();
    assert_eq!(started, pressed_wall, "the press, not 30 s later");
    let record = agent
        .store()
        .work_session(working.session.unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(record.requested_at_ms, started);
    assert!(working.counting);
    assert!(working.elapsed_ms >= 30_000, "{working:#?}");
    agent.shutdown().await;
}

/// Scenario 7: the timer runs through the start workflow and the
/// verification; nothing about them stops or restarts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s07_the_timer_runs_through_startup_and_verification() {
    let start = waiting_workflow("Prepare", 600_000);
    let start_id = start.id;
    let slow_check = {
        let mut check = check("true");
        check.graph = Some(graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "wait", "type": "delay", "ms": 600_000},
                {"id": "out", "type": "output", "values": {
                    "canFinish": {"type": "template", "template": "true"}
                }},
            ]),
            &json!([{"from": "start", "to": "wait"}, {"from": "wait", "to": "out"}]),
        ));
        check
    };
    let check_id = slow_check.id;
    let t = Timed::new(vec![start, slow_check], |s| {
        s.start_workflow = Some(start_id);
        s.verification_workflow = Some(check_id);
    });
    let agent = t.agent().await;
    assert_eq!(
        op(&agent, Op::Start, Gesture::Click).await,
        WorkSessionOutcome::Applied
    );
    let starting = wait_state(&agent, S::Starting).await;
    let session = starting.session.unwrap();
    assert!(starting.counting, "counted from the press while starting");
    t.pass(2 * 60_000);
    let store = agent.store();
    let elapsed = || {
        store
            .work_session_elapsed_ms(session, t.jump.now_ms())
            .unwrap()
    };
    assert!(elapsed() >= 2 * 60_000);
    // The start ends (the hook stands in for the long workflow).
    let runs = agent.wait_for_runs(start_id, |r| r.len() == 1).await;
    agent
        .request(Request::CancelExecution {
            execution: runs[0].id,
        })
        .await
        .unwrap();
    // A cancelled start keeps the session and its time.
    let working = wait_for(&agent, "working after the start", |s| s.state == S::Working).await;
    assert!(has_notice(&working, WorkSessionProblem::StartFailed));
    assert_eq!(working.started_at_ms, starting.started_at_ms);
    // The verification runs; the timer with it.
    assert_eq!(
        op(&agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let checking = wait_state(&agent, S::VerifyingEnd).await;
    assert!(checking.counting);
    let before = elapsed();
    t.pass(3 * 60_000);
    assert!(elapsed() >= before + 3 * 60_000);
    let intervals = store.work_session_intervals(session).unwrap();
    assert_eq!(intervals.len(), 1, "one interval, never restarted");
    assert_eq!(intervals[0].interval.ended_at_ms, None);
    agent.shutdown().await;
}

/// Scenario 8: a confirmation only after an accepted verification.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s08_confirmation_only_after_accepted_verification() {
    let no = check("false");
    let no_id = no.id;
    let t = Timed::new(vec![no], |s| s.verification_workflow = Some(no_id));
    let agent = t.agent().await;
    assert_eq!(
        op(&agent, Op::Start, Gesture::Click).await,
        WorkSessionOutcome::Applied
    );
    let working = wait_state(&agent, S::Working).await;
    t.pass(1_000);
    // Working: nothing to confirm.
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &t.press(&agent)).await,
        WorkSessionOutcome::Ignored(Ignored::StateChanged)
    );
    // A blocking failure: back to working with it, and no window.
    assert_eq!(
        op(&agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let rejected = wait_for(&agent, "rejected", |s| {
        has_notice(s, WorkSessionProblem::NotReady)
    })
    .await;
    assert_eq!(rejected.state, S::Working);
    assert_eq!(K::of(&rejected), K::Failed);
    assert_eq!((rejected.approval, rejected.confirmation), (None, None));
    t.pass(1_000);
    let mut forged = t.press(&agent);
    forged.state = S::ReadyToFinish;
    forged.approval = rejected.verification.as_ref().map(|v| v.id);
    assert_ne!(
        press(&agent, Op::Finish, Gesture::Click, &forged).await,
        WorkSessionOutcome::Applied
    );
    assert_eq!(snapshot(&agent).state, S::Working);
    assert!(!events(&agent, &working).contains(&"finish".to_owned()));
    agent.shutdown().await;
}

/// Scenario 9: inside the window a click finishes, and the end is the
/// press.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s09_confirmation_succeeds_inside_the_window() {
    let t = Timed::new(Vec::new(), |_| {});
    let agent = t.agent().await;
    let ready = open_window(&t, &agent).await;
    // Within the arming delay: ignored, the window stays.
    t.pass(100);
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &t.press(&agent)).await,
        WorkSessionOutcome::Ignored(Ignored::NotArmed)
    );
    assert_eq!(snapshot(&agent).state, S::ReadyToFinish);
    // 4.9 s in: pressed, and handled a moment later.
    t.pass(4_800);
    let pressed = t.press(&agent);
    let pressed_wall = t.jump.now_ms();
    t.pass(50);
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &pressed).await,
        WorkSessionOutcome::Applied
    );
    let idle = wait_state(&agent, S::Idle).await;
    let completed = idle
        .completed
        .clone()
        .expect("the finished session is shown");
    assert_eq!(Some(completed.session), ready.session);
    assert_eq!(K::of(&idle), K::Completed);
    let record = agent
        .store()
        .work_session(ready.session.unwrap())
        .unwrap()
        .unwrap();
    let stopped = record.stopped_at_ms.unwrap();
    assert_eq!(stopped, pressed_wall, "the press, not when it was handled");
    assert_eq!(record.status, SessionStatus::Stopped);
    agent.shutdown().await;
}

/// Scenario 10: after the deadline a confirmation is refused, whether
/// the window's timer ran yet or not, and a press inside the window that is
/// handled after it is refused too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s10_confirmation_is_rejected_after_the_deadline() {
    let t = Timed::new(Vec::new(), |_| {});
    // No periodic backstop in between: the press itself and the window's
    // own timer enforce the deadline.
    let agent = t.agent_checking(Duration::from_secs(3_600)).await;
    let ready = open_window(&t, &agent).await;
    // Pressed 4.9 s in, but handled at 5.1 s (a long hold before the
    // release): the window closed meanwhile.
    t.pass(4_900);
    let held = t.press(&agent);
    t.pass(200);
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &held).await,
        WorkSessionOutcome::Ignored(Ignored::TooLate)
    );
    let expired = wait_state(&agent, S::Working).await;
    assert!(has_notice(&expired, WorkSessionProblem::ApprovalExpired));
    assert_eq!(K::of(&expired), K::Expired);
    // At the press, the deadline is checked on the press's own instant:
    // one stamped at the deadline is refused even while the window is
    // still open when it is handled.
    let fresh = open_window(&t, &agent).await;
    assert_ne!(fresh.approval, ready.approval);
    t.pass(1_000);
    let mut at_deadline = t.press(&agent);
    at_deadline.at += Duration::from_millis(u64::from(WINDOW_MS) - 1_000);
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &at_deadline).await,
        WorkSessionOutcome::Ignored(Ignored::TooLate)
    );
    assert_eq!(snapshot(&agent).approval, fresh.approval, "still open");
    // A press exactly at the deadline, handled then.
    t.pass(u64::from(WINDOW_MS) - 1_000);
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &t.press(&agent)).await,
        WorkSessionOutcome::Ignored(Ignored::TooLate)
    );
    // And the window's own timer: a third window closes by itself at its
    // deadline, with no press at all.
    let third = open_window(&t, &agent).await;
    t.pass(u64::from(WINDOW_MS) - 1);
    let _ = agent.status().await;
    assert_eq!(snapshot(&agent).approval, third.approval, "1 ms left");
    t.pass(1);
    // Anything that lets the run loop turn applies the deadline.
    let _ = agent.status().await;
    let closed = wait_for(&agent, "the window's timer", |s| s.state == S::Working).await;
    assert!(has_notice(&closed, WorkSessionProblem::ApprovalExpired));
    assert!(!events(&agent, &closed).contains(&"finish".to_owned()));
    agent.shutdown().await;
}

/// Scenario 11: an expired window leaves the session working, with the
/// timer running and the expiry shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s11_expired_leaves_the_timer_running() {
    let t = Timed::new(Vec::new(), |_| {});
    let agent = t.agent().await;
    let ready = open_window(&t, &agent).await;
    t.pass(u64::from(WINDOW_MS) + 1);
    let _ = agent.status().await;
    let expired = wait_state(&agent, S::Working).await;
    assert_eq!(expired.session, ready.session);
    assert_eq!(K::of(&expired), K::Expired);
    assert!(expired.counting);
    assert_eq!(expired.confirmation, None);
    let store = agent.store();
    let session = ready.session.unwrap();
    let before = store
        .work_session_elapsed_ms(session, t.jump.now_ms())
        .unwrap();
    t.pass(60_000);
    assert!(
        store
            .work_session_elapsed_ms(session, t.jump.now_ms())
            .unwrap()
            >= before + 60_000
    );
    let intervals = store.work_session_intervals(session).unwrap();
    assert_eq!(intervals.len(), 1);
    assert_eq!(intervals[0].interval.ended_at_ms, None);
    // Acknowledge clears the expiry; the session goes on.
    assert_eq!(
        op(&agent, Op::Acknowledge, Gesture::Click).await,
        WorkSessionOutcome::Applied
    );
    let acknowledged = wait_for(&agent, "acknowledged", |s| s.notices.is_empty()).await;
    assert_eq!(
        (acknowledged.state, acknowledged.session),
        (S::Working, ready.session)
    );
    assert_eq!(K::of(&acknowledged), K::Working);
    agent.shutdown().await;
}

/// Scenario 12: after an expiry, the verify gesture runs a fresh
/// verification and opens a fresh window; the old one is never reused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s12_a_long_press_gives_a_fresh_verification() {
    let yes = check("true");
    let yes_id = yes.id;
    let t = Timed::new(vec![yes], |s| s.verification_workflow = Some(yes_id));
    let agent = t.agent().await;
    let first = open_window(&t, &agent).await;
    let old = t.press(&agent);
    t.pass(u64::from(WINDOW_MS));
    let _ = agent.status().await;
    let expired = wait_state(&agent, S::Working).await;
    assert_eq!(K::of(&expired), K::Expired);
    // The verify gesture from expired: the workflow runs again.
    assert_eq!(
        op(&agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let second = wait_for(&agent, "a fresh window", |s| {
        s.state == S::ReadyToFinish && s.approval.is_some() && s.approval != first.approval
    })
    .await;
    assert_eq!(agent.runs(yes_id).await.len(), 2);
    let fresh = second.confirmation.clone().unwrap();
    assert_ne!(Some(fresh.approval), first.approval);
    // A press that saw the old window cannot use the new one.
    t.pass(1_000);
    let mut stale = old;
    stale.at = t.mono.now();
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &stale).await,
        WorkSessionOutcome::Ignored(Ignored::StateChanged)
    );
    assert_eq!(snapshot(&agent).approval, second.approval);
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &t.press(&agent)).await,
        WorkSessionOutcome::Applied
    );
    wait_state(&agent, S::Idle).await;
    agent.shutdown().await;
}

/// Scenario 13: a stale confirmation can never finish: an older window's,
/// a late result of an older verification, another session's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s13_a_stale_confirmation_cannot_finish() {
    let t = Timed::new(Vec::new(), |_| {});
    let agent = t.agent().await;
    let first = open_window(&t, &agent).await;
    t.pass(1_000);
    let seen_first = t.press(&agent);
    // A new verification closes the first window (T8).
    assert_eq!(
        op(&agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let second = wait_for(&agent, "the second window", |s| {
        s.state == S::ReadyToFinish && s.approval != first.approval
    })
    .await;
    t.pass(1_000);
    let mut late = seen_first.clone();
    late.at = t.mono.now();
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &late).await,
        WorkSessionOutcome::Ignored(Ignored::StateChanged)
    );
    // A late "yes" of the first verification changes nothing.
    agent
        .handle
        .work_session_run_ended(
            RunPurpose::Verify {
                session: first.session.unwrap(),
                verification: first.approval.unwrap(),
            },
            Some(true),
        )
        .await;
    assert_eq!(snapshot(&agent).approval, second.approval);
    // The current one finishes; nothing of the first one does afterwards.
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &t.press(&agent)).await,
        WorkSessionOutcome::Applied
    );
    wait_state(&agent, S::Idle).await;
    // A new session: the old session's presses never reach it.
    let next = open_window(&t, &agent).await;
    assert_ne!(next.session, first.session);
    t.pass(1_000);
    for old in [&seen_first, &late] {
        let mut old = old.clone();
        old.at = t.mono.now();
        assert_ne!(
            press(&agent, Op::Finish, Gesture::Click, &old).await,
            WorkSessionOutcome::Applied
        );
    }
    assert_eq!(snapshot(&agent).approval, next.approval);
    agent.shutdown().await;
}

/// Scenario 14: a duplicated or concurrent confirmation finishes once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s14_a_duplicate_confirmation_cannot_finish_twice() {
    let t = Timed::new(Vec::new(), |_| {});
    let agent = t.agent().await;
    let ready = open_window(&t, &agent).await;
    t.pass(1_000);
    let click = t.press(&agent);
    let (a, b, c) = tokio::join!(
        press(&agent, Op::Finish, Gesture::Click, &click),
        press(&agent, Op::Finish, Gesture::Click, &click),
        press(&agent, Op::Finish, Gesture::Click, &click),
    );
    let mut outcomes = [a, b, c];
    outcomes.sort_by_key(|o| format!("{o:?}"));
    assert_eq!(
        outcomes,
        [
            WorkSessionOutcome::AlreadyDone,
            WorkSessionOutcome::AlreadyDone,
            WorkSessionOutcome::Applied
        ]
    );
    wait_state(&agent, S::Idle).await;
    // Much later, the same signal again.
    t.pass(60_000);
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &click).await,
        WorkSessionOutcome::AlreadyDone
    );
    let log = events(&agent, &ready);
    assert_eq!(log.iter().filter(|e| *e == "finish").count(), 1, "{log:?}");
    assert_eq!(log.last().map(String::as_str), Some("stopCompleted"));
    agent.shutdown().await;
}

/// Scenario 15: failures keep the session and its time: a failed start
/// (Retry and Acknowledge), a failed or rejected check.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s15_failures_preserve_timing() {
    let broken = failing_start();
    let fine = waiting_workflow("Prepare", 10);
    let (broken_id, fine_id) = (broken.id, fine.id);
    let no = check("false");
    let no_id = no.id;
    let t = Timed::new(vec![broken, fine, no], |s| {
        s.start_workflow = Some(broken_id);
        s.verification_workflow = Some(no_id);
    });
    let agent = t.agent().await;
    let pressed_wall = t.jump.now_ms();
    assert_eq!(
        op(&agent, Op::Start, Gesture::Click).await,
        WorkSessionOutcome::Applied
    );
    let failed = wait_for(&agent, "the failed start", |s| {
        has_notice(s, WorkSessionProblem::StartFailed)
    })
    .await;
    assert_eq!((failed.state, K::of(&failed)), (S::Working, K::Failed));
    assert!(
        failed.notices[0].message.contains("start workflow failed"),
        "{failed:#?}"
    );
    let started = failed.started_at_ms.unwrap();
    assert_eq!(started, pressed_wall);
    t.pass(60_000);
    // Retry runs the start again (fixed now); the time is untouched.
    let store = agent.store();
    let mut settings = store.work_session_settings(t.profile.id).unwrap();
    settings.start_workflow = Some(fine_id);
    store
        .save_work_session_settings(&settings, t.jump.now_ms())
        .unwrap();
    agent.request(Request::ReloadConfiguration).await.unwrap();
    assert_eq!(
        op(&agent, Op::Retry, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let retried = wait_for(&agent, "the retried start", |s| {
        s.state == S::Working && s.notices.is_empty()
    })
    .await;
    assert_eq!(retried.started_at_ms, Some(started));
    assert_eq!(agent.runs(fine_id).await.len(), 1);
    // A rejected check: shown as a failure; the time goes on.
    assert_eq!(
        op(&agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let rejected = wait_for(&agent, "rejected", |s| {
        has_notice(s, WorkSessionProblem::NotReady)
    })
    .await;
    assert_eq!(K::of(&rejected), K::Failed);
    assert_eq!(
        op(&agent, Op::Acknowledge, Gesture::Click).await,
        WorkSessionOutcome::Applied
    );
    // Nothing more to acknowledge or retry.
    assert_eq!(
        op(&agent, Op::Acknowledge, Gesture::Click).await,
        WorkSessionOutcome::Ignored(Ignored::NothingToDo)
    );
    let session = failed.session.unwrap();
    let intervals = store.work_session_intervals(session).unwrap();
    assert_eq!(intervals.len(), 1);
    assert_eq!(intervals[0].interval.started_at_ms, started);
    assert_eq!(intervals[0].interval.ended_at_ms, None);
    assert!(
        store
            .work_session_elapsed_ms(session, t.jump.now_ms())
            .unwrap()
            >= 60_000
    );
    agent.shutdown().await;
}

/// Scenario 16: a restart keeps the session, its start and its time, in
/// every state; a start interrupted by it is kept with its error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s16_a_restart_preserves_the_session() {
    let slow = waiting_workflow("Prepare slowly", 600_000);
    let slow_id = slow.id;
    let t = Timed::new(vec![slow], |s| s.start_workflow = Some(slow_id));
    let agent = t.agent().await;
    assert_eq!(
        op(&agent, Op::Start, Gesture::Click).await,
        WorkSessionOutcome::Applied
    );
    let starting = wait_state(&agent, S::Starting).await;
    agent.shutdown().await;
    t.pass(2 * 60_000);
    let agent = t.agent().await;
    let kept = snapshot(&agent);
    assert_eq!((kept.state, kept.session), (S::Working, starting.session));
    assert_eq!(kept.started_at_ms, starting.started_at_ms);
    assert!(has_notice(&kept, WorkSessionProblem::StartInterrupted));
    assert_eq!(K::of(&kept), K::Failed);
    assert!(kept.elapsed_ms >= 2 * 60_000);
    // Working, restarted again: the same session, the time on.
    agent.shutdown().await;
    t.pass(60_000);
    let agent = t.agent().await;
    let again = snapshot(&agent);
    assert_eq!((again.state, again.session), (S::Working, starting.session));
    assert!(again.elapsed_ms >= 3 * 60_000);
    agent.shutdown().await;
}

/// Scenario 17: neither a restart nor a sleep inside the window gets
/// around its deadline: the window lives in memory and is checked on both
/// clocks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s17_restart_or_suspend_in_the_window_cannot_bypass_the_deadline() {
    let t = Timed::new(Vec::new(), |_| {});
    // A restart inside the window: it is gone.
    let agent = t.agent().await;
    let ready = open_window(&t, &agent).await;
    t.pass(1_000);
    let before_restart = t.press(&agent);
    agent.shutdown().await;
    let agent = t.agent().await;
    let back = snapshot(&agent);
    assert_eq!((back.state, back.session), (S::Working, ready.session));
    assert!(has_notice(&back, WorkSessionProblem::ApprovalInvalidated));
    assert_eq!(K::of(&back), K::Expired);
    let mut replay = before_restart;
    replay.at = t.mono.now();
    assert_ne!(
        press(&agent, Op::Finish, Gesture::Click, &replay).await,
        WorkSessionOutcome::Applied
    );

    // A sleep inside the window: the monotonic clock stood still, the
    // wall clock did not. A press inside the window on the monotonic clock
    // is refused on the wall clock (or the periodic check closed the
    // window first).
    let slept = open_window(&t, &agent).await;
    t.pass(1_000);
    let pressed = PressContext::of(&slept, t.mono.now());
    t.jump.by(10_000);
    assert_ne!(
        press(&agent, Op::Finish, Gesture::Click, &pressed).await,
        WorkSessionOutcome::Applied
    );
    let after_sleep = wait_state(&agent, S::Working).await;
    assert!(after_sleep.notices.iter().any(|n| n.problem.is_expiry()));
    assert!(after_sleep.counting);
    // A long sleep is noticed by the periodic check on its own: the window
    // closes and the gap is flagged.
    let _ = open_window(&t, &agent).await;
    t.jump.by(20 * MINUTE);
    let woke = wait_for(&agent, "the wake-up", |s| s.state == S::Working).await;
    assert!(
        woke.notices.iter().any(|n| n.problem.is_expiry()),
        "{woke:#?}"
    );
    // A clock set back inside the window: refused as well.
    let set_back = open_window(&t, &agent).await;
    t.pass(1_000);
    let pressed = PressContext::of(&set_back, t.mono.now());
    t.jump.by(-1_500);
    assert_ne!(
        press(&agent, Op::Finish, Gesture::Click, &pressed).await,
        WorkSessionOutcome::Applied
    );
    // A sleep shorter than the time left in the window: on each clock alone
    // the press is inside, but the clocks moved apart, so it is refused,
    // whether the press or the periodic check sees it first.
    let short = open_window(&t, &agent).await;
    t.pass(1_000);
    t.jump.by(2_000);
    let pressed = PressContext::of(&short, t.mono.now());
    assert_ne!(
        press(&agent, Op::Finish, Gesture::Click, &pressed).await,
        WorkSessionOutcome::Applied
    );
    wait_state(&agent, S::Working).await;
    let session = woke.session.unwrap();
    let record = agent.store().work_session(session).unwrap().unwrap();
    assert!(record.status.is_active(), "never finished: {record:#?}");
    agent.shutdown().await;
}

// ----------------------------------------------------------------------
// Gestures and devices: a simulated MK.2, real clocks

/// Every dispatched gesture, with whether the work session got it.
#[derive(Default)]
struct Recorder(Mutex<Vec<(GestureFired, bool)>>);

impl GestureHooks for Recorder {
    fn bindings(
        &self,
        _device: &DeviceId,
        _page: Option<PageId>,
        _control: ControlId,
    ) -> Option<(BoundGestures, GestureTimings)> {
        None
    }

    fn fired(&self, _fired: &GestureFired) {}

    fn dispatched(&self, fired: &GestureFired, outcome: &RuntimeOutcome) {
        let stateful = matches!(outcome, RuntimeOutcome::StatefulRequested { .. });
        self.0.lock().unwrap().push((fired.clone(), stateful));
    }
}

/// Key 0 follows the work session on click and long press (and double
/// click with `double`), with `rules` (empty: the defaults); key 1 opens a
/// folder; key 4 logs "mark".
fn device_profile(
    double: bool,
    rules: &[StatefulRule<K, deckpilot_core::stateful::WorkSessionOperation>],
) -> Profile {
    let mut profile = Profile::new("Work");
    let registry = support::registry();
    let mark = registry
        .create_instance(
            "Mark",
            general::log_id(),
            &ActionParameters::new().with("message", ParameterValue::Text("mark".into())),
        )
        .unwrap();
    let mark_id = mark.id;
    profile.actions.push(mark);
    let mut layout = DeviceLayout::new("Main", models::stream_deck_mk2().id);
    let folder = LayoutPage::new("Folder");
    let folder_id = folder.id;
    let page = &mut layout.pages[0];
    let session = || {
        BindingTarget::Stateful(StatefulBinding::WorkSession {
            rules: rules.to_vec(),
        })
    };
    page.bindings = vec![
        ControlBinding::new(KEY, Trigger::Click, session()),
        ControlBinding::new(KEY, Trigger::LongPress, session()),
        ControlBinding::new(
            FOLDER,
            Trigger::Press,
            BindingTarget::OpenPage { page: folder_id },
        ),
        ControlBinding::new(MARK, Trigger::Click, BindingTarget::action(mark_id)),
    ];
    if double {
        page.bindings
            .push(ControlBinding::new(KEY, Trigger::DoubleClick, session()));
    }
    page.gestures = vec![KeyGestureSettings {
        control: KEY,
        double_click_ms: None,
        long_press_ms: Some(LONG_MS),
    }];
    layout.pages.push(folder);
    profile.layouts.push(layout);
    profile
}

struct Deck {
    _dir: TempDir,
    paths: AgentPaths,
    key: DatabaseKey,
    mock: MockBackend,
    device: DeviceId,
    hooks: Arc<Recorder>,
}

impl Deck {
    fn new(profile: &Profile, change: impl FnOnce(&mut WorkSessionSettings)) -> Self {
        let dir = TempDir::new("deckpilot-workday-deck");
        let (paths, key) = data_dir(&dir, profile, &[]);
        let store = support::open_store(&paths, &key);
        let mut settings = WorkSessionSettings::defaults(profile.id);
        change(&mut settings);
        store.save_work_session_settings(&settings, 0).unwrap();
        drop(store);
        let mock = MockBackend::new();
        let device = mock.plug(&models::stream_deck_mk2(), "WORKDAY-1");
        Self {
            _dir: dir,
            paths,
            key,
            mock,
            device,
            hooks: Arc::default(),
        }
    }

    async fn agent(&self) -> TestAgent {
        let agent = TestAgent::start_with_gestures(
            &self.paths,
            &self.key,
            &self.mock,
            None,
            Some(self.hooks.clone()),
        );
        agent.unlock().await;
        self.wait_connected(&agent, true).await;
        agent
    }

    async fn wait_connected(&self, agent: &TestAgent, wanted: bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let connected = agent
                .status()
                .await
                .devices
                .iter()
                .any(|d| d.id == self.device && d.state == ConnectionState::Connected);
            if connected == wanted {
                return;
            }
            assert!(Instant::now() < deadline, "the connection did not change");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn seen(&self) -> Vec<(GestureFired, bool)> {
        self.hooks.0.lock().unwrap().clone()
    }

    async fn wait_dispatched(&self, count: usize) -> (GestureFired, bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let seen = self.seen();
            if seen.len() >= count {
                assert_eq!(seen.len(), count, "more gestures than sent: {seen:#?}");
                return seen[count - 1].clone();
            }
            assert!(Instant::now() < deadline, "no gesture {count}: {seen:#?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// A click on the session key, press and release read together.
    async fn click(&self) -> GestureFired {
        let count = self.seen().len();
        self.mock.send_inputs(
            &self.device,
            &[(KEY, ControlInput::Press), (KEY, ControlInput::Release)],
        );
        let (fired, stateful) = self.wait_dispatched(count + 1).await;
        assert_eq!(
            (fired.control, fired.gesture, stateful),
            (KEY, Gesture::Click, true)
        );
        fired
    }

    /// Two clicks inside the double-click time, read together.
    async fn double_click(&self) -> GestureFired {
        let count = self.seen().len();
        self.mock.send_inputs(
            &self.device,
            &[
                (KEY, ControlInput::Press),
                (KEY, ControlInput::Release),
                (KEY, ControlInput::Press),
                (KEY, ControlInput::Release),
            ],
        );
        let (fired, stateful) = self.wait_dispatched(count + 1).await;
        assert_eq!(
            (fired.control, fired.gesture, stateful),
            (KEY, Gesture::DoubleClick, true)
        );
        fired
    }

    /// Holds the key until its long press fired, then `extra` longer,
    /// then releases it; returns once the release was handled.
    async fn long_press(&self, extra: Duration) -> GestureFired {
        let count = self.seen().len();
        self.mock.send_input(&self.device, KEY, ControlInput::Press);
        let (fired, stateful) = self.wait_dispatched(count + 1).await;
        assert_eq!(
            (fired.control, fired.gesture, stateful),
            (KEY, Gesture::LongPress, true)
        );
        tokio::time::sleep(extra).await;
        self.mock
            .send_input(&self.device, KEY, ControlInput::Release);
        self.barrier().await;
        fired
    }

    /// Returns once every input sent so far has been handled.
    async fn barrier(&self) {
        let count = self.seen().len();
        self.mock.send_inputs(
            &self.device,
            &[(MARK, ControlInput::Press), (MARK, ControlInput::Release)],
        );
        let (fired, stateful) = self.wait_dispatched(count + 1).await;
        assert_eq!((fired.control, stateful), (MARK, false));
    }

    /// Past the repeat guard and the arming delay of the last operation.
    async fn past_guards() {
        tokio::time::sleep(
            deckpilot_agent::service::REPEAT_GUARD.max(ARMING_DELAY) + Duration::from_millis(50),
        )
        .await;
    }
}

/// Scenarios 1 and 3: one press is exactly one operation, and a long
/// press is not a click.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s01_s03_a_single_press_is_one_action_and_a_long_press_is_not_a_click() {
    let profile = device_profile(false, &[]);
    let deck = Deck::new(&profile, |_| {});
    let agent = deck.agent().await;
    deck.click().await;
    let working = wait_state(&agent, S::Working).await;
    deck.barrier().await;
    // One start, one session.
    assert_eq!(events(&agent, &working), ["start", "startSucceeded"]);
    // A single press in working: the status only, the timer untouched.
    Deck::past_guards().await;
    deck.click().await;
    deck.barrier().await;
    assert_eq!(events(&agent, &working), ["start", "startSucceeded"]);
    assert_eq!(snapshot(&agent).started_at_ms, working.started_at_ms);
    // A long press: the end-of-day check (and no status, no click).
    Deck::past_guards().await;
    deck.long_press(Duration::ZERO).await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert_eq!(ready.session, working.session);
    assert_eq!(
        events(&agent, &working),
        ["start", "startSucceeded", "verify", "verificationPassed"]
    );
    agent.shutdown().await;
}

/// Scenario 2: a double press is one double click, never two clicks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s02_a_double_press_is_not_two_single_presses() {
    // Double click is the verify gesture here, and bound on the key.
    let profile = device_profile(true, &[]);
    let deck = Deck::new(&profile, |s| s.verify_gesture = VerifyGesture::DoubleClick);
    let agent = deck.agent().await;
    // In idle a double click has no rule: it starts nothing (two clicks
    // would have).
    deck.double_click().await;
    deck.barrier().await;
    assert_eq!(snapshot(&agent).state, S::Idle);
    assert_eq!(snapshot(&agent).session, None);
    // A click starts (after the double-click time).
    deck.click().await;
    let working = wait_state(&agent, S::Working).await;
    Deck::past_guards().await;
    // In working the double click verifies, once; two clicks would only
    // have shown the status twice.
    deck.double_click().await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert_eq!(ready.session, working.session);
    let log = events(&agent, &working);
    assert_eq!(log.iter().filter(|e| *e == "verify").count(), 1, "{log:?}");
    // The long press, not the verify gesture here, does not verify.
    agent.shutdown().await;
}

/// Scenario 4: the release after a long press fires nothing, even where a
/// click would finish.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s04_the_release_after_a_long_press_does_not_fire_a_second_action() {
    let profile = device_profile(false, &[]);
    let deck = Deck::new(&profile, |_| {});
    let agent = deck.agent().await;
    deck.click().await;
    let working = wait_state(&agent, S::Working).await;
    Deck::past_guards().await;
    // Held three times the long-press time: one long press, and the
    // release opens the window but never confirms it.
    deck.long_press(Duration::from_millis(u64::from(LONG_MS) * 2))
        .await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    deck.barrier().await;
    let after = snapshot(&agent);
    assert_eq!(
        (after.state, after.approval),
        (S::ReadyToFinish, ready.approval)
    );
    let gestures: Vec<Gesture> = deck
        .seen()
        .into_iter()
        .filter(|(f, _)| f.control == KEY)
        .map(|(f, _)| f.gesture)
        .collect();
    assert_eq!(gestures, [Gesture::Click, Gesture::LongPress]);
    assert!(!events(&agent, &working).contains(&"finish".to_owned()));
    agent.shutdown().await;
}

/// Scenario 5 (and 19, navigation): a page switch while the key is held
/// drops the press: no long press, no click on the other page, the
/// session as it was; navigation still works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s05_s19_a_page_switch_mid_hold_does_not_corrupt_the_state() {
    let profile = device_profile(false, &[]);
    let deck = Deck::new(&profile, |_| {});
    let agent = deck.agent().await;
    deck.click().await;
    let working = wait_state(&agent, S::Working).await;
    Deck::past_guards().await;
    // Key 0 down, then the folder opens (key 1), then key 0 comes up on the
    // folder page, where it is the Back key.
    deck.mock.send_input(&deck.device, KEY, ControlInput::Press);
    deck.mock
        .send_input(&deck.device, FOLDER, ControlInput::Press);
    tokio::time::sleep(Duration::from_millis(u64::from(LONG_MS) * 2)).await;
    deck.mock
        .send_input(&deck.device, KEY, ControlInput::Release);
    deck.mock
        .send_input(&deck.device, FOLDER, ControlInput::Release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let now = snapshot(&agent);
    assert_eq!(
        (now.state, now.session, now.approval),
        (S::Working, working.session, None)
    );
    assert!(
        deck.seen()
            .iter()
            .all(|(f, stateful)| !(*stateful && f.gesture == Gesture::LongPress)),
        "{:#?}",
        deck.seen()
    );
    // Back (key 0 on the folder page), then the key works as before.
    deck.mock.tap(&deck.device, KEY);
    tokio::time::sleep(Duration::from_millis(200)).await;
    Deck::past_guards().await;
    deck.long_press(Duration::ZERO).await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert_eq!(ready.session, working.session);
    Deck::past_guards().await;
    deck.click().await;
    wait_state(&agent, S::Idle).await;
    agent.shutdown().await;
}

/// Scenario 18: an existing key with its own rules (written before 0.21)
/// keeps working as written, and the actions next to it run as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s18_existing_rules_and_actions_remain_compatible() {
    use deckpilot_core::stateful::WorkSessionOperation as O;
    // 0.20's own rules: a click starts, verifies and finishes; a long
    // press verifies again in ready.
    let rules: Vec<_> = serde_json::from_value(json!([
        {"state": "idle", "gesture": "click", "operation": "start"},
        {"state": "working", "gesture": "click", "operation": "verify"},
        {"state": "readyToFinish", "gesture": "click", "operation": "finish"},
        {"state": "readyToFinish", "gesture": "longPress", "operation": "verify"},
    ]))
    .unwrap();
    let binding = StatefulBinding::WorkSession {
        rules: rules.clone(),
    };
    assert!(!binding.uses_workday_rules(), "no 0.21 names in them");
    assert_eq!(
        binding.work_session_operation(
            K::Expired,
            Gesture::Click,
            WorkSessionRuleOptions::default()
        ),
        Some(O::Verify),
        "expired follows working's rules"
    );
    let profile = device_profile(false, &rules);
    let deck = Deck::new(&profile, |_| {});
    let agent = deck.agent().await;
    deck.click().await;
    let working = wait_state(&agent, S::Working).await;
    Deck::past_guards().await;
    deck.click().await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert_eq!(ready.session, working.session);
    Deck::past_guards().await;
    deck.click().await;
    wait_state(&agent, S::Idle).await;
    // The plain action key ran each time it was used as a barrier.
    let marks = deck
        .seen()
        .iter()
        .filter(|(f, stateful)| f.control == MARK && !stateful)
        .count();
    assert_eq!(marks, 0, "no barrier was used yet");
    deck.barrier().await;
    agent.shutdown().await;
}

/// Scenario 20: a disconnect and reconnect in the window restores the
/// countdown face and never finishes; the session survives it in working.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s20_device_reconnect_restores_the_face_and_never_finalizes() {
    let profile = device_profile(false, &[]);
    // A long window: this test waits for a device in real time.
    let deck = Deck::new(&profile, |s| {
        s.confirm_window_ms = 60_000;
        s.count_from = CountFrom::Press;
    });
    let agent = deck.agent().await;
    deck.click().await;
    let working = wait_state(&agent, S::Working).await;
    Deck::past_guards().await;
    deck.long_press(Duration::ZERO).await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    // Held down while it goes: the press is dropped with the connection.
    deck.mock.send_input(&deck.device, KEY, ControlInput::Press);
    deck.mock.unplug(&deck.device);
    deck.wait_connected(&agent, false).await;
    let away = snapshot(&agent);
    assert_eq!(
        (away.state, away.session, away.approval),
        (S::ReadyToFinish, working.session, ready.approval)
    );
    deck.mock.plug(&models::stream_deck_mk2(), "WORKDAY-1");
    deck.wait_connected(&agent, true).await;
    // The face counts down again.
    let spec = models::stream_deck_mk2()
        .capabilities
        .keys
        .and_then(|keys| keys.image)
        .unwrap();
    let faces: Vec<_> = (1..=60u64)
        .map(|left| {
            let face = deckpilot_core::KeyFace {
                detail: Some(left.to_string()),
                indicator: Some(deckpilot_core::Indicator::Warning),
                accent: Some(deckpilot_core::Accent::Amber),
                glyph: Some(deckpilot_core::Glyph::Stop),
                ..deckpilot_core::KeyFace::new(deckpilot_core::FaceStyle::Action, "Confirm end")
                    .with_symbol(Some(deckpilot_core::device_runtime::symbols::WORK_SESSION))
            };
            deckpilot_agent::render::render(&face, spec.width, spec.height)
        })
        .collect();
    assert!(
        deck.mock.wait_for(&deck.device, TIMEOUT, |frames, _| {
            frames.get(&KEY).is_some_and(|frame| faces.contains(frame))
        }),
        "the countdown is not shown again"
    );
    let back = snapshot(&agent);
    assert_eq!(
        (back.state, back.approval),
        (S::ReadyToFinish, ready.approval)
    );
    assert!(!events(&agent, &working).contains(&"finish".to_owned()));
    // The release of the dropped press never reached it; a fresh click
    // finishes.
    Deck::past_guards().await;
    deck.click().await;
    wait_state(&agent, S::Idle).await;
    agent.shutdown().await;
}

/// A verification that asks a question waits for the answer: it is not a
/// failure, the session says it waits, and the answer opens the window.
/// Cancelling such a waiting check from the key ends it as cancelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_verification_that_asks_waits_for_the_answer() {
    use deckpilot_core::graph::{Answer, NodeId};
    let mut asking = check("true");
    let mut questioning = graph(
        &json!([
            {"id": "start", "type": "trigger"},
            {"id": "ask", "type": "question", "prompt": "Timesheet done?",
             "answer": {"type": "confirm"}},
            {"id": "out", "type": "output", "values": {
                "canFinish": {"type": "template", "template": "true"}
            }},
        ]),
        &json!([{"from": "start", "to": "ask"}, {"from": "ask", "to": "out"}]),
    );
    questioning.normalize_version();
    asking.graph = Some(questioning);
    let asking_id = asking.id;
    let t = Timed::new(vec![asking], |s| s.verification_workflow = Some(asking_id));
    let agent = t.agent().await;
    assert_eq!(
        op(&agent, Op::Start, Gesture::Click).await,
        WorkSessionOutcome::Applied
    );
    wait_state(&agent, S::Working).await;
    assert_eq!(
        op(&agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let waiting = wait_for(&agent, "waiting for the answer", |s| s.waiting).await;
    assert_eq!(waiting.state, S::VerifyingEnd);
    assert!(waiting.notices.is_empty(), "not a failure: {waiting:#?}");
    let run = agent.runs(asking_id).await[0].id;
    let answered = agent
        .request(Request::AnswerInteraction {
            execution: run,
            node: NodeId::new("ask").unwrap(),
            answer: Answer::Confirm,
        })
        .await;
    assert!(answered.is_ok(), "{answered:?}");
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert!(!ready.waiting);
    assert!(ready.confirmation.is_some());

    // Again, and this time the key cancels the waiting check.
    assert_eq!(
        op(&agent, Op::Verify, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    wait_for(&agent, "waiting again", |s| s.waiting).await;
    assert_eq!(
        op(&agent, Op::CancelVerification, Gesture::LongPress).await,
        WorkSessionOutcome::Applied
    );
    let cancelled = wait_state(&agent, S::Working).await;
    assert!(!cancelled.waiting);
    assert!(has_notice(
        &cancelled,
        WorkSessionProblem::VerificationFailed
    ));
    assert!(cancelled.counting);
    agent.shutdown().await;
}

/// Scenario 17, at the press: with no periodic check in between, a short
/// sleep or a clock set forward by a second inside a long window is caught
/// by comparing the clocks at the press itself; a lock that outlasts the
/// window ends it as expired.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s17b_a_short_sleep_or_clock_step_in_the_window_is_caught_at_the_press() {
    let t = Timed::new(Vec::new(), |s| s.confirm_window_ms = 60_000);
    let agent = t.agent_checking(Duration::from_secs(3_600)).await;
    for (step, label) in [(20_000, "a 20 s sleep"), (1_000, "the clock 1 s forward")] {
        let ready = open_window(&t, &agent).await;
        t.pass(2_000);
        t.jump.by(step);
        let pressed = PressContext::of(&ready, t.mono.now());
        t.pass(1_000);
        assert_eq!(
            press(&agent, Op::Finish, Gesture::Click, &pressed).await,
            WorkSessionOutcome::Ignored(Ignored::TooLate),
            "{label}"
        );
        let closed = wait_state(&agent, S::Working).await;
        assert!(
            has_notice(&closed, WorkSessionProblem::ApprovalInvalidated),
            "{label}: {closed:#?}"
        );
    }
    // A clock that drifted by less than the tolerance still confirms.
    let ready = open_window(&t, &agent).await;
    t.pass(2_000);
    t.jump.by(100);
    assert_eq!(
        press(
            &agent,
            Op::Finish,
            Gesture::Click,
            &PressContext::of(&ready, t.mono.now())
        )
        .await,
        WorkSessionOutcome::Applied
    );
    wait_state(&agent, S::Idle).await;
    // Locked across the deadline: expired at the unlock.
    let ready = open_window(&t, &agent).await;
    agent.request(Request::Lock).await.unwrap();
    t.pass(61_000);
    let _ = agent.status().await;
    agent.unlock().await;
    let back = wait_state(&agent, S::Working).await;
    assert_eq!(back.session, ready.session);
    assert!(
        has_notice(&back, WorkSessionProblem::ApprovalExpired),
        "{back:#?}"
    );
    // That expiry words nothing after it: a fresh window that a sleep
    // closes is invalidated, not expired.
    let fresh = open_window(&t, &agent).await;
    assert_ne!(fresh.approval, ready.approval);
    t.pass(1_000);
    t.jump.by(5_000);
    let pressed = PressContext::of(&fresh, t.mono.now());
    assert_eq!(
        press(&agent, Op::Finish, Gesture::Click, &pressed).await,
        WorkSessionOutcome::Ignored(Ignored::TooLate)
    );
    let slept = wait_state(&agent, S::Working).await;
    assert_eq!(
        slept.attention(),
        Some(WorkSessionProblem::ApprovalInvalidated),
        "{slept:#?}"
    );
    agent.shutdown().await;
}
