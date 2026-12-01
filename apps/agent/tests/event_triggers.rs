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

    // Every report goes through the agent's command queue, as requests
    // do: once a request after it is answered, the report was handled and
    // any run it started is listed. Each step also waits until no run is
    // going, so the "already running" rule never hides a second start —
    // without de-duplication the repeat below would start a second run.
    let settle = |count: usize| {
        let agent = &agent;
        let id = after.id;
        async move {
            agent.status().await;
            agent
                .wait_for_runs(id, |runs| {
                    runs.len() == count && runs.iter().all(|r| r.state == ExecutionState::Succeeded)
                })
                .await
        }
    };

    agent.handle.host_event("test.pinged", "call-1");
    let runs = settle(1).await;
    assert_eq!(runs[0].trigger, ExecutionTrigger::Event);
    assert_eq!(runs[0].trigger_detail.as_deref(), Some("test.pinged"));

    // The same occurrence again, after the first run ended: ignored.
    agent.handle.host_event("test.pinged", "call-1");
    settle(1).await;
    // Another event: not this trigger's.
    agent.handle.host_event("test.other", "call-2");
    settle(1).await;
    // A new occurrence starts it again.
    agent.handle.host_event("test.pinged", "call-2");
    settle(2).await;
    agent.shutdown().await;
}
