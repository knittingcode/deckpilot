//! The trigger context of workflow runs (`workflow.trigger.…`,
//! `docs/variables.md`) against a real agent with two simulated MK.2s
//! that show the same layout: the key that started a run on either device,
//! with the profile, layout and page of the press; a long press; a run the
//! app started (no key, so a node that needs one fails before it acts);
//! two runs from two keys at once, while one device turns its page; and a
//! run paused at a question that keeps its key across an agent restart.

mod support;

use std::time::Duration;

use deckpilot_core::graph::{Answer, NodeId, NodeStatus, ValueKind, WorkflowVariable};
use deckpilot_core::{
    BindingTarget, ControlBinding, DeviceLayout, ExecutionRecord, ExecutionState, LayoutPage,
    Profile, Trigger, TriggerGesture, TriggerKey, Workflow, WorkflowId,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{ConnectionState, ControlId, ControlInput, DeviceId, models};
use deckpilot_ipc::{Request, Response};
use serde_json::json;
use support::{TIMEOUT, TempDir, TestAgent, graph, graph_workflow};

fn key(index: u16) -> ControlId {
    ControlId::Key { index }
}

/// What a run read, in `remember`'s variables (also through an action's
/// parameters: `system.device.current.id` in its message).
const READ: [(&str, &str); 9] = [
    ("type", "{{ workflow.trigger.type }}"),
    ("gesture", "{{ workflow.trigger.gesture }}"),
    ("key", "{{ workflow.trigger.key.id }}"),
    ("index", "{{ workflow.trigger.key.index }}"),
    ("device", "{{ workflow.trigger.device.id }}"),
    ("model", "{{ workflow.trigger.device.model }}"),
    ("page", "{{ workflow.trigger.page.id }}"),
    ("layout", "{{ workflow.trigger.layout.id }}"),
    ("profile", "{{ workflow.trigger.profile.id }}"),
];

/// `start → [first] → remember (every trigger variable) → log`, `log`
/// logging the run's device through its parameter. `first`: nodes to run
/// before, as JSON, in order.
fn reporting(
    name: &str,
    first: &[serde_json::Value],
    log: deckpilot_core::ActionInstanceId,
) -> Workflow {
    let values: serde_json::Map<String, serde_json::Value> = READ
        .iter()
        .map(|(key, template)| {
            (
                (*key).to_owned(),
                json!({"type": "template", "template": template}),
            )
        })
        .collect();
    let mut nodes = vec![json!({"id": "start", "type": "trigger"})];
    nodes.extend(first.iter().cloned());
    nodes.push(json!({"id": "remember", "type": "setVariable", "values": values}));
    nodes.push(
        json!({"id": "log", "type": "action", "action": log, "mappings": {
            "message": {"type": "template", "template": "from {{ system.device.current.id }}"},
        }}),
    );
    let ids: Vec<String> = nodes
        .iter()
        .map(|n| n["id"].as_str().unwrap().to_owned())
        .collect();
    let edges: Vec<serde_json::Value> = ids
        .windows(2)
        .map(|pair| {
            // A yes/no question goes on with its `true` port.
            let port = if pair[0] == "ready" { "true" } else { "out" };
            json!({"from": pair[0], "port": port, "to": pair[1]})
        })
        .collect();
    let mut workflow = graph_workflow(name, graph(&json!(nodes), &json!(edges)));
    workflow.variables = READ
        .iter()
        .map(|(key, _)| WorkflowVariable::new(*key, ValueKind::Text))
        .collect();
    workflow
}

struct Setup {
    profile: Profile,
    report: WorkflowId,
    slow_one: WorkflowId,
    slow_two: WorkflowId,
    ask: WorkflowId,
    home: deckpilot_core::PageId,
    second: deckpilot_core::PageId,
}

/// Keys of the shared layout: 0 Report (press), 1 Slow one, 2 Slow two,
/// 3 opens the second page, 4 Report (long press), 5 Ask, 6 a Multi
/// Action Switch and 7 a Random Action, each starting Report.
fn setup() -> Setup {
    let registry = support::registry();
    let mut profile = Profile::new("Work");
    let log = registry
        .create_instance(
            "Log",
            deckpilot_modules::general::log_id(),
            &deckpilot_core::ActionParameters::new().with(
                "message",
                deckpilot_core::ParameterValue::Text("log".into()),
            ),
        )
        .unwrap();
    let log_id = log.id;
    profile.actions.push(log);
    let delay = |ms: u32| json!({"id": "slow", "type": "delay", "ms": ms});
    let report = reporting("Report", &[], log_id);
    let slow_one = reporting("Slow one", &[delay(1_500)], log_id);
    let slow_two = reporting("Slow two", &[delay(1_500)], log_id);
    let ask = reporting(
        "Ask",
        &[
            json!({"id": "ready", "type": "question", "prompt": "Ready?",
                 "answer": {"type": "yesNo"}}),
        ],
        log_id,
    );
    let ids = (report.id, slow_one.id, slow_two.id, ask.id);
    // A Multi Action Switch (two states, both Report) and a Random Action
    // whose only candidate is Report.
    let switch = registry
        .create_instance(
            "Switch",
            deckpilot_modules::deck::multi_switch_id(),
            &deckpilot_core::ActionParameters::new().with(
                deckpilot_modules::deck::switch::STATES,
                deckpilot_core::ParameterValue::Text(format!(
                    "workflow:{0} | Report | dot\nworkflow:{0} | Again | dot",
                    ids.0
                )),
            ),
        )
        .unwrap();
    let random = registry
        .create_instance(
            "Random",
            deckpilot_modules::deck::random_id(),
            &deckpilot_core::ActionParameters::new().with(
                deckpilot_modules::deck::random::CANDIDATES,
                deckpilot_core::ParameterValue::Text(format!("workflow:{}", ids.0)),
            ),
        )
        .unwrap();
    let (switch_id, random_id) = (switch.id, random.id);
    profile.actions.extend([switch, random]);
    profile.workflows.extend([report, slow_one, slow_two, ask]);
    let mut layout = DeviceLayout::new("Main", models::stream_deck_mk2().id);
    let second = LayoutPage::new("Second");
    let starts = |index: u16, trigger: Trigger, workflow: WorkflowId| {
        ControlBinding::new(key(index), trigger, BindingTarget::Workflow { workflow })
    };
    layout.pages[0].bindings = vec![
        starts(0, Trigger::Press, ids.0),
        starts(1, Trigger::Press, ids.1),
        starts(2, Trigger::Press, ids.2),
        ControlBinding::new(
            key(3),
            Trigger::Press,
            BindingTarget::OpenPage { page: second.id },
        ),
        starts(4, Trigger::LongPress, ids.0),
        starts(5, Trigger::Press, ids.3),
        ControlBinding::new(key(6), Trigger::Press, BindingTarget::action(switch_id)),
        ControlBinding::new(key(7), Trigger::Press, BindingTarget::action(random_id)),
    ];
    let (home, second_id) = (layout.home_page, second.id);
    layout.pages.push(second);
    profile.layouts.push(layout);
    for workflow in &profile.workflows {
        assert_eq!(
            workflow.validate(&profile, &registry),
            Vec::<String>::new(),
            "{}",
            workflow.name
        );
    }
    Setup {
        profile,
        report: ids.0,
        slow_one: ids.1,
        slow_two: ids.2,
        ask: ids.3,
        home,
        second: second_id,
    }
}

async fn connected(agent: &TestAgent, device: &DeviceId) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let status = agent.status().await;
        if status
            .devices
            .iter()
            .any(|d| d.id == *device && d.state == ConnectionState::Connected && d.page.is_some())
        {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{status:#?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn tap(agent: &TestAgent, device: &DeviceId, index: u16) {
    agent.mock.send_inputs(
        device,
        &[
            (key(index), ControlInput::Press),
            (key(index), ControlInput::Release),
        ],
    );
}

/// The `count`th run of `workflow` (oldest first), once it is no longer
/// running.
async fn run(agent: &TestAgent, workflow: WorkflowId, count: usize) -> ExecutionRecord {
    let runs = agent
        .wait_for_runs(workflow, |runs| runs.len() >= count)
        .await;
    let id = runs[runs.len() - count].id;
    agent.wait_finished(id).await
}

fn node<'a>(record: &'a ExecutionRecord, id: &str) -> &'a deckpilot_core::graph::NodeReport {
    record
        .nodes
        .iter()
        .find(|n| n.node.as_str() == id)
        .unwrap_or_else(|| panic!("no node {id} in {record:#?}"))
}

/// What `remember` read.
fn read(record: &ExecutionRecord) -> std::collections::BTreeMap<String, String> {
    assert_eq!(
        record.summary.state,
        ExecutionState::Succeeded,
        "{record:#?}"
    );
    let output = &node(record, "remember").output;
    assert_eq!(
        node(record, "log").message,
        format!("from {}", output["device"]),
        "system.device.current.id is the key's device"
    );
    output.clone()
}

/// What a run of `index` on `device`, by `gesture` (`kind`), on `page`
/// reads.
fn expected(
    s: &Setup,
    device: &DeviceId,
    index: u16,
    gesture: TriggerGesture,
    page: deckpilot_core::PageId,
) -> std::collections::BTreeMap<String, String> {
    let key = TriggerKey {
        device: device.clone(),
        control: self::key(index),
        profile: s.profile.id,
        layout: s.profile.layouts[0].id,
        page,
        gesture: Some(gesture),
    };
    let kind = if gesture == TriggerGesture::Press {
        "key"
    } else {
        "gesture"
    };
    [
        ("type", kind.to_owned()),
        ("gesture", gesture.as_str().to_owned()),
        ("key", key.key_id()),
        ("index", index.to_string()),
        ("device", device.to_string()),
        ("model", device.model.as_str().to_owned()),
        ("page", page.to_string()),
        ("layout", key.layout.to_string()),
        ("profile", key.profile.to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn each_run_knows_the_key_that_started_it() {
    let s = setup();
    let dir = TempDir::new("deckpilot-trigger-context");
    let (paths, db_key) = support::data_dir(&dir, &s.profile, &[]);
    let mock = MockBackend::new();
    let a = mock.plug(&models::stream_deck_mk2(), "TRIG-A");
    let b = mock.plug(&models::stream_deck_mk2(), "TRIG-B");
    let agent = TestAgent::start_unlocked(&paths, &db_key, &mock, None).await;
    connected(&agent, &a).await;
    connected(&agent, &b).await;

    // The same key of the same layout on two devices: two keys.
    tap(&agent, &a, 0);
    let on_a = read(&run(&agent, s.report, 1).await);
    assert_eq!(on_a, expected(&s, &a, 0, TriggerGesture::Press, s.home));
    tap(&agent, &b, 0);
    let on_b = read(&run(&agent, s.report, 2).await);
    assert_eq!(on_b, expected(&s, &b, 0, TriggerGesture::Press, s.home));
    assert_ne!(on_a["key"], on_b["key"]);

    // A long press says so.
    agent.mock.send_input(&b, key(4), ControlInput::Press);
    let long = read(&run(&agent, s.report, 3).await);
    agent.mock.send_input(&b, key(4), ControlInput::Release);
    assert_eq!(long, expected(&s, &b, 4, TriggerGesture::LongPress, s.home));

    // Started from the app: its type, and the node that needs a key fails
    // before it does anything.
    let started = agent.start_workflow(s.report).await.unwrap();
    let record = agent.wait_finished(started.id).await;
    assert_eq!(record.summary.state, ExecutionState::Failed, "{record:#?}");
    let remember = node(&record, "remember");
    assert_eq!(remember.status, NodeStatus::Failed);
    let error = remember.error.as_ref().unwrap();
    assert!(
        error
            .message
            .contains("no device's control started the run"),
        "{error:?}"
    );
    assert!(
        record
            .nodes
            .iter()
            .all(|n| n.node.as_str() != "log" || n.status != NodeStatus::Succeeded),
        "nothing ran after it: {record:#?}"
    );

    // A Multi Action Switch's state and a Random Action's pick run as the
    // key's own binding: with the key that was pressed.
    tap(&agent, &a, 6);
    let switched = read(&run(&agent, s.report, 5).await);
    assert_eq!(switched, expected(&s, &a, 6, TriggerGesture::Press, s.home));
    tap(&agent, &b, 7);
    let picked = read(&run(&agent, s.report, 6).await);
    assert_eq!(picked, expected(&s, &b, 7, TriggerGesture::Press, s.home));

    // Two runs from two keys of two devices at once; while they run,
    // device A turns its page. Each keeps its own key and the page it was
    // pressed on.
    tap(&agent, &a, 1);
    tap(&agent, &b, 2);
    agent
        .wait_for_runs(s.slow_two, |runs| !runs.is_empty())
        .await;
    tap(&agent, &a, 3);
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while agent
        .status()
        .await
        .devices
        .iter()
        .find(|d| d.id == a)
        .and_then(|d| d.page_id)
        != Some(s.second)
    {
        assert!(tokio::time::Instant::now() < deadline, "A did not turn");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let one = run(&agent, s.slow_one, 1).await;
    let two = run(&agent, s.slow_two, 1).await;
    assert!(
        one.summary.started_at < two.summary.finished_at.unwrap()
            && two.summary.started_at < one.summary.finished_at.unwrap(),
        "the runs overlapped"
    );
    assert_eq!(
        read(&one),
        expected(&s, &a, 1, TriggerGesture::Press, s.home)
    );
    assert_eq!(
        read(&two),
        expected(&s, &b, 2, TriggerGesture::Press, s.home)
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paused_run_keeps_its_key_across_a_restart() {
    let s = setup();
    let dir = TempDir::new("deckpilot-trigger-paused");
    let (paths, db_key) = support::data_dir(&dir, &s.profile, &[]);
    let mock = MockBackend::new();
    let b = mock.plug(&models::stream_deck_mk2(), "TRIG-B");
    let agent = TestAgent::start_unlocked(&paths, &db_key, &mock, None).await;
    connected(&agent, &b).await;
    tap(&agent, &b, 5);
    let paused = run(&agent, s.ask, 1).await;
    assert_eq!(paused.summary.state, ExecutionState::Waiting, "{paused:#?}");
    agent.shutdown().await;

    // After the restart the device shows another page; the run still
    // reads the key it was started by.
    let agent = TestAgent::start_unlocked(&paths, &db_key, &mock, None).await;
    connected(&agent, &b).await;
    tap(&agent, &b, 3);
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while agent
        .status()
        .await
        .devices
        .iter()
        .find(|d| d.id == b)
        .and_then(|d| d.page_id)
        != Some(s.second)
    {
        assert!(tokio::time::Instant::now() < deadline, "B did not turn");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let response = agent
        .request(Request::AnswerInteraction {
            execution: paused.summary.id,
            node: NodeId::new("ready").unwrap(),
            answer: Answer::YesNo { value: true },
        })
        .await
        .unwrap();
    assert_eq!(response, Response::PendingRun { run: None });
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let record = loop {
        let record = agent.execution(paused.summary.id).await;
        if record.summary.state.is_finished() {
            break record;
        }
        assert!(tokio::time::Instant::now() < deadline, "{record:#?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(
        read(&record),
        expected(&s, &b, 5, TriggerGesture::Press, s.home)
    );
    agent.shutdown().await;
}
