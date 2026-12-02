//! *Meeting ended (manual)* end to end: a key bound to `deck.meeting-ended`
//! reports the event `calls.meetingEnded`, which starts the workflows whose
//! event trigger names it, once per occurrence: a second press within 30 s
//! is the same occurrence. The folder clock is moved by the test; nothing
//! waits for the 30 s.

mod support;

use std::time::Duration;

use deckpilot_core::trigger::{MEETING_ENDED_SOURCE, TriggerKind, WorkflowTrigger};
use deckpilot_core::{
    ActionParameters, BindingTarget, ControlBinding, DeviceLayout, ExecutionState,
    ExecutionTrigger, Profile, Trigger,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{ControlId, models};
use deckpilot_ipc::AgentEvent;
use deckpilot_modules::deck;
use serde_json::json;
use support::{FakeInstant, TempDir, TestAgent, graph, graph_workflow};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_reports_one_meeting_end_per_occurrence() {
    let registry = support::registry();
    let manual = registry
        .create_instance(
            "Meeting ended",
            deck::meeting_ended_id(),
            &ActionParameters::new(),
        )
        .unwrap();
    let mut after = graph_workflow(
        "After the meeting",
        graph(
            &json!([{"id": "start", "type": "trigger"}, {"id": "done", "type": "stop"}]),
            &json!([{"from": "start", "to": "done"}]),
        ),
    );
    after.triggers.push(WorkflowTrigger {
        kind: TriggerKind::Event {
            source: MEETING_ENDED_SOURCE.into(),
            dedupe_minutes: None,
        },
        inputs: std::collections::BTreeMap::default(),
    });
    let mut profile = Profile::new("Work");
    let mut layout = DeviceLayout::new("Main", models::stream_deck_mk2().id);
    let home = layout.home_page;
    layout
        .page_mut(home)
        .unwrap()
        .bindings
        .push(ControlBinding::new(
            ControlId::Key { index: 0 },
            Trigger::Press,
            BindingTarget::action(manual.id),
        ));
    profile.actions.push(manual);
    profile.workflows.push(after.clone());
    profile.layouts.push(layout);
    let dir = TempDir::new("deckpilot-meeting-ended");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MEET-1");
    let clock = FakeInstant::default();
    let agent = TestAgent::start_with_folder_clock(&paths, &key, &mock, &clock);
    agent.unlock().await;
    let mut events = agent.events().await;
    // Presses the key and waits until the agent handled it.
    let mut press = async || {
        mock.tap(&device, ControlId::Key { index: 0 });
        let deadline = tokio::time::Instant::now() + support::TIMEOUT;
        loop {
            let event = tokio::time::timeout_at(deadline, events.next_event())
                .await
                .expect("the key was handled")
                .unwrap();
            if let AgentEvent::ActionCompleted { .. } = event {
                return;
            }
        }
    };
    let finished = |count: usize| {
        move |runs: &[deckpilot_core::ExecutionSummary]| {
            runs.len() == count && runs.iter().all(|r| r.state == ExecutionState::Succeeded)
        }
    };

    press().await;
    let runs = agent.wait_for_runs(after.id, finished(1)).await;
    assert_eq!(runs[0].trigger, ExecutionTrigger::Event);
    assert_eq!(
        runs[0].trigger_detail.as_deref(),
        Some("calls.meetingEnded")
    );

    // Pressed again within 30 s: the same occurrence, nothing more (the
    // event is reported while the key is handled, so it was ignored by
    // the time the press completed). Then 30 s later: a new one.
    press().await;
    assert_eq!(agent.runs(after.id).await.len(), 1);
    clock.advance(Duration::from_secs(30));
    press().await;
    agent.wait_for_runs(after.id, finished(2)).await;
    agent.shutdown().await;
}
