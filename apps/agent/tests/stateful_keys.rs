//! Stateful keys end to end (`docs/gestures-and-work-session.md`, section
//! 4): a simulated MK.2 whose key 0 follows the work session with the
//! default rules, operated only by key gestures. The service's own guards
//! are tested in `work_session.rs`; these tests check that the key picks
//! the operation from the state at the press, hands it to the service on
//! the service task, and shows the service's hints.
//!
//! Real time with margins: the key's long press takes 300 ms, the arming
//! delay 300 ms and the repeat guard 400 ms. The confirmation window is
//! the default 5 s; its deadline is tested with an injected clock in
//! `workday.rs`.

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deckpilot_agent::GestureHooks;
use deckpilot_core::gesture::{BoundGestures, GestureFired, GestureTimings, KeyGestureSettings};
use deckpilot_core::graph::{ValueKind, WorkflowOutput};
use deckpilot_core::stateful::StatefulBinding;
use deckpilot_core::work_session::{
    WorkSessionProblem, WorkSessionSnapshot, WorkSessionState as S,
};
use deckpilot_core::{
    Accent, BindingTarget, ControlBinding, DeviceLayout, FaceStyle, Glyph, Indicator, KeyFace,
    PageId, Profile, RuntimeOutcome, Trigger, Workflow, WorkflowId,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{ConnectionState, ControlId, ControlInput, DeviceId, models};
use deckpilot_ipc::{AgentPaths, Request};
use deckpilot_storage::work_sessions::{HistoryQuery, SessionStatus, WorkSessionSettings};
use deckpilot_storage::{ConfigStore, DatabaseKey};
use serde_json::json;
use support::{TIMEOUT, TempDir, TestAgent, data_dir, graph, graph_workflow, waiting_workflow};

const KEY: ControlId = ControlId::Key { index: 0 };
const LONG_MS: u16 = 300;
/// Longer than the arming delay and the repeat guard.
const SETTLE: Duration = Duration::from_millis(1200);

/// Records the thread every stateful gesture was dispatched on.
#[derive(Default)]
struct Threads(Mutex<Vec<String>>);

impl GestureHooks for Threads {
    fn bindings(
        &self,
        _device: &DeviceId,
        _page: Option<PageId>,
        _control: ControlId,
    ) -> Option<(BoundGestures, GestureTimings)> {
        None
    }

    fn fired(&self, _fired: &GestureFired) {}

    fn dispatched(&self, _fired: &GestureFired, outcome: &RuntimeOutcome) {
        if matches!(outcome, RuntimeOutcome::StatefulRequested { .. }) {
            let name = std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_owned();
            self.0.lock().unwrap().push(name);
        }
    }
}

/// `start → [wait] → out`: sets `canFinish` from a template.
fn verification(name: &str, can_finish: &str, wait_ms: u32) -> Workflow {
    let mut nodes = vec![json!({"id": "start", "type": "trigger"})];
    let mut edges = Vec::new();
    let mut last = "start";
    if wait_ms > 0 {
        nodes.push(json!({"id": "wait", "type": "delay", "ms": wait_ms}));
        edges.push(json!({"from": "start", "to": "wait"}));
        last = "wait";
    }
    nodes.push(json!({"id": "out", "type": "output", "values": {
        "canFinish": {"type": "template", "template": can_finish}
    }}));
    edges.push(json!({"from": last, "to": "out"}));
    let mut workflow = graph_workflow(name, graph(&json!(nodes), &json!(edges)));
    workflow.outputs = vec![WorkflowOutput::new("canFinish", ValueKind::Boolean)];
    workflow
}

/// The profile: key 0 follows the work session with the default rules on
/// click and long press.
fn work_profile(workflows: Vec<Workflow>) -> Profile {
    let mut profile = Profile::new("Work");
    profile.workflows = workflows;
    let mut layout = DeviceLayout::new("Main", models::stream_deck_mk2().id);
    let page = &mut layout.pages[0];
    let session = || BindingTarget::Stateful(StatefulBinding::work_session());
    page.bindings = vec![
        ControlBinding::new(KEY, Trigger::Click, session()),
        ControlBinding::new(KEY, Trigger::LongPress, session()),
    ];
    page.gestures = vec![KeyGestureSettings {
        control: KEY,
        double_click_ms: None,
        long_press_ms: Some(LONG_MS),
    }];
    profile.layouts.push(layout);
    profile
}

struct Fixture {
    _dir: TempDir,
    paths: AgentPaths,
    key: DatabaseKey,
    mock: MockBackend,
    device: DeviceId,
    profile: Profile,
    threads: Arc<Threads>,
}

impl Fixture {
    fn new(workflows: Vec<Workflow>) -> Self {
        let dir = TempDir::new("deckpilot-stateful-keys");
        let profile = work_profile(workflows);
        let (paths, key) = data_dir(&dir, &profile, &[]);
        let mock = MockBackend::new();
        let device = mock.plug(&models::stream_deck_mk2(), "STATEFUL-1");
        Self {
            _dir: dir,
            paths,
            key,
            mock,
            device,
            profile,
            threads: Arc::default(),
        }
    }

    async fn agent(&self) -> TestAgent {
        let agent = TestAgent::start_with_gestures(
            &self.paths,
            &self.key,
            &self.mock,
            None,
            Some(self.threads.clone()),
        );
        agent.unlock().await;
        self.wait_connected(&agent).await;
        agent
    }

    async fn wait_connected(&self, agent: &TestAgent) {
        let deadline = Instant::now() + TIMEOUT;
        while !connected(agent, &self.device).await {
            assert!(Instant::now() < deadline, "the MK.2 did not connect");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn configure(&self, agent: &TestAgent, change: impl FnOnce(&mut WorkSessionSettings)) {
        let store = agent.store();
        let mut settings = store.work_session_settings(self.profile.id).unwrap();
        change(&mut settings);
        store
            .save_work_session_settings(&settings, now_ms())
            .unwrap();
        agent.request(Request::ReloadConfiguration).await.unwrap();
    }

    fn click(&self) {
        self.mock.tap(&self.device, KEY);
    }

    async fn long_press(&self) {
        self.mock.send_input(&self.device, KEY, ControlInput::Press);
        tokio::time::sleep(Duration::from_millis(u64::from(LONG_MS) + 300)).await;
        self.mock
            .send_input(&self.device, KEY, ControlInput::Release);
    }

    /// Waits until key 0 shows `face`.
    fn wait_face(&self, face: &KeyFace) {
        self.wait_any_face(std::slice::from_ref(face));
    }

    /// Waits until key 0 shows one of `faces`.
    fn wait_any_face(&self, faces: &[KeyFace]) {
        let spec = models::stream_deck_mk2()
            .capabilities
            .keys
            .and_then(|keys| keys.image)
            .unwrap();
        let images: Vec<_> = faces
            .iter()
            .map(|face| deckpilot_agent::render::render(face, spec.width, spec.height))
            .collect();
        assert!(
            self.mock.wait_for(&self.device, TIMEOUT, |frames, _| {
                frames.get(&KEY).is_some_and(|frame| images.contains(frame))
            }),
            "key 0 does not show {faces:?}"
        );
    }

    fn dispatch_threads(&self) -> Vec<String> {
        self.threads.0.lock().unwrap().clone()
    }
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

async fn connected(agent: &TestAgent, device: &DeviceId) -> bool {
    agent
        .status()
        .await
        .devices
        .iter()
        .any(|d| &d.id == device && d.state == ConnectionState::Connected)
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

/// Waits until a check newer than the one in `before` has run and passed
/// (`VerifyingEnd` reached and left), and the session is ready to finish
/// with that check's approval.
///
/// `VerifyingEnd` lasts only as long as the check, and the snapshot is a
/// `watch` value that a slow runner may sample after it moved on, so the
/// proof is the check's own record rather than seeing the passing state: a
/// new verification id with an outcome, bound to the approval.
async fn wait_verified(agent: &TestAgent, before: &WorkSessionSnapshot) -> WorkSessionSnapshot {
    let earlier = before.verification.as_ref().map(|v| v.id);
    wait_for(agent, "a passed check, then ReadyToFinish", |s| {
        s.state == S::ReadyToFinish
            && s.verification.as_ref().is_some_and(|v| {
                Some(v.id) != earlier
                    && v.outcome.as_ref().is_some_and(|o| o.can_finish)
                    && s.approval == Some(v.id)
            })
    })
    .await
}

/// Lets a gesture that should do nothing have its chance, then checks
/// that the session is still `state` (and the same session).
async fn stays(agent: &TestAgent, before: &WorkSessionSnapshot) {
    tokio::time::sleep(Duration::from_millis(600)).await;
    let now = snapshot(agent);
    assert_eq!(
        (now.state, now.session, now.approval),
        (before.state, before.session, before.approval),
        "{now:#?}"
    );
}

/// The key's face (W4) with `title`, `detail`, `indicator`, colour and
/// icon.
fn face(
    title: &str,
    detail: Option<&str>,
    indicator: Option<Indicator>,
    accent: Option<Accent>,
    glyph: Option<Glyph>,
) -> KeyFace {
    KeyFace {
        detail: detail.map(str::to_owned),
        indicator,
        accent,
        glyph,
        ..KeyFace::new(FaceStyle::Action, title)
            .with_symbol(Some(deckpilot_core::device_runtime::symbols::WORK_SESSION))
    }
}

fn idle_face() -> KeyFace {
    face("Start Work", None, None, None, Some(Glyph::Play))
}

/// Working, in the first minute, with `detail` (a hint or "Working").
fn working_face(detail: &str, indicator: Indicator) -> KeyFace {
    face(
        "0:00",
        Some(detail),
        Some(indicator),
        Some(Accent::Green),
        Some(Glyph::Timer),
    )
}

/// Working with a failure to acknowledge or retry.
fn failed_face(detail: &str) -> KeyFace {
    face(
        "0:00",
        Some(detail),
        Some(Indicator::Error),
        Some(Accent::Red),
        Some(Glyph::Cross),
    )
}

/// The confirmation window, any second of its countdown.
fn confirm_faces() -> Vec<KeyFace> {
    (1..=5)
        .map(|left| {
            face(
                "Confirm end",
                Some(&left.to_string()),
                Some(Indicator::Warning),
                Some(Accent::Amber),
                Some(Glyph::Stop),
            )
        })
        .collect()
}

/// Idle after a finished session: its duration (under a minute here).
fn completed_face() -> KeyFace {
    face(
        "0:00",
        Some("Done"),
        Some(Indicator::Ok),
        Some(Accent::Grey),
        Some(Glyph::Check),
    )
}

fn sessions(agent: &TestAgent) -> Vec<deckpilot_storage::work_sessions::WorkSessionSummary> {
    agent
        .store()
        .work_session_history(
            HistoryQuery {
                profile: None,
                before_ms: None,
                limit: 100,
            },
            now_ms(),
        )
        .unwrap()
}

async fn runs(agent: &TestAgent, workflow: WorkflowId) -> usize {
    agent.runs(workflow).await.len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_starts_verifies_and_finishes_a_session() {
    let check = verification("Check", "true", 1200);
    let check_id = check.id;
    let f = Fixture::new(vec![check]);
    let agent = f.agent().await;
    f.configure(&agent, |s| s.verification_workflow = Some(check_id))
        .await;
    f.wait_face(&idle_face());

    // Idle: a click starts.
    f.click();
    let working = wait_state(&agent, S::Working).await;
    tokio::time::sleep(SETTLE).await;
    // Working: a click only shows the status; it verifies nothing.
    f.click();
    f.wait_face(&working_face("Hold to end", Indicator::Ok));
    stays(&agent, &working).await;
    assert_eq!(runs(&agent, check_id).await, 0);
    // The long press starts the end-of-day check.
    f.long_press().await;
    let ready = wait_verified(&agent, &working).await;
    assert_eq!(ready.session, working.session);
    assert_eq!(runs(&agent, check_id).await, 1);
    f.wait_any_face(&confirm_faces());
    tokio::time::sleep(SETTLE).await;
    // A long press in the window checks again and gives a fresh one.
    f.long_press().await;
    let again = wait_verified(&agent, &ready).await;
    assert_eq!(again.session, working.session);
    assert_eq!(runs(&agent, check_id).await, 2);
    assert!(again.approval.is_some() && again.approval != ready.approval);
    tokio::time::sleep(SETTLE).await;
    // A click inside the window finishes.
    f.click();
    let idle = wait_state(&agent, S::Idle).await;
    assert_eq!(idle.session, None);
    let record = agent
        .store()
        .work_session(working.session.unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(record.status, SessionStatus::Stopped);
    assert!(record.stopped_at_ms.is_some());
    assert_eq!(runs(&agent, check_id).await, 2);
    // The key shows the finished session's duration.
    f.wait_face(&completed_face());

    // Every operation ran on the agent's service task, never on a device
    // thread.
    let threads = f.dispatch_threads();
    assert_eq!(threads.len(), 5, "{threads:?}");
    assert!(
        threads.iter().all(|name| !name.starts_with("device")),
        "{threads:?}"
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_verification_keeps_working_and_the_timer() {
    let check = verification("Check", "false", 0);
    let check_id = check.id;
    let f = Fixture::new(vec![check]);
    let agent = f.agent().await;
    f.configure(&agent, |s| s.verification_workflow = Some(check_id))
        .await;

    f.click();
    let working = wait_state(&agent, S::Working).await;
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    let back = wait_for(&agent, "rejected", |s| {
        s.state == S::Working
            && s.notices
                .iter()
                .any(|n| n.problem == WorkSessionProblem::NotReady)
    })
    .await;
    assert_eq!(back.session, working.session);
    assert_eq!(runs(&agent, check_id).await, 1);
    // A blocking failure: shown as an error; the timer runs on.
    f.wait_face(&failed_face("Not ready"));
    let intervals = agent
        .store()
        .work_session_intervals(working.session.unwrap())
        .unwrap();
    assert_eq!(intervals.len(), 1);
    assert_eq!(intervals[0].interval.ended_at_ms, None);
    // A click acknowledges it; nothing else changes.
    tokio::time::sleep(SETTLE).await;
    f.click();
    f.wait_face(&working_face("Working", Indicator::Ok));
    stays(&agent, &back).await;
    assert_eq!(runs(&agent, check_id).await, 1);
    // A long press checks again.
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    wait_for(&agent, "rejected again", |s| {
        s.notices
            .iter()
            .any(|n| n.problem == WorkSessionProblem::NotReady)
    })
    .await;
    assert_eq!(runs(&agent, check_id).await, 2);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_verification_a_click_hints_and_a_long_press_opens_the_window() {
    let f = Fixture::new(Vec::new());
    let agent = f.agent().await;

    // A long press in idle has no rule: it starts nothing, and its
    // release is not a click.
    f.long_press().await;
    stays(&agent, &snapshot(&agent)).await;
    assert_eq!(snapshot(&agent).state, S::Idle);

    f.click();
    let working = wait_state(&agent, S::Working).await;
    tokio::time::sleep(SETTLE).await;
    // A click only says how to end the day.
    f.click();
    f.wait_face(&working_face("Hold to end", Indicator::Ok));
    stays(&agent, &working).await;
    // A long press passes at once and opens the window; its release does
    // not click, so it does not finish.
    f.long_press().await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    // The hint is gone with the state it belonged to; the key counts down.
    f.wait_any_face(&confirm_faces());
    // A long press in the window passes again at once (D12): a fresh
    // window for a fresh approval.
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    let fresh = wait_for(&agent, "a fresh approval", |s| {
        s.state == S::ReadyToFinish && s.approval.is_some() && s.approval != ready.approval
    })
    .await;
    assert_eq!(fresh.session, working.session);
    tokio::time::sleep(SETTLE).await;
    f.click();
    wait_state(&agent, S::Idle).await;
    f.wait_face(&completed_face());
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_clicks_neither_repeat_nor_chain_operations() {
    let check = verification("Check", "true", 800);
    let check_id = check.id;
    let f = Fixture::new(vec![check]);
    let agent = f.agent().await;
    f.configure(&agent, |s| s.verification_workflow = Some(check_id))
        .await;

    // A double click on Start starts once and verifies nothing.
    f.click();
    f.click();
    let working = wait_state(&agent, S::Working).await;
    stays(&agent, &working).await;
    assert_eq!(runs(&agent, check_id).await, 0);

    // Clicks while checking are ignored; the check runs once and the
    // timer keeps running.
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    let checking = wait_state(&agent, S::VerifyingEnd).await;
    f.click();
    f.click();
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert_eq!(ready.session, checking.session);
    assert_eq!(runs(&agent, check_id).await, 1);

    // A double click on the confirmation finishes once and does not start
    // the next session.
    tokio::time::sleep(SETTLE).await;
    f.click();
    f.click();
    let idle = wait_state(&agent, S::Idle).await;
    stays(&agent, &idle).await;
    let history = sessions(&agent);
    assert_eq!(history.len(), 1, "{history:#?}");
    assert_eq!(history[0].session.status, SessionStatus::Stopped);
    assert_eq!(Some(history[0].session.id), working.session);
    // A press after the guard starts the next one (scenario: completed →
    // a press starts a new session).
    tokio::time::sleep(SETTLE).await;
    f.click();
    let next = wait_state(&agent, S::Working).await;
    assert_ne!(next.session, working.session);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_change_drops_the_press_and_keeps_the_session() {
    let f = Fixture::new(Vec::new());
    let home = Profile::new("Home");
    let agent = f.agent().await;
    agent.store().save_profile(&home).unwrap();

    f.click();
    let working = wait_state(&agent, S::Working).await;
    tokio::time::sleep(SETTLE).await;
    // Pressed, then the profile changes before the long press: the hold
    // and its release do nothing.
    f.mock.send_input(&f.device, KEY, ControlInput::Press);
    agent
        .request(Request::SetActiveProfile { profile: home.id })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(u64::from(LONG_MS) + 300)).await;
    f.mock.send_input(&f.device, KEY, ControlInput::Release);
    stays(&agent, &working).await;
    // The other profile does not bind the key.
    f.long_press().await;
    stays(&agent, &working).await;

    agent
        .request(Request::SetActiveProfile {
            profile: f.profile.id,
        })
        .await
        .unwrap();
    f.wait_face(&working_face("Working", Indicator::Ok));
    f.long_press().await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert_eq!(ready.session, working.session);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disconnect_drops_the_press_and_keeps_the_session() {
    let f = Fixture::new(Vec::new());
    let agent = f.agent().await;
    f.click();
    let working = wait_state(&agent, S::Working).await;
    tokio::time::sleep(SETTLE).await;

    // Unplugged during a hold: no long press, the session goes on.
    f.mock.send_input(&f.device, KEY, ControlInput::Press);
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.mock.unplug(&f.device);
    let deadline = Instant::now() + TIMEOUT;
    while connected(&agent, &f.device).await {
        assert!(Instant::now() < deadline, "still connected");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(u64::from(LONG_MS) + 300)).await;
    stays(&agent, &working).await;

    f.mock.plug(&models::stream_deck_mk2(), "STATEFUL-1");
    f.wait_connected(&agent).await;
    f.wait_face(&working_face("Working", Indicator::Ok));
    assert_eq!(snapshot(&agent).session, working.session);
    f.long_press().await;
    let ready = wait_state(&agent, S::ReadyToFinish).await;
    assert_eq!(ready.session, working.session);
    // Unplugged in the window and back: the countdown is shown again and
    // nothing was finished.
    f.mock.unplug(&f.device);
    while connected(&agent, &f.device).await {
        assert!(Instant::now() < deadline, "still connected");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f.mock.plug(&models::stream_deck_mk2(), "STATEFUL-1");
    f.wait_connected(&agent).await;
    let after = snapshot(&agent);
    assert_eq!(after.session, working.session);
    if after.state == S::ReadyToFinish {
        f.wait_any_face(&confirm_faces());
    }
    assert_ne!(after.state, S::Idle);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_restart_in_each_state_the_key_does_the_right_thing() {
    let slow_start = waiting_workflow("Prepare slowly", 30_000);
    let slow_check = verification("Slow check", "true", 30_000);
    let (start_id, check_id) = (slow_start.id, slow_check.id);
    let f = Fixture::new(vec![slow_start, slow_check]);

    // Starting → working with the interruption shown: a long press
    // retries the start, a long press while starting cancels it, and a
    // click acknowledges what is shown.
    let agent = f.agent().await;
    f.configure(&agent, |s| s.start_workflow = Some(start_id))
        .await;
    f.click();
    let starting = wait_state(&agent, S::Starting).await;
    agent.shutdown().await;
    let agent = f.agent().await;
    let kept = snapshot(&agent);
    assert_eq!((kept.state, kept.session), (S::Working, starting.session));
    f.wait_face(&failed_face("Interrupted"));
    f.long_press().await;
    wait_state(&agent, S::Starting).await;
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    wait_for(&agent, "the cancelled retry", |s| {
        s.state == S::Working
            && s.notices
                .iter()
                .any(|n| n.problem == WorkSessionProblem::StartFailed)
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    f.click();
    f.wait_face(&working_face("Working", Indicator::Ok));
    let working = snapshot(&agent);
    assert_eq!(working.session, starting.session);

    // Working → working: a long press verifies.
    f.configure(&agent, |s| {
        s.start_workflow = None;
        s.verification_workflow = Some(check_id);
    })
    .await;
    agent.shutdown().await;
    let agent = f.agent().await;
    assert_eq!(snapshot(&agent).session, working.session);
    f.long_press().await;
    wait_state(&agent, S::VerifyingEnd).await;

    // VerifyingEnd → working (interrupted): a long press retries the
    // check, and a long press cancels that check.
    agent.shutdown().await;
    let agent = f.agent().await;
    let back = snapshot(&agent);
    assert_eq!((back.state, back.session), (S::Working, working.session));
    f.long_press().await;
    wait_state(&agent, S::VerifyingEnd).await;
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    wait_state(&agent, S::Working).await;

    // ReadyToFinish → working (the window was the earlier agent's, in its
    // memory only): the key shows it expired; a click acknowledges, a long
    // press opens a fresh window, then a click finishes.
    f.configure(&agent, |s| s.verification_workflow = None)
        .await;
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    wait_state(&agent, S::ReadyToFinish).await;
    agent.shutdown().await;
    let agent = f.agent().await;
    let back = snapshot(&agent);
    assert_eq!((back.state, back.approval), (S::Working, None));
    f.wait_face(&face(
        "0:00",
        Some("Check again"),
        Some(Indicator::Warning),
        Some(Accent::Amber),
        Some(Glyph::Bell),
    ));
    f.click();
    f.wait_face(&working_face("Working", Indicator::Ok));
    stays(&agent, &back).await;
    tokio::time::sleep(SETTLE).await;
    f.long_press().await;
    wait_state(&agent, S::ReadyToFinish).await;
    tokio::time::sleep(SETTLE).await;
    f.click();
    wait_state(&agent, S::Idle).await;
    let record = agent
        .store()
        .work_session(working.session.unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(record.status, SessionStatus::Stopped);
    agent.shutdown().await;
}
