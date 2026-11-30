//! Event triggers in the agent: a part of DeckPilot reports occurrences of
//! a named event (`AgentHandle::host_event`), and the workflows of the
//! active profile whose event trigger names it start once per occurrence,
//! recorded with the trigger kind `event`.

mod support;

use deckpilot_core::trigger::{TriggerKind, WorkflowTrigger};
use deckpilot_core::{ExecutionState, ExecutionTrigger, Profile};
use deckpilot_device::mock::MockBackend;
use serde_json::json;
use support::{TempDir, TestAgent, graph, graph_workflow};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_event_starts_its_workflows_once_per_occurrence() {
    let mut profile = Profile::new("Work");
    let mut after = graph_workflow(
        "After the call",
        graph(
            &json!([{"id": "start", "type": "trigger"}, {"id": "done", "type": "stop"}]),
            &json!([{"from": "start", "to": "done"}]),
        ),
    );
    after.triggers.push(WorkflowTrigger {
        kind: TriggerKind::Event {
            source: "test.pinged".into(),
            dedupe_minutes: None,
        },
        inputs: std::collections::BTreeMap::default(),
    });
    profile.workflows.push(after.clone());
    let dir = TempDir::new("deckpilot-event-triggers");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();

    // Locked: nothing starts, and nothing is replayed after unlocking.
    let agent = TestAgent::start(&paths, &key, &mock, None);
    agent.handle.host_event("test.pinged", "locked");
    agent.unlock().await;

    agent.handle.host_event("test.pinged", "call-1");
    let runs = agent
        .wait_for_runs(after.id, |runs| {
            runs.len() == 1 && runs[0].state == ExecutionState::Succeeded
        })
        .await;
    assert_eq!(runs[0].trigger, ExecutionTrigger::Event);
    assert_eq!(runs[0].trigger_detail.as_deref(), Some("test.pinged"));

    // The same occurrence again, another event, then a new occurrence:
    // commands are handled in order, so once the new one ran the repeat
    // was already ignored.
    agent.handle.host_event("test.pinged", "call-1");
    agent.handle.host_event("test.other", "call-2");
    agent.handle.host_event("test.pinged", "call-2");
    let runs = agent
        .wait_for_runs(after.id, |runs| {
            runs.len() >= 2 && runs.iter().all(|r| r.state == ExecutionState::Succeeded)
        })
        .await;
    assert_eq!(runs.len(), 2, "{runs:#?}");
    agent.shutdown().await;
}
