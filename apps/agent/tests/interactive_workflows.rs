//! Interactive workflows in the agent (protocol 23): the Daily Scrum
//! example end to end — a question, a choice of the profile's projects and
//! a checklist — across an agent restart in the middle of the checklist,
//! with the workflow edited meanwhile; answers that do not fit; cancelling
//! a paused run; a Wait that continues by the clock; and the requests
//! refused to clients other than the configuration app.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use deckpilot_agent::Clock;
use deckpilot_core::graph::{Answer, InteractionKind, NodeId, NodeStatus};
use deckpilot_core::{
    ExecutionId, ExecutionState, Profile, Project, ProjectCatalog, ProjectKey, Workflow,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_ipc::interactions::PendingRun;
use deckpilot_ipc::{AgentClient, ClientKind, ErrorCode, Request, Response};
use serde_json::json;
use support::{TempDir, TestAgent, graph, graph_workflow};

const DAILY_SCRUM: &str = include_str!("../../../docs/examples/daily-scrum.workflow.json");

fn profile() -> (Profile, Workflow) {
    let mut profile = Profile::new("Work");
    for (key, name) in [("SHOP", "Shop"), ("CMS", "Content")] {
        profile
            .add_project(Project::new(ProjectKey::new(key).unwrap(), name))
            .unwrap();
    }
    profile.default_project = Some(profile.projects[0].id);
    let scrum: Workflow = serde_json::from_str(DAILY_SCRUM).unwrap();
    profile.workflows.push(scrum.clone());
    (profile, scrum)
}

fn n(id: &str) -> NodeId {
    NodeId::new(id).unwrap()
}

async fn pending(agent: &TestAgent) -> Vec<PendingRun> {
    match agent
        .request(Request::ListPendingInteractions)
        .await
        .unwrap()
    {
        Response::PendingInteractions { runs } => runs,
        other => panic!("unexpected {other:?}"),
    }
}

/// Waits until the run pauses (or ends) and returns what it waits at.
async fn paused_at(agent: &TestAgent, execution: ExecutionId) -> Vec<String> {
    let record = agent.wait_finished(execution).await;
    assert_eq!(record.summary.state, ExecutionState::Waiting, "{record:#?}");
    let runs = pending(agent).await;
    let run = runs
        .iter()
        .find(|r| r.execution == execution)
        .expect("the paused run is listed");
    run.interactions
        .iter()
        .map(|i| i.node.as_str().to_owned())
        .collect()
}

async fn answer(agent: &TestAgent, execution: ExecutionId, node: &str, answer: Answer) {
    let response = agent
        .request(Request::AnswerInteraction {
            execution,
            node: n(node),
            answer,
        })
        .await
        .unwrap();
    assert_eq!(response, Response::PendingRun { run: None });
}

async fn tick(agent: &TestAgent, execution: ExecutionId, item: &str) -> Option<Box<PendingRun>> {
    match agent
        .request(Request::SetChecklistItem {
            execution,
            node: n("after_meeting"),
            item: item.into(),
            checked: true,
        })
        .await
        .unwrap()
    {
        Response::PendingRun { run } => run,
        other => panic!("unexpected {other:?}"),
    }
}

fn checked(run: &PendingRun) -> Vec<(String, bool)> {
    let InteractionKind::Checklist { items, .. } = &run.interactions[0].kind else {
        panic!("a checklist: {run:#?}")
    };
    items.iter().map(|i| (i.label.clone(), i.checked)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daily_scrum_survives_an_agent_restart_in_the_middle_of_the_checklist() {
    let (profile, scrum) = profile();
    let dir = TempDir::new("deckpilot-interactive-scrum");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();

    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    let run = agent.start_workflow(scrum.id).await.unwrap();
    assert_eq!(paused_at(&agent, run.id).await, ["attended"]);
    // A paused run does not count as running: it holds no thread and the
    // status bar of an older app shows it as running only through the
    // protocol mapping.
    let runs = pending(&agent).await;
    assert_eq!(runs[0].workflow_name, "Daily Scrum");
    assert!(!runs[0].definition_changed);

    answer(&agent, run.id, "attended", Answer::YesNo { value: true }).await;
    assert_eq!(paused_at(&agent, run.id).await, ["project"]);
    let runs = pending(&agent).await;
    let InteractionKind::Question {
        answer: deckpilot_core::graph::AnswerSpec::Choice { options, .. },
        ..
    } = &runs[0].interactions[0].kind
    else {
        panic!("a choice")
    };
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, ["Shop", "Content"], "the profile's projects");

    answer(
        &agent,
        run.id,
        "project",
        Answer::Choice {
            selected: vec!["CMS".into()],
        },
    )
    .await;
    assert_eq!(paused_at(&agent, run.id).await, ["after_meeting"]);
    let InteractionKind::Checklist { title, .. } = &pending(&agent).await[0].interactions[0].kind
    else {
        panic!()
    };
    assert_eq!(title, "After the Content Scrum");

    let now = tick(&agent, run.id, "report_jira").await.unwrap();
    assert_eq!(
        checked(&now)[0],
        ("Report the meeting in JIRA".into(), true)
    );
    tick(&agent, run.id, "update_worklog").await.unwrap();

    // The agent restarts mid-checklist; meanwhile the workflow is edited.
    agent.shutdown().await;
    {
        let store = support::open_store(&paths, &key);
        let mut stored = deckpilot_storage::ConfigStore::load_profile(&store, profile.id)
            .unwrap()
            .unwrap();
        let workflow = stored
            .workflows
            .iter_mut()
            .find(|w| w.id == scrum.id)
            .unwrap();
        let mut json = serde_json::to_value(&*workflow).unwrap();
        json["graph"]["nodes"][3]["items"][0]["label"] = json!("Log the meeting in Jira");
        *workflow = serde_json::from_value(json).unwrap();
        deckpilot_storage::ConfigStore::save_profile(&store, &stored).unwrap();
    }
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    assert_eq!(
        agent.execution(run.id).await.summary.state,
        ExecutionState::Waiting
    );
    let runs = pending(&agent).await;
    assert_eq!(runs.len(), 1);
    assert!(runs[0].definition_changed, "the workflow was edited");
    assert_eq!(
        checked(&runs[0]),
        [
            ("Report the meeting in JIRA".to_owned(), true),
            ("Update worklog".to_owned(), true),
            ("Send summary".to_owned(), false),
        ],
        "the ticks and the run's own version survive the restart"
    );

    // The last required item completes the checklist, and it continues.
    assert_eq!(tick(&agent, run.id, "send_summary").await, None);
    let record = agent.wait_finished(run.id).await;
    assert_eq!(
        record.summary.state,
        ExecutionState::Succeeded,
        "{record:#?}"
    );
    for id in ["attended", "project", "after_meeting", "done"] {
        let node = record.nodes.iter().find(|r| r.node.as_str() == id).unwrap();
        assert_eq!(node.status, NodeStatus::Succeeded, "{id}");
        // History never keeps the answers.
        assert!(node.output.is_empty(), "{id}: {:?}", node.output);
    }
    assert_eq!(pending(&agent).await, Vec::new());
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_are_checked_runs_can_be_cancelled_and_only_the_app_may_answer() {
    let (profile, scrum) = profile();
    let dir = TempDir::new("deckpilot-interactive-answers");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    let run = agent.start_workflow(scrum.id).await.unwrap();
    assert_eq!(paused_at(&agent, run.id).await, ["attended"]);

    let refused = agent
        .request(Request::AnswerInteraction {
            execution: run.id,
            node: n("attended"),
            answer: Answer::Text {
                value: "yes".into(),
            },
        })
        .await
        .unwrap_err();
    assert!(
        format!("{refused:?}").contains("InvalidRequest"),
        "{refused:?}"
    );
    let refused = agent
        .request(Request::AnswerInteraction {
            execution: run.id,
            node: n("project"),
            answer: Answer::YesNo { value: true },
        })
        .await
        .unwrap_err();
    assert!(format!("{refused:?}").contains("NotFound"), "{refused:?}");
    assert_eq!(pending(&agent).await.len(), 1, "still waiting");

    // Another client (a plugin host, the command line) cannot read or
    // answer what the workflow asks.
    let mut other = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    let error = other
        .request(Request::ListPendingInteractions)
        .await
        .unwrap_err();
    assert!(
        format!("{error:?}").contains(&format!("{:?}", ErrorCode::Unauthorized)),
        "{error:?}"
    );

    // Cancelling a paused run ends it.
    agent
        .request(Request::CancelExecution { execution: run.id })
        .await
        .unwrap();
    assert_eq!(
        agent.execution(run.id).await.summary.state,
        ExecutionState::Cancelled
    );
    assert_eq!(pending(&agent).await, Vec::new());
    agent.shutdown().await;
}

/// A sensitive text answer reaches the run, never the agent's log (the
/// request is logged at debug level without the answer).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sensitive_answer_is_never_logged() {
    let mut profile = Profile::new("Work");
    let asking = graph_workflow(
        "Ask",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "ask", "type": "question", "prompt": "Token?",
                 "answer": {"type": "text", "sensitive": true}},
                {"id": "done", "type": "stop"},
            ]),
            &json!([
                {"from": "start", "to": "ask"},
                {"from": "ask", "to": "done"},
            ]),
        ),
    );
    profile.workflows.push(asking.clone());
    let dir = TempDir::new("deckpilot-interactive-sensitive");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    let run = agent.start_workflow(asking.id).await.unwrap();
    assert_eq!(paused_at(&agent, run.id).await, ["ask"]);
    answer(
        &agent,
        run.id,
        "ask",
        Answer::Text {
            value: "answer-hunter2".into(),
        },
    )
    .await;
    let record = agent.wait_finished(run.id).await;
    assert_eq!(
        record.summary.state,
        ExecutionState::Succeeded,
        "{record:#?}"
    );
    wait_logged(&["nswerInteraction"]).await;
    // Nor the inputs typed for a test run (refused or not).
    let _ = agent
        .request(Request::StartWorkflowTest {
            test: Box::new(deckpilot_ipc::workflows::WorkflowTest {
                workflow: asking.id,
                source: deckpilot_ipc::workflows::TestSource::Draft,
                inputs: [("token".to_owned(), "input-hunter2".to_owned())].into(),
                mode: deckpilot_core::graph::test_mode::TestMode::default(),
            }),
        })
        .await;
    wait_logged(&["tartWorkflowTest"]).await;
    let log = support::agent_log::test_log();
    assert!(
        !log.contains("input-hunter2"),
        "a test run's input was logged"
    );
    assert!(
        !log.contains("answer-hunter2"),
        "a sensitive answer was logged"
    );
    agent.shutdown().await;
}

/// A draft saved or a workflow file imported keeps the initial value of a
/// sensitive variable and the default of a sensitive input, never the
/// agent's log (the requests are logged at debug level by name only).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sensitive_initial_values_of_drafts_and_imports_are_never_logged() {
    let mut profile = Profile::new("Work");
    let mut asking = graph_workflow(
        "Ask",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "done", "type": "stop"},
            ]),
            &json!([{"from": "start", "to": "done"}]),
        ),
    );
    profile.workflows.push(asking.clone());
    let dir = TempDir::new("deckpilot-interactive-draft-log");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;

    let mut variable = deckpilot_core::graph::WorkflowVariable::new(
        "token",
        deckpilot_core::graph::ValueKind::Text,
    );
    variable.initial = Some("initial-hunter2".into());
    variable.sensitive = true;
    asking.variables.push(variable);
    let mut input = deckpilot_core::graph::WorkflowInput::new(
        "password",
        deckpilot_core::graph::ValueKind::Text,
    );
    input.default = Some("default-hunter2".into());
    input.sensitive = true;
    asking.inputs.push(input);
    agent
        .request(Request::SaveWorkflowDraft {
            workflow: Box::new(asking.clone()),
            note: None,
        })
        .await
        .unwrap();
    wait_logged(&["aveWorkflowDraft"]).await;

    // A file that carries the same values (exported or written by hand).
    let Response::WorkflowFile { mut file } = agent
        .request(Request::ExportWorkflowFile {
            workflow: asking.id,
            revision: Some(0),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let exported = file.to_string();
    let definition = file
        .pointer_mut("/workflow")
        .and_then(serde_json::Value::as_object_mut)
        .unwrap_or_else(|| panic!("no workflow in the file: {exported}"));
    definition.insert(
        "variables".into(),
        json!([{"key": "token", "kind": "text", "initial": "initial-hunter2", "sensitive": true}]),
    );
    definition.insert(
        "inputs".into(),
        json!([{"key": "password", "kind": "text", "default": "default-hunter2", "sensitive": true}]),
    );
    agent
        .request(Request::ImportWorkflowFile {
            file,
            replace: None,
        })
        .await
        .unwrap();
    wait_logged(&["mportWorkflowFile"]).await;

    let log = support::agent_log::test_log();
    assert!(
        !log.contains("initial-hunter2"),
        "a sensitive variable's initial value was logged:\n{log}"
    );
    assert!(
        !log.contains("default-hunter2"),
        "a sensitive input's default was logged:\n{log}"
    );
    agent.shutdown().await;
}

/// A workflow file of the wrong shape is refused with where and what kind
/// of problem it has, never with a part of the file (which may hold a
/// secret): the error reaches the app and any log of IPC errors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_workflow_file_is_refused_without_its_content() {
    let profile = Profile::new("Work");
    let dir = TempDir::new("deckpilot-malformed-workflow-file");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;

    for workflow in [
        json!("token=marker-hunter2"),
        json!({"id": "marker-hunter2"}),
        json!({"graph": {"version": "marker-hunter2"}}),
    ] {
        let refused = agent
            .request(Request::ImportWorkflowFile {
                file: json!({
                    "kind": "deckpilot.workflow",
                    "format": 1,
                    "workflow": workflow,
                }),
                replace: None,
            })
            .await;
        let Err(deckpilot_ipc::ClientError::Agent(error)) = refused else {
            panic!("the file was not refused: {refused:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        let shown = format!("{error:?}");
        assert!(
            !shown.contains("hunter2"),
            "the error repeats the file: {shown}"
        );
        assert!(
            error.message.contains("the workflow file cannot be read"),
            "the error says what was refused: {}",
            error.message
        );
    }
    agent.shutdown().await;
}

/// A request the agent cannot read is refused with where and what kind of
/// problem it has, never with a part of it (#636): serde's own message
/// repeats the values it refuses, and a request may hold a secret. The
/// reply must not repeat it. The agent does not log a refused request
/// today (server.rs answers it without logging); the log check guards
/// against logging it in the future.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_request_is_refused_without_its_content() {
    use deckpilot_ipc::framing::{read_message, write_message};
    use deckpilot_ipc::{ClientMessage, PROTOCOL_VERSION, ServerMessage, SharedStream};
    use tokio::io::AsyncWriteExt;

    let profile = Profile::new("Work");
    let dir = TempDir::new("deckpilot-malformed-request");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;

    let stream = SharedStream::new(agent.paths.endpoint().connect().await.unwrap());
    let mut reader = tokio::io::BufReader::new(stream.clone());
    let mut writer = stream;
    write_message(
        &mut writer,
        &ClientMessage::Hello {
            protocol: PROTOCOL_VERSION,
            token: deckpilot_ipc::token::read(&agent.paths.token_file).unwrap(),
            client: ClientKind::Desktop,
        },
    )
    .await
    .unwrap();
    let welcome = read_message::<_, ServerMessage>(&mut reader).await.unwrap();
    assert!(
        matches!(welcome, Some(ServerMessage::Welcome { .. })),
        "{welcome:?}"
    );

    for line in [
        // Not JSON.
        r#"{"type": "request", "id": 1, "request": {"type": "getStatus", "x": marker-hunter2}}"#,
        // A request that does not exist.
        r#"{"type": "request", "id": 2, "request": {"type": "marker-hunter2"}}"#,
        // A value of the wrong type.
        r#"{"type": "request", "id": 3, "request": {"type": "setPluginSettings", "plugin": "p", "values": "token=marker-hunter2"}}"#,
        r#"{"type": "request", "id": 4, "request": {"type": "setActiveProfile", "profile": "marker-hunter2"}}"#,
        // Not a message at all.
        r#"{"type": "marker-hunter2"}"#,
    ] {
        writer.write_all(line.as_bytes()).await.unwrap();
        writer.write_all(b"\n").await.unwrap();
        writer.flush().await.unwrap();
        let reply = read_message::<_, ServerMessage>(&mut reader).await.unwrap();
        let Some(ServerMessage::Error { error, .. }) = reply else {
            panic!("{line} was not refused: {reply:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{line}");
        let shown = format!("{error:?}");
        assert!(
            !shown.contains("hunter2"),
            "the reply repeats the request: {shown}"
        );
        assert!(
            error.message.starts_with("malformed message: ")
                || error.message.starts_with("invalid request: "),
            "the reply says what was refused: {}",
            error.message
        );
    }
    // The connection still serves requests. A request from this test is
    // logged, so the capture is known to work: the check below would see a
    // refused request should it ever be logged.
    let _ = agent
        .request(Request::ListWorkflowRevisions {
            workflow: deckpilot_core::WorkflowId::new(),
        })
        .await;
    wait_logged(&["istWorkflowRevisions"]).await;
    let log = support::agent_log::test_log();
    assert!(
        !log.contains("hunter2"),
        "a malformed request was logged:\n{log}"
    );
    agent.shutdown().await;
}

/// Plugin settings (one declared `sensitive` holds a token) and an
/// action's parameters (a header, say) reach the plugin, never the agent's
/// log. The agent answers both requests in its plugin worker, which logs
/// neither, and never passes them to the request log of the service.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_settings_and_action_parameters_are_never_logged() {
    let profile = Profile::new("Work");
    let dir = TempDir::new("deckpilot-plugin-values-log");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;

    // A plugin that is not installed: the request is answered (with an
    // error) after everything that could log it has run.
    let _ = agent
        .request(Request::SetPluginSettings {
            plugin: "com.example.missing".into(),
            values: [("apiToken".to_owned(), json!("setting-hunter2"))].into(),
        })
        .await;
    let _ = agent
        .request(Request::InvokePluginAction {
            plugin: "com.example.missing".into(),
            action: "send".into(),
            params: [(
                "headers".to_owned(),
                json!("Authorization: Bearer param-hunter2"),
            )]
            .into(),
        })
        .await;
    // Something at debug level from this test, so the capture is known to
    // be working when the values are looked for.
    let _ = agent
        .request(Request::ListWorkflowRevisions {
            workflow: deckpilot_core::WorkflowId::new(),
        })
        .await;
    wait_logged(&["istWorkflowRevisions"]).await;

    let log = support::agent_log::test_log();
    assert!(
        !log.contains("setting-hunter2"),
        "a plugin setting's value was logged:\n{log}"
    );
    assert!(
        !log.contains("param-hunter2"),
        "a plugin action's parameter was logged:\n{log}"
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wait_continues_when_its_time_has_come() {
    let mut profile = Profile::new("Work");
    let waiting = graph_workflow(
        "Later",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "pause", "type": "wait", "minutes": 30},
                {"id": "done", "type": "stop"},
            ]),
            &json!([
                {"from": "start", "to": "pause"},
                {"from": "pause", "to": "done"},
            ]),
        ),
    );
    profile.workflows.push(waiting.clone());
    let dir = TempDir::new("deckpilot-interactive-wait");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let offset = Arc::new(AtomicU64::new(0));
    let clock: Clock = {
        let offset = offset.clone();
        Arc::new(move || SystemTime::now() + Duration::from_secs(offset.load(Ordering::SeqCst)))
    };
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, Some(clock)).await;
    let run = agent.start_workflow(waiting.id).await.unwrap();
    assert_eq!(paused_at(&agent, run.id).await, ["pause"]);
    let InteractionKind::Wait { due_at, .. } = pending(&agent).await[0].interactions[0].kind else {
        panic!()
    };
    assert!(due_at.is_some());
    // Half an hour later, the agent's periodic check continues it.
    offset.store(31 * 60, Ordering::SeqCst);
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    loop {
        let state = agent.execution(run.id).await.summary.state;
        if state == ExecutionState::Succeeded {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{state:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(pending(&agent).await, Vec::new());
    agent.shutdown().await;
}

/// Waits until the agent logged, in this test, a line with all of `parts`.
async fn wait_logged(parts: &[&str]) {
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    loop {
        let log = support::agent_log::test_log();
        if log
            .lines()
            .any(|line| parts.iter().all(|p| line.contains(p)))
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "nothing logged with {parts:?}:\n{log}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
/// Decision 2 (scenario G): a schedule never starts a workflow while a
/// run of it waits, so paused runs do not pile up; by hand it starts up
/// to four paused runs, then `workflowPaused`. Unanswered runs expire.
async fn existing_workflow_one_paused_run_rule_for_triggers() {
    use deckpilot_core::trigger::{Schedule, WorkflowTrigger};
    let mut profile = Profile::new("Work");
    let mut asking = graph_workflow(
        "Every minute",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "ok", "type": "question", "prompt": "Still there?",
                 "answer": {"type": "confirm"}},
            ]),
            &json!([{"from": "start", "to": "ok"}]),
        ),
    );
    asking.triggers = vec![WorkflowTrigger::schedule(Schedule::Interval { minutes: 1 })];
    profile.workflows.push(asking.clone());
    let dir = TempDir::new("deckpilot-interactive-bounded");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let offset = Arc::new(AtomicU64::new(0));
    let clock: Clock = {
        let offset = offset.clone();
        Arc::new(move || SystemTime::now() + Duration::from_secs(offset.load(Ordering::SeqCst)))
    };
    let agent = TestAgent::start_unlocked(&paths, &key, &MockBackend::new(), Some(clock)).await;

    // The schedule starts one run, which pauses. An interval counts from
    // when the scheduler first saw it, so the clock moves a minute at a
    // time until the run is there.
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    let paused = loop {
        let runs = agent.runs(asking.id).await;
        if let Some(run) = runs.first() {
            break run.id;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the schedule did not fire"
        );
        offset.fetch_add(61, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(
        agent.wait_finished(paused).await.summary.state,
        ExecutionState::Waiting
    );

    // The next firings are refused while it waits: no second paused run.
    offset.fetch_add(61, Ordering::SeqCst);
    wait_logged(&["Every minute", "waits for an answer"]).await;
    offset.fetch_add(61, Ordering::SeqCst);
    assert_eq!(agent.runs(asking.id).await.len(), 1);
    // By hand it starts while one waits, up to four paused runs.
    for _ in 0..3 {
        let run = agent.start_workflow(asking.id).await.unwrap();
        assert_eq!(
            agent.wait_finished(run.id).await.summary.state,
            ExecutionState::Waiting
        );
    }
    // The fifth is refused, with its stable reason.
    let refused = agent.start_workflow(asking.id).await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("workflowPaused"),
        "{refused:?}"
    );
    // The schedule still does not start it.
    offset.fetch_add(61, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(agent.runs(asking.id).await.len(), 4);

    // Nobody answers for 31 days: the run is cancelled as expired.
    offset.fetch_add(31 * 24 * 3600, Ordering::SeqCst);
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    loop {
        let record = agent.execution(paused).await;
        if record.summary.state == ExecutionState::Cancelled {
            assert!(record.summary.message.contains("expired"), "{record:#?}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{record:#?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        pending(&agent)
            .await
            .iter()
            .all(|run| run.execution != paused)
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_more_than_64_runs_of_a_profile_wait() {
    use deckpilot_storage::waiting_runs::{WaitingMeta, WaitingRun};
    let (profile, scrum) = profile();
    let other = graph_workflow(
        "Plain",
        graph(
            &json!([{"id": "start", "type": "trigger"}, {"id": "done", "type": "stop"}]),
            &json!([{"from": "start", "to": "done"}]),
        ),
    );
    let mut profile = profile;
    profile.workflows.push(other.clone());
    let dir = TempDir::new("deckpilot-interactive-cap");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    {
        // 64 runs of other (deleted) workflows already wait.
        let store = support::open_store(&paths, &key);
        let snapshot: deckpilot_core::graph::RunSnapshot = serde_json::from_value(json!({
            "version": 1, "elapsedMs": 0,
            "initial": { "profileId": profile.id.to_string(), "projectId": null },
            "taken": {}, "contexts": {}, "variables": {}, "initialVariables": {},
            "outputs": {}, "reports": [], "waiting": {}
        }))
        .unwrap();
        let now = u64::try_from(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        for _ in 0..64 {
            store
                .save_waiting_run(&WaitingRun {
                    execution: ExecutionId::new(),
                    profile: profile.id,
                    definition: Workflow::new("Gone"),
                    definition_version: "v".into(),
                    snapshot: snapshot.clone(),
                    meta: WaitingMeta::default(),
                    due_at: None,
                    created_at: now,
                    updated_at: now,
                    revision: None,
                    phase: deckpilot_storage::waiting_runs::RunPhase::Paused,
                    event_source: None,
                })
                .unwrap();
        }
    }
    let agent = TestAgent::start_unlocked(&paths, &key, &MockBackend::new(), None).await;
    // A workflow that can pause does not start; one that cannot still does.
    let refused = agent.start_workflow(scrum.id).await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("workflowPausedLimit"),
        "{refused:?}"
    );
    let plain = agent.start_workflow(other.id).await.unwrap();
    assert_eq!(
        agent.wait_finished(plain.id).await.summary.state,
        ExecutionState::Succeeded
    );
    agent.shutdown().await;
}
