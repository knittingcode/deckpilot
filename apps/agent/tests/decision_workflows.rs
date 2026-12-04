//! Decision workflows in the agent (protocol 26), the acceptance scenarios
//! of `docs/workflow-graphs.md` end to end with fixture data only:
//!
//! - **A** `with_projects::after_meeting_end_to_end`: the After Meeting
//!   example, its Run Command asking for consent, the task chosen after an
//!   agent restart, the JIRA link built from the project variable
//!   (`https://jira.example.test`); `meeting_ended_starts_the_workflow_once_across_restarts`
//!   for its trigger (`calls.meetingEnded`, once per occurrence).
//! - **C** `new_revision_for_new_runs_old_run_continues`.
//! - **D** `with_projects::paused_decision_run_survives_agent_restart` and
//!   `in_flight_command_is_not_rerun_after_crash`.
//! - **E** `with_projects::frg_run_keeps_captured_context_while_plg_run_starts`.
//!
//! Project variables resolve only with the Projects plugin: the scenarios
//! that read them (`with_projects`) run the agent binary with it bundled
//! (feature `plugins`).
//! - **F** the command policy (consent, denied classes, the switch, the
//!   failures), the masked transcript, desktop-only requests.
//! - **G** `legacy_run_command_action_unchanged` (and
//!   `interactive_workflows.rs::existing_workflow_one_paused_run_rule_for_triggers`).
//!
//! The commands run a fixture script (`tests/fixtures/idw/bonprix`, Unix);
//! never a real tool, host or Teams.

// Without plugins (or off Unix, without the fixture tool) some scenarios
// and their helpers are left out.
#![cfg_attr(
    any(not(feature = "plugins"), not(unix)),
    allow(dead_code, unused_imports)
)]

#[cfg(feature = "plugins")]
#[path = "support/first_party.rs"]
mod first_party;
mod support;

use std::path::{Path, PathBuf};

use deckpilot_core::graph::{Answer, InteractionKind, NodeId};
use deckpilot_core::variables::VariableValue;
use deckpilot_core::variables::project_variables::{
    ProjectVariableDefinition, ProjectVariableKey, ProjectVariableType,
};
use deckpilot_core::{
    ActionParameters, ExecutionId, ExecutionState, ModuleId, ParameterValue, Profile, Project,
    ProjectCatalog, ProjectKey, Workflow,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_ipc::interactions::PendingRun;
use deckpilot_ipc::workflows::{RevisionState, TranscriptEntry, WorkflowRevisionInfo};
use deckpilot_ipc::{AgentClient, ClientKind, ErrorCode, Request, Response};
use deckpilot_storage::ConfigStore;
use serde_json::json;
use support::{TempDir, TestAgent, graph, graph_workflow};

const AFTER_MEETING: &str = include_str!("../../../docs/examples/after-meeting.workflow.json");
const JIRA: &str = "https://jira.example.test";

fn n(id: &str) -> NodeId {
    NodeId::new(id).unwrap()
}

fn key(text: &str) -> ProjectVariableKey {
    ProjectVariableKey::new(text).unwrap()
}

/// Module settings: *Allow running commands* and the allow-list.
fn command_settings(allow: bool, allowed: &[&Path]) -> Vec<(ModuleId, ActionParameters)> {
    let list = allowed
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    vec![
        (
            ModuleId::new("system").unwrap(),
            ActionParameters::new().with("allowCommands", ParameterValue::Boolean(allow)),
        ),
        (
            ModuleId::new("terminal").unwrap(),
            ActionParameters::new().with("executableAllowList", ParameterValue::Text(list)),
        ),
    ]
}

/// A profile with the projects FRG and PLG, the project variables
/// `jira_base_url` and `command` (argv) and their values.
fn projects_profile(fixture: Option<&Path>) -> Profile {
    let mut profile = Profile::new("Work");
    for code in ["FRG", "PLG"] {
        let mut project = Project::new(ProjectKey::new(code).unwrap(), code);
        project
            .variables
            .insert(key("jira_base_url"), VariableValue::String(JIRA.into()));
        if let Some(fixture) = fixture {
            project.variables.insert(
                key("command"),
                VariableValue::Argv(vec![
                    fixture.to_string_lossy().into_owned(),
                    "start".into(),
                    format!("--{}", code.to_lowercase()),
                ]),
            );
        }
        profile.add_project(project).unwrap();
    }
    profile.default_project = Some(profile.projects[0].id);
    profile
}

/// A copy of the fixture tool in `dir` (canonical path), and its argv log.
fn fixture(dir: &TempDir) -> (PathBuf, PathBuf) {
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let tool = bin.join("bonprix");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/idw/bonprix"),
        &tool,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tool = std::fs::canonicalize(tool).unwrap();
    let log = tool.with_file_name("argv.log");
    (tool, log)
}

fn calls(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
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

/// Waits until the run pauses; what it waits at.
async fn paused(agent: &TestAgent, execution: ExecutionId) -> PendingRun {
    let record = agent.wait_finished(execution).await;
    assert_eq!(record.summary.state, ExecutionState::Waiting, "{record:#?}");
    pending(agent)
        .await
        .into_iter()
        .find(|r| r.execution == execution)
        .expect("the paused run is listed")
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

fn choice(value: &str) -> Answer {
    Answer::Choice {
        selected: vec![value.to_owned()],
    }
}

/// The After Meeting example with `tool` as its program and the
/// `calls.meetingEnded` trigger.
fn after_meeting(tool: &Path) -> Workflow {
    let text = AFTER_MEETING.replace(
        "\"bonprix\\ntasks\\nlist\"",
        &format!("\"{}\\ntasks\\nlist\"", tool.display()),
    );
    let mut workflow: Workflow = serde_json::from_str(&text).unwrap();
    workflow.triggers = vec![
        serde_json::from_value(json!({
            "type": "event", "source": "calls.meetingEnded"
        }))
        .unwrap(),
    ];
    workflow
}

/// `workflow` with a question after its `url` node that shows the link
/// (history never holds node outputs; a later node reads them).
#[allow(clippy::needless_pass_by_value)] // Built and wrapped in one expression.
fn shows_link(workflow: Workflow) -> Workflow {
    let mut value = serde_json::to_value(&workflow).unwrap();
    let graph = &mut value["graph"];
    graph["nodes"].as_array_mut().unwrap().push(json!({
        "id": "open", "type": "question", "prompt": "{{ steps.url.output.url }}",
        "answer": {"type": "confirm"}
    }));
    let edges = graph["edges"].as_array_mut().unwrap();
    edges.retain(|e| e["from"] != "url");
    edges.push(json!({"from": "url", "port": "out", "to": "open"}));
    edges.push(json!({"from": "open", "port": "out", "to": "done"}));
    serde_json::from_value(value).unwrap()
}

/// What the run's `open` question shows: the link it built.
fn shown_link(waiting: &PendingRun) -> String {
    match &waiting.interactions[0].kind {
        InteractionKind::Question { prompt, .. }
            if waiting.interactions[0].node.as_str() == "open" =>
        {
            prompt.clone()
        }
        _ => panic!("the link question: {waiting:#?}"),
    }
}

/// A workflow whose graph is stored in the format its nodes need.
fn v2(name: &str, mut graph: deckpilot_core::graph::WorkflowGraph) -> Workflow {
    graph.normalize_version();
    graph_workflow(name, graph)
}

fn audit(paths: &deckpilot_ipc::paths::AgentPaths) -> String {
    std::fs::read_to_string(paths.log_dir.join("terminal-audit.jsonl")).unwrap_or_default()
}

/// Scenario A (the trigger): `calls.meetingEnded` starts the workflow
/// once per occurrence, also after the agent restarted (decision 6).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_ended_starts_the_workflow_once_across_restarts() {
    let dir = TempDir::new("deckpilot-idw-meeting-ended");
    let mut profile = Profile::new("Work");
    let mut workflow = planning_workflow(&[("scrum", "Scrum")]);
    workflow.triggers = vec![
        serde_json::from_value(json!({
            "type": "event", "source": "calls.meetingEnded"
        }))
        .unwrap(),
    ];
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    agent.handle.host_event("calls.meetingEnded", "meeting-1");
    agent.handle.host_event("calls.meetingEnded", "meeting-1");
    let runs = agent
        .wait_for_runs(workflow.id, |runs| !runs.is_empty())
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(agent.runs(workflow.id).await.len(), 1);
    paused(&agent, runs[0].id).await;
    answer(&agent, runs[0].id, "kind", choice("scrum")).await;
    agent.wait_finished(runs[0].id).await;

    // The same occurrence reported again after a restart: no new run.
    agent.shutdown().await;
    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    agent.handle.host_event("calls.meetingEnded", "meeting-1");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(agent.runs(workflow.id).await.len(), 1);
    // A new occurrence starts it.
    agent.handle.host_event("calls.meetingEnded", "meeting-2");
    agent
        .wait_for_runs(workflow.id, |runs| runs.len() == 2)
        .await;
    agent.shutdown().await;
}

/// A Wait for Event continues when the event arrives, or through
/// `timeout` when its time is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_for_event_continues_on_the_event_or_its_timeout() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = TempDir::new("deckpilot-idw-wait-event");
    let mut profile = Profile::new("Work");
    let workflow = v2(
        "Wait for the meeting",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "meeting", "type": "waitEvent", "source": "calls.meetingEnded",
                 "timeoutMinutes": 5},
                {"id": "ended", "type": "stop", "label": "Ended"},
                {"id": "late", "type": "stop", "label": "Late"},
            ]),
            &json!([
                {"from": "start", "to": "meeting"},
                {"from": "meeting", "port": "out", "to": "ended"},
                {"from": "meeting", "port": "timeout", "to": "late"},
            ]),
        ),
    );
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let offset = Arc::new(AtomicU64::new(0));
    let clock: deckpilot_agent::Clock = {
        let offset = offset.clone();
        Arc::new(move || {
            std::time::SystemTime::now()
                + std::time::Duration::from_secs(offset.load(Ordering::SeqCst))
        })
    };
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), Some(clock)).await;
    let first = agent.start_workflow(workflow.id).await.unwrap().id;
    let waiting = paused(&agent, first).await;
    assert!(matches!(
        waiting.interactions[0].kind,
        InteractionKind::Event {
            due_at: Some(_),
            ..
        }
    ));
    agent.handle.host_event("calls.meetingEnded", "meeting-7");
    let record = agent.wait_finished(first).await;
    assert_eq!(
        record.summary.state,
        ExecutionState::Succeeded,
        "{record:#?}"
    );
    assert!(
        record.nodes.iter().any(|n| n.node.as_str() == "ended"
            && n.status == deckpilot_core::graph::NodeStatus::Succeeded)
    );

    let second = agent.start_workflow(workflow.id).await.unwrap().id;
    paused(&agent, second).await;
    offset.fetch_add(6 * 60, Ordering::SeqCst);
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    let record = loop {
        let record = agent.execution(second).await;
        if record.summary.state == ExecutionState::Succeeded {
            break record;
        }
        assert!(tokio::time::Instant::now() < deadline, "{record:#?}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(
        record.nodes.iter().any(|n| n.node.as_str() == "late"
            && n.status == deckpilot_core::graph::NodeStatus::Succeeded)
    );
    agent.shutdown().await;
}

/// The plugin-backed scenarios: project variables resolve only with the
/// Projects plugin, so these run the agent binary with it bundled
/// (`support/first_party.rs`).
#[cfg(feature = "plugins")]
mod with_projects {
    use super::*;
    use crate::first_party::{self, Env, PROJECTS};
    use deckpilot_plugin_bundled::BundleClass;

    /// The data directory of a fresh install with the Projects plugin,
    /// `profile` active in its first project, its definitions and module
    /// settings.
    pub(super) fn env(
        name: &str,
        profile: &Profile,
        modules: &[(ModuleId, ActionParameters)],
    ) -> Env {
        let env = Env::new(
            name,
            PROJECTS,
            BundleClass::Default,
            Some((profile, Some(profile.projects[0].id))),
            None,
        );
        let store = support::open_store(&env.paths, &env.key);
        store
            .save_project_variable_definitions(vec![
                ProjectVariableDefinition::environment(),
                ProjectVariableDefinition::new(key("jira_base_url"), ProjectVariableType::String),
                ProjectVariableDefinition::new(key("command"), ProjectVariableType::Argv),
            ])
            .unwrap();
        store.save_profile(profile).unwrap();
        for (id, config) in modules {
            store
                .set_module_state(
                    id,
                    &deckpilot_core::ModuleSettings {
                        enabled: true,
                        config: config.clone(),
                    },
                )
                .unwrap();
        }
        env
    }

    /// The agent with the Projects plugin enabled.
    pub(super) async fn started(env: &Env) -> first_party::Agent {
        let agent = env.start().await;
        let summary = agent.seeded().await;
        if summary.state != deckpilot_ipc::plugins::PluginState::Enabled {
            agent.enable().await;
        }
        agent
    }

    /// What the configuration app asks (the interaction requests are
    /// desktop-only).
    pub(super) async fn desk(env: &Env, request: Request) -> Response {
        AgentClient::connect(&env.paths, ClientKind::Desktop)
            .await
            .unwrap()
            .request(request)
            .await
            .unwrap()
    }

    pub(super) async fn pending(env: &Env) -> Vec<PendingRun> {
        match desk(env, Request::ListPendingInteractions).await {
            Response::PendingInteractions { runs } => runs,
            other => panic!("unexpected {other:?}"),
        }
    }

    pub(super) async fn paused(
        agent: &first_party::Agent,
        env: &Env,
        execution: ExecutionId,
    ) -> PendingRun {
        let record = agent.finished(execution).await;
        assert_eq!(
            record.summary.state,
            ExecutionState::Waiting,
            "{record:#?}\n{}",
            agent.log()
        );
        pending(env)
            .await
            .into_iter()
            .find(|r| r.execution == execution)
            .expect("the paused run is listed")
    }

    pub(super) async fn answer(env: &Env, execution: ExecutionId, node: &str, answer: Answer) {
        let response = desk(
            env,
            Request::AnswerInteraction {
                execution,
                node: n(node),
                answer,
            },
        )
        .await;
        assert_eq!(response, Response::PendingRun { run: None });
    }

    pub(super) async fn start(
        agent: &first_party::Agent,
        workflow: deckpilot_core::WorkflowId,
    ) -> ExecutionId {
        match agent.ok(Request::StartWorkflow { workflow }).await {
            Response::ExecutionStarted { execution } => execution.id,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Scenario A: the After Meeting example end to end. Its program asks
    /// for consent the first time and is audited without arguments; the
    /// task is chosen after an agent restart; the JIRA link comes from the
    /// project variable.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_meeting_end_to_end() {
        let dir = TempDir::new("deckpilot-idw-after-meeting-tool");
        let (tool, log) = fixture(&dir);
        let mut profile = projects_profile(None);
        let workflow = shows_link(after_meeting(&tool));
        profile.workflows.push(workflow.clone());
        // Commands may run; the tool is not allowed yet. It was once a
        // shell that received values of variables, and lost that when it
        // was removed from the allowed executables (0.19.1, L1): the stale
        // entry below stands for a write that kept it.
        let mut settings = command_settings(true, &[]);
        settings[1].1 = settings[1].1.clone().with(
            "variableShellAllowList",
            ParameterValue::Text(tool.to_string_lossy().into_owned()),
        );
        let env = env("deckpilot-idw-after-meeting", &profile, &settings);
        let agent = started(&env).await;
        let run = start(&agent, workflow.id).await;

        // The first time, the program asks for consent (never its arguments).
        let waiting = paused(&agent, &env, run).await;
        assert_eq!(waiting.revision, Some(1));
        let InteractionKind::Consent { executable, .. } = &waiting.interactions[0].kind else {
            panic!("consent first: {waiting:#?}")
        };
        assert_eq!(Path::new(executable), tool);
        assert!(calls(&log).is_empty(), "nothing ran before consent");
        answer(&env, run, "list_tasks", Answer::Consent { allow: true }).await;

        // It ran once; the choice offers exactly the three tasks.
        let waiting = paused(&agent, &env, run).await;
        assert_eq!(calls(&log), ["tasks list"]);
        let InteractionKind::DynamicChoice { options, .. } = &waiting.interactions[0].kind else {
            panic!("the task choice: {waiting:#?}")
        };
        let values: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
        assert_eq!(values, ["BP-1255", "BP-1256", "BP-1257"]);
        // The consent is stored in the allow-list, and audited without
        // arguments.
        let audited = audit(&env.paths);
        assert!(
            audited.contains("\"origin\":\"workflowCommand\""),
            "{audited}"
        );
        assert!(audited.contains(&*tool.to_string_lossy()), "{audited}");
        assert!(!audited.contains("tasks list"), "{audited}");

        // The agent restarts before the answer; the run waits on.
        agent.stop().await;
        let stored = support::open_store(&env.paths, &env.key)
            .module_states()
            .unwrap();
        let list = stored[&ModuleId::new("terminal").unwrap()]
            .config
            .text("executableAllowList")
            .unwrap()
            .to_owned();
        assert!(list.contains(&*tool.to_string_lossy()), "{list}");
        // Allowing it again through the run's consent never restores its
        // permission to receive values of variables.
        assert_eq!(
            stored[&ModuleId::new("terminal").unwrap()]
                .config
                .get("variableShellAllowList"),
            None
        );
        let agent = started(&env).await;
        paused(&agent, &env, run).await;
        answer(&env, run, "task", choice("BP-1256")).await;
        let waiting = paused(&agent, &env, run).await;
        assert_eq!(waiting.interactions[0].node.as_str(), "minutes");
        answer(&env, run, "minutes", Answer::Number { value: 30 }).await;
        let waiting = paused(&agent, &env, run).await;
        assert_eq!(
            shown_link(&waiting),
            "https://jira.example.test/browse/BP-1256"
        );
        answer(&env, run, "open", Answer::Confirm).await;
        let record = agent.finished(run).await;
        assert_eq!(
            record.summary.state,
            ExecutionState::Succeeded,
            "{record:#?}"
        );
        // History never holds the tool's output.
        let history = serde_json::to_string(&record).unwrap();
        assert!(!history.contains("Fix login"), "{history}");
        assert_eq!(calls(&log).len(), 1, "the tool ran once");
        agent.stop().await;
    }

    /// Scenario D: options, ticks and answers survive restarts, and the
    /// run continues with the project data it started with.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)] // One scenario across two restarts.
    async fn paused_decision_run_survives_agent_restart() {
        let mut profile = projects_profile(None);
        let workflow = shows_link(v2(
            "Tasks",
            graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "paste", "type": "question", "prompt": "Paste the task list",
                     "answer": {"type": "text"}},
                    {"id": "task", "type": "dynamicChoice", "prompt": "Which task?",
                     "source": {"type": "output", "reference": {"node": "paste", "output": "answer"}},
                     "format": {"type": "json", "items": "/tasks"},
                     "map": {"value": "/key", "label": "/summary"}},
                    {"id": "after", "type": "checklist", "items": [
                        {"key": "worklog", "label": "Update worklog"},
                        {"key": "summary", "label": "Send summary"}],
                     "completion": {"type": "allRequired"}, "autoContinue": true},
                    {"id": "url", "type": "buildUrl",
                     "base": {"type": "template", "template": "{{ projects.current.jira_base_url }}"},
                     "path": [{"type": "template", "template": "browse"},
                              {"type": "output", "reference": {"node": "task", "output": "value"}}]},
                    {"id": "done", "type": "stop"},
                ]),
                &json!([
                    {"from": "start", "to": "paste"}, {"from": "paste", "to": "task"},
                    {"from": "task", "to": "after"}, {"from": "after", "to": "url"},
                    {"from": "url", "to": "done"},
                ]),
            ),
        ));
        profile.workflows.push(workflow.clone());
        let env = env("deckpilot-idw-restart", &profile, &[]);
        let agent = started(&env).await;
        let run = start(&agent, workflow.id).await;
        paused(&agent, &env, run).await;
        let tasks = r#"{"tasks":[{"key":"BP-1255","summary":"Fix login"},{"key":"BP-1256","summary":"Export report"},{"key":"BP-1257","summary":"Update docs"}]}"#;
        answer(
            &env,
            run,
            "paste",
            Answer::Text {
                value: tasks.into(),
            },
        )
        .await;
        let before = paused(&agent, &env, run).await;
        agent.stop().await;

        // The project's base URL changes while the run waits.
        let store = support::open_store(&env.paths, &env.key);
        let mut stored = store.load_profile(profile.id).unwrap().unwrap();
        stored.projects[0].variables.insert(
            key("jira_base_url"),
            VariableValue::String("https://changed.example.test".into()),
        );
        store.save_profile(&stored).unwrap();
        drop(store);
        let agent = started(&env).await;
        let after = paused(&agent, &env, run).await;
        assert_eq!(
            after.interactions, before.interactions,
            "the options survive"
        );
        answer(&env, run, "task", choice("BP-1256")).await;
        paused(&agent, &env, run).await;
        let ticked = desk(
            &env,
            Request::SetChecklistItem {
                execution: run,
                node: n("after"),
                item: "worklog".into(),
                checked: true,
            },
        )
        .await;
        assert!(matches!(ticked, Response::PendingRun { run: Some(_) }));
        agent.stop().await;
        let agent = started(&env).await;
        let waiting = paused(&agent, &env, run).await;
        let InteractionKind::Checklist { items, .. } = &waiting.interactions[0].kind else {
            panic!("{waiting:#?}")
        };
        assert!(
            items.iter().any(|i| i.key == "worklog" && i.checked),
            "the tick survives"
        );
        desk(
            &env,
            Request::SetChecklistItem {
                execution: run,
                node: n("after"),
                item: "summary".into(),
                checked: true,
            },
        )
        .await;
        let waiting = paused(&agent, &env, run).await;
        assert_eq!(
            shown_link(&waiting),
            "https://jira.example.test/browse/BP-1256",
            "the captured base URL"
        );
        answer(&env, run, "open", Answer::Confirm).await;
        let record = agent.finished(run).await;
        assert_eq!(
            record.summary.state,
            ExecutionState::Succeeded,
            "{record:#?}"
        );
        agent.stop().await;
    }

    /// Scenario E: a run paused in FRG keeps FRG's command; a run started
    /// meanwhile in PLG runs PLG's.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn frg_run_keeps_captured_context_while_plg_run_starts() {
        let dir = TempDir::new("deckpilot-idw-frg-plg-tool");
        let (tool, log) = fixture(&dir);
        let mut profile = projects_profile(Some(&tool));
        let workflow = v2(
            "Start the project",
            graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "go", "type": "question", "prompt": "Start?", "answer": {"type": "confirm"}},
                    {"id": "run", "type": "command",
                     "command": {"type": "variable", "reference": "projects.current.command"}},
                    {"id": "done", "type": "stop"},
                ]),
                &json!([
                    {"from": "start", "to": "go"}, {"from": "go", "to": "run"},
                    {"from": "run", "to": "done"},
                ]),
            ),
        );
        profile.workflows.push(workflow.clone());
        let env = env(
            "deckpilot-idw-frg-plg",
            &profile,
            &command_settings(true, &[&tool]),
        );
        let agent = started(&env).await;
        let frg = start(&agent, workflow.id).await;
        paused(&agent, &env, frg).await;

        // PLG becomes active and FRG's command changes meanwhile.
        agent
            .ok(Request::SelectProject {
                project: profile.projects[1].id,
            })
            .await;
        let store = support::open_store(&env.paths, &env.key);
        let mut stored = store.load_profile(profile.id).unwrap().unwrap();
        stored.projects[0].variables.insert(
            key("command"),
            VariableValue::Argv(vec![tool.to_string_lossy().into_owned(), "changed".into()]),
        );
        store.save_profile(&stored).unwrap();
        drop(store);
        agent.ok(Request::ReloadConfiguration).await;
        let plg = start(&agent, workflow.id).await;
        paused(&agent, &env, plg).await;
        answer(&env, plg, "go", Answer::Confirm).await;
        assert_eq!(
            agent.finished(plg).await.summary.state,
            ExecutionState::Succeeded
        );
        assert_eq!(calls(&log), ["start --plg"]);
        answer(&env, frg, "go", Answer::Confirm).await;
        assert_eq!(
            agent.finished(frg).await.summary.state,
            ExecutionState::Succeeded
        );
        assert_eq!(calls(&log), ["start --plg", "start --frg"]);
        agent.stop().await;
    }
}

fn planning_workflow(options: &[(&str, &str)]) -> Workflow {
    let options: Vec<_> = options
        .iter()
        .map(|(key, label)| json!({"key": key, "label": label}))
        .collect();
    graph_workflow(
        "Meeting kind",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "kind", "type": "question", "prompt": "Which meeting?",
                 "answer": {"type": "choice", "options": options}},
                {"id": "done", "type": "stop"},
            ]),
            &json!([{"from": "start", "to": "kind"}, {"from": "kind", "to": "done"}]),
        ),
    )
}

async fn revisions(
    agent: &TestAgent,
    workflow: deckpilot_core::WorkflowId,
) -> Vec<WorkflowRevisionInfo> {
    match agent
        .request(Request::ListWorkflowRevisions { workflow })
        .await
        .unwrap()
    {
        Response::WorkflowRevisions { revisions } => revisions,
        other => panic!("unexpected {other:?}"),
    }
}

/// Scenario C.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_revision_for_new_runs_old_run_continues() {
    let dir = TempDir::new("deckpilot-idw-revisions");
    let mut profile = Profile::new("Work");
    let workflow = planning_workflow(&[("scrum", "Scrum"), ("hr", "HR")]);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;

    let first = agent.start_workflow(workflow.id).await.unwrap();
    assert_eq!(first.revision, Some(1));
    paused(&agent, first.id).await;

    // Revision 2 adds Planning: kept as a draft, then published.
    let mut edited = workflow.clone();
    edited.graph =
        planning_workflow(&[("scrum", "Scrum"), ("hr", "HR"), ("planning", "Planning")]).graph;
    agent
        .request(Request::SaveWorkflowDraft {
            workflow: Box::new(edited),
            note: Some("adds Planning".into()),
        })
        .await
        .unwrap();
    let listed = revisions(&agent, workflow.id).await;
    assert_eq!(listed[0].state, RevisionState::Draft);
    assert!(listed[1].head && listed[1].revision == 1);
    assert_eq!(listed[1].paused_runs, 1);
    agent
        .request(Request::PublishWorkflowDraft {
            workflow: workflow.id,
            note: None,
        })
        .await
        .unwrap();

    // A second run by hand (decision 2) starts on revision 2 and offers
    // Planning; the first keeps revision 1.
    let second = agent.start_workflow(workflow.id).await.unwrap();
    assert_eq!(second.revision, Some(2));
    let waiting = paused(&agent, second.id).await;
    let offered = serde_json::to_string(&waiting.interactions[0]).unwrap();
    assert!(offered.contains("Planning"), "{offered}");
    let old = paused(&agent, first.id).await;
    assert!(old.definition_changed);
    assert_eq!(old.revision, Some(1));
    assert!(
        !serde_json::to_string(&old.interactions[0])
            .unwrap()
            .contains("Planning")
    );
    answer(&agent, first.id, "kind", choice("scrum")).await;
    let record = agent.wait_finished(first.id).await;
    assert_eq!(record.summary.state, ExecutionState::Succeeded);
    assert_eq!(record.summary.revision, Some(1));
    answer(&agent, second.id, "kind", choice("planning")).await;
    assert_eq!(
        agent.wait_finished(second.id).await.summary.revision,
        Some(2)
    );

    // Rolling back publishes revision 3, a copy of revision 1.
    agent
        .request(Request::RestoreWorkflowRevision {
            workflow: workflow.id,
            revision: 1,
        })
        .await
        .unwrap();
    let listed = revisions(&agent, workflow.id).await;
    assert_eq!(listed[0].revision, 3);
    assert!(listed[0].head);
    assert_eq!(listed[0].definition_version, listed[2].definition_version);
    let third = agent.start_workflow(workflow.id).await.unwrap();
    assert_eq!(third.revision, Some(3));
    let waiting = paused(&agent, third.id).await;
    assert!(
        !serde_json::to_string(&waiting.interactions[0])
            .unwrap()
            .contains("Planning")
    );
    agent.shutdown().await;
}

fn command_workflow(name: &str, command: &str, then_ask: bool) -> Workflow {
    let mut nodes = vec![
        json!({"id": "start", "type": "trigger"}),
        json!({"id": "run", "type": "command", "label": "Run the tool",
               "command": {"type": "template", "template": command}, "timeoutSeconds": 30}),
        json!({"id": "done", "type": "stop"}),
    ];
    let mut edges = vec![json!({"from": "start", "to": "run"})];
    if then_ask {
        nodes.push(json!({"id": "ok", "type": "question", "prompt": "Done?",
                          "answer": {"type": "confirm"}}));
        edges.push(json!({"from": "run", "to": "ok"}));
        edges.push(json!({"from": "ok", "to": "done"}));
    } else {
        edges.push(json!({"from": "run", "to": "done"}));
    }
    v2(name, graph(&json!(nodes), &json!(edges)))
}

/// Scenario D (side effects): the run stopped while the command ran; after
/// the restart it never runs again by itself — the user retries or marks
/// it done.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_flight_command_is_not_rerun_after_crash() {
    use deckpilot_storage::waiting_runs::RunPhase;
    let dir = TempDir::new("deckpilot-idw-in-flight");
    let (tool, log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let workflow = command_workflow("Slow", &format!("{}\nslow\n3", tool.display()), true);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[&tool]));
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    // The checkpoint with the command running is stored before it starts.
    let store = agent.store();
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    let checkpoint = loop {
        if let Some(row) = store.waiting_run(run).unwrap()
            && row.phase == RunPhase::Running
            && !row.snapshot.in_flight.is_empty()
        {
            break row;
        }
        assert!(tokio::time::Instant::now() < deadline, "no checkpoint");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    let record = agent.execution(run).await;
    agent.shutdown().await;
    // What a crash leaves behind: the checkpoint and a running record.
    store.save_waiting_run(&checkpoint).unwrap();
    let mut crashed = record;
    crashed.summary.state = ExecutionState::Running;
    store.save_execution(&crashed).unwrap();
    let ran = calls(&log).len();

    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    let waiting = paused(&agent, run).await;
    assert!(
        matches!(
            waiting.interactions[0].kind,
            InteractionKind::Interrupted { .. }
        ),
        "{waiting:#?}"
    );
    assert_eq!(waiting.interactions[0].node.as_str(), "run");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(calls(&log).len(), ran, "not run again by itself");
    // Retry is an explicit choice: it runs once more.
    answer(&agent, run, "run", Answer::Retry).await;
    let waiting = paused(&agent, run).await;
    assert_eq!(waiting.interactions[0].node.as_str(), "ok");
    assert_eq!(calls(&log).len(), ran + 1);
    answer(&agent, run, "ok", Answer::Confirm).await;
    assert_eq!(
        agent.wait_finished(run).await.summary.state,
        ExecutionState::Succeeded
    );
    agent.shutdown().await;
}

/// The error code of node `node` in the run's record.
fn error_code(record: &deckpilot_core::ExecutionRecord, node: &str) -> Option<String> {
    record
        .nodes
        .iter()
        .find(|n| n.node.as_str() == node)
        .and_then(|n| n.error.as_ref())
        .map(|e| e.code.clone())
}

/// Scenario F: a program not on the allow-list asks once; the audit has
/// the executable, never the arguments; history never the output.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_not_allow_listed_asks_consent_and_audits_without_args() {
    let dir = TempDir::new("deckpilot-idw-consent");
    let (tool, log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let workflow = command_workflow(
        "Secret args",
        &format!("{}\nsecret-arg-4711", tool.display()),
        false,
    );
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let waiting = paused(&agent, run).await;
    let shown = serde_json::to_string(&waiting).unwrap();
    assert!(
        shown.contains("consent") && !shown.contains("secret-arg-4711"),
        "{shown}"
    );
    answer(&agent, run, "run", Answer::Consent { allow: true }).await;
    let record = agent.wait_finished(run).await;
    assert_eq!(
        record.summary.state,
        ExecutionState::Succeeded,
        "{record:#?}"
    );
    assert_eq!(calls(&log), ["secret-arg-4711"]);
    let history = serde_json::to_string(&record).unwrap();
    assert!(!history.contains("started secret-arg-4711"), "{history}");
    let audited = audit(&paths);
    assert!(audited.contains("workflowCommand"), "{audited}");
    assert!(!audited.contains("secret-arg-4711"), "{audited}");
    // Allowed now: the next run does not ask.
    let again = agent.start_workflow(workflow.id).await.unwrap().id;
    assert_eq!(
        agent.wait_finished(again).await.summary.state,
        ExecutionState::Succeeded
    );
    agent.shutdown().await;
}

/// Scenario F: a program that acts as another user never runs and is
/// never offered for consent.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_denied_class_never_offers_consent() {
    let dir = TempDir::new("deckpilot-idw-denied");
    let mut profile = Profile::new("Work");
    let workflow = command_workflow("Escalate", "su\n-c\ntrue", false);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    // Refused before anything runs: the graph names it (a program from a
    // variable is refused by the runner, `command-denied-class`).
    let refused = agent.start_workflow(workflow.id).await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("never runs from a workflow"),
        "{refused:?}"
    );
    assert!(pending(&agent).await.is_empty(), "no consent offered");
    assert_eq!(agent.runs(workflow.id).await.len(), 0);
    agent.shutdown().await;
}

/// Scenario F: with *Allow running commands* off nothing runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_commands_off_refuses() {
    let dir = TempDir::new("deckpilot-idw-off");
    let mut profile = Profile::new("Work");
    let workflow = command_workflow("Off", "whatever\n--flag", false);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(false, &[]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let record = agent.wait_finished(run).await;
    assert_eq!(record.summary.state, ExecutionState::Failed);
    assert_eq!(
        error_code(&record, "run").as_deref(),
        Some("permission-commands-off")
    );
    agent.shutdown().await;
}

/// Scenario F: an invalid program, a timeout, oversized output, an
/// interpolated argument to a shell and a cancelled run.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_failures_are_bounded_and_never_run_a_shell() {
    let dir = TempDir::new("deckpilot-idw-failures");
    let (tool, _log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let missing = command_workflow("Missing", "/nonexistent/fixture-tool", false);
    let mut timeout = command_workflow("Timeout", &format!("{}\nslow\n5", tool.display()), false);
    if let Some(graph) = &mut timeout.graph {
        let node = graph
            .nodes
            .iter_mut()
            .find(|n| n.id.as_str() == "run")
            .unwrap();
        let mut value = serde_json::to_value(&*node).unwrap();
        value["timeoutSeconds"] = json!(1);
        *node = serde_json::from_value(value).unwrap();
    }
    let flood = v2(
        "Flood",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "run", "type": "command", "command": {"type": "template",
                 "template": format!("{}\nflood", tool.display())}},
                {"id": "ask", "type": "question", "prompt": "cut: {{ steps.run.output.truncated }}",
                 "answer": {"type": "confirm"}},
                {"id": "done", "type": "stop"},
            ]),
            &json!([{"from": "start", "to": "run"}, {"from": "run", "to": "ask"},
                    {"from": "ask", "to": "done"}]),
        ),
    );
    let shell = v2(
        "Shell",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "what", "type": "question", "prompt": "What?", "answer": {"type": "text"}},
                {"id": "run", "type": "command",
                 "command": {"type": "template", "template": "/bin/sh\n-c\n{{ steps.what.output.answer }}"}},
                {"id": "done", "type": "stop"},
            ]),
            &json!([{"from": "start", "to": "what"}, {"from": "what", "to": "run"},
                    {"from": "run", "to": "done"}]),
        ),
    );
    let slow = command_workflow("Slow", &format!("{}\nslow\n20", tool.display()), false);
    for w in [&missing, &timeout, &flood, &shell, &slow] {
        profile.workflows.push((*w).clone());
    }
    let sh = std::fs::canonicalize("/bin/sh").unwrap();
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[&tool, &sh]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;

    let run = agent.start_workflow(missing.id).await.unwrap().id;
    let record = agent.wait_finished(run).await;
    assert_eq!(
        error_code(&record, "run").as_deref(),
        Some("command-not-found")
    );

    let run = agent.start_workflow(timeout.id).await.unwrap().id;
    let record = agent.wait_finished(run).await;
    assert_eq!(
        error_code(&record, "run").as_deref(),
        Some("timeout"),
        "{record:#?}"
    );

    // More output than kept: cut, and the run goes on (history never
    // holds the output; a later node reads `truncated`).
    let run = agent.start_workflow(flood.id).await.unwrap().id;
    let waiting = paused(&agent, run).await;
    let InteractionKind::Question { prompt, .. } = &waiting.interactions[0].kind else {
        panic!("{waiting:#?}")
    };
    assert_eq!(prompt, "cut: true");
    agent
        .request(Request::CancelExecution { execution: run })
        .await
        .unwrap();

    // A shell never takes an answer as its argument: refused before
    // anything runs (`commands.rs` refuses it again for a program that
    // only a variable names).
    let refused = agent.start_workflow(shell.id).await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("cannot take values from variables"),
        "{refused:?}"
    );

    let run = agent.start_workflow(slow.id).await.unwrap().id;
    agent.wait_for_node(run, "run").await;
    let started = std::time::Instant::now();
    agent
        .request(Request::CancelExecution { execution: run })
        .await
        .unwrap();
    let record = agent.wait_finished(run).await;
    assert_eq!(
        record.summary.state,
        ExecutionState::Cancelled,
        "{record:#?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    agent.shutdown().await;
}

/// Scenario F: the transcript masks a sensitive answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcript_masks_sensitive() {
    let dir = TempDir::new("deckpilot-idw-transcript");
    let mut profile = Profile::new("Work");
    let workflow = graph_workflow(
        "Login",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "user", "type": "question", "prompt": "User?", "answer": {"type": "text"}},
                {"id": "secret", "type": "question", "prompt": "Token?",
                 "answer": {"type": "text", "sensitive": true}},
                {"id": "ok", "type": "question", "prompt": "Go?", "answer": {"type": "confirm"}},
                {"id": "done", "type": "stop"},
            ]),
            &json!([{"from": "start", "to": "user"}, {"from": "user", "to": "secret"},
                    {"from": "secret", "to": "ok"}, {"from": "ok", "to": "done"}]),
        ),
    );
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    paused(&agent, run).await;
    answer(
        &agent,
        run,
        "user",
        Answer::Text {
            value: "fixture-user".into(),
        },
    )
    .await;
    paused(&agent, run).await;
    answer(
        &agent,
        run,
        "secret",
        Answer::Text {
            value: "hunter2-fixture".into(),
        },
    )
    .await;
    paused(&agent, run).await;
    let Response::RunTranscript { entries } = agent
        .request(Request::GetRunTranscript { execution: run })
        .await
        .unwrap()
    else {
        panic!()
    };
    let by_node =
        |id: &str| -> &TranscriptEntry { entries.iter().find(|e| e.node.as_str() == id).unwrap() };
    assert_eq!(by_node("user").answer.as_deref(), Some("fixture-user"));
    assert!(by_node("secret").sensitive);
    assert_ne!(by_node("secret").answer.as_deref(), Some("hunter2-fixture"));
    assert!(!serde_json::to_string(&entries).unwrap().contains("hunter2"));
    assert_eq!(by_node("ok").answer, None);
    agent.shutdown().await;
}

/// Scenario F: the requests of protocol 26 are the configuration app's
/// only (a plugin or the command line gets `unauthorized`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactions_desktop_only() {
    let dir = TempDir::new("deckpilot-idw-desktop-only");
    let mut profile = Profile::new("Work");
    let workflow = planning_workflow(&[("scrum", "Scrum")]);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let mut other = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    for request in [
        Request::ListWorkflowRevisions {
            workflow: workflow.id,
        },
        Request::SetWorkflowEnabled {
            workflow: workflow.id,
            enabled: false,
        },
        Request::GetRunTranscript {
            execution: ExecutionId::new(),
        },
    ] {
        let refused = other.request(request).await.unwrap_err();
        assert!(
            format!("{refused:?}").contains(&format!("{:?}", ErrorCode::Unauthorized)),
            "{refused:?}"
        );
    }
    // The app may: a disabled workflow does not start.
    agent
        .request(Request::SetWorkflowEnabled {
            workflow: workflow.id,
            enabled: false,
        })
        .await
        .unwrap();
    let refused = agent.start_workflow(workflow.id).await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("workflowDisabled"),
        "{refused:?}"
    );
    agent.shutdown().await;
}

/// Scenario G: `system.run-command` keeps its own rule (decision 3): it
/// does not ask for consent and does not use the allow-list.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_run_command_action_unchanged() {
    use deckpilot_core::{
        MachineConfig, MachineResourceBinding, ResourceKey, ResourceKind, ResourceRef,
    };
    let dir = TempDir::new("deckpilot-idw-legacy");
    let (tool, log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let action = support::registry()
        .create_instance(
            "Run the tool",
            deckpilot_modules::system::actions::id(deckpilot_modules::system::actions::RUN_COMMAND),
            &ActionParameters::new()
                .with(
                    "program",
                    ParameterValue::Resource(ResourceRef::Fixed {
                        key: ResourceKey::new("tools.bonprix").unwrap(),
                    }),
                )
                .with("arguments", ParameterValue::Text("legacy".into())),
        )
        .unwrap();
    let workflow = graph_workflow(
        "Legacy",
        graph(
            &json!([{"id": "start", "type": "trigger"},
                    {"id": "cmd", "type": "action", "action": action.id}]),
            &json!([{"from": "start", "to": "cmd"}]),
        ),
    );
    profile.actions.push(action);
    profile.workflows.push(workflow.clone());
    // Commands allowed, nothing on the allow-list.
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[]));
    let store = support::open_store(&paths, &key_);
    let mut machine = MachineConfig::new(deckpilot_core::Os::current());
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("tools.bonprix").unwrap(),
        kind: ResourceKind::Other,
        value: tool.to_string_lossy().into_owned(),
    });
    store.save_machine_config(&machine).unwrap();
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let record = agent.wait_finished(run).await;
    assert_eq!(
        record.summary.state,
        ExecutionState::Succeeded,
        "{record:#?}"
    );
    assert_eq!(calls(&log), ["legacy"]);
    assert_eq!(pending(&agent).await, Vec::new());
    agent.shutdown().await;
}

/// Decision 8: a test run of the draft runs with the trigger `test`; it
/// never continues after a restart (its mocks belong to the editor that
/// started it): it ends as cancelled, with a note.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_runs_are_discarded_after_a_restart() {
    let dir = TempDir::new("deckpilot-idw-test-run");
    let mut profile = Profile::new("Work");
    let workflow = planning_workflow(&[("scrum", "Scrum")]);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    let mut draft = workflow.clone();
    draft.graph = planning_workflow(&[("scrum", "Scrum"), ("planning", "Planning")]).graph;
    agent
        .request(Request::SaveWorkflowDraft {
            workflow: Box::new(draft),
            note: None,
        })
        .await
        .unwrap();
    let Response::ExecutionStarted { execution } = agent
        .request(Request::StartWorkflowTest {
            test: Box::new(deckpilot_ipc::workflows::WorkflowTest {
                workflow: workflow.id,
                source: deckpilot_ipc::workflows::TestSource::Draft,
                inputs: std::collections::BTreeMap::new(),
                mode: deckpilot_core::graph::test_mode::TestMode::default(),
            }),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(execution.trigger, deckpilot_core::ExecutionTrigger::Test);
    assert!(execution.test);
    let waiting = paused(&agent, execution.id).await;
    assert!(waiting.test);
    assert!(
        serde_json::to_string(&waiting.interactions[0])
            .unwrap()
            .contains("Planning")
    );

    agent.shutdown().await;
    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    let record = agent.execution(execution.id).await;
    assert_eq!(
        record.summary.state,
        ExecutionState::Cancelled,
        "{record:#?}"
    );
    assert!(
        record.summary.message.contains("test run discarded"),
        "{record:#?}"
    );
    assert_eq!(pending(&agent).await, Vec::new());
    agent.shutdown().await;
}

async fn import_file(
    agent: &TestAgent,
    file: serde_json::Value,
    replace: Option<deckpilot_core::WorkflowId>,
) -> Result<Response, deckpilot_ipc::ClientError> {
    agent
        .request(Request::ImportWorkflowFile { file, replace })
        .await
}

/// One workflow as a file: exported without its program or arguments,
/// imported as a draft (of a new or the same workflow) whose triggers are
/// paused, never published or started; a newer format is refused with
/// what to do.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // Export, two imports, refusals, in one store.
async fn workflow_file_imports_as_a_draft_without_programs() {
    let dir = TempDir::new("deckpilot-idw-workflow-file");
    let mut profile = Profile::new("Work");
    let mut workflow = command_workflow("Tool", "/opt/fixture/tool\n--secret-arg-9", true);
    workflow.triggers = vec![
        serde_json::from_value(json!({"type": "event", "source": "calls.meetingEnded"})).unwrap(),
    ];
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;

    let Response::WorkflowFile { file } = agent
        .request(Request::ExportWorkflowFile {
            workflow: workflow.id,
            revision: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let text = file.to_string();
    assert!(
        !text.contains("/opt/fixture") && !text.contains("secret-arg"),
        "{text}"
    );
    assert_eq!(file["kind"], "deckpilot.workflow");
    assert_eq!(file["format"], 1);
    assert_eq!(
        file["requires"]["commandsToSet"],
        json!([format!("{}/run", workflow.id)])
    );

    // As a new workflow: new ids, a draft only, nothing in the profile,
    // nothing starts it.
    let Response::WorkflowImported { import: imported } =
        import_file(&agent, file.clone(), None).await.unwrap()
    else {
        panic!()
    };
    let new_id = imported.workflow;
    assert_ne!(new_id, workflow.id, "a new id");
    assert_eq!((imported.revision, imported.existing), (0, false));
    assert_eq!(imported.commands_to_set, [format!("{new_id}/run")]);
    let listed = revisions(&agent, new_id).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state, RevisionState::Draft);
    let stored = agent.store().load_profile(profile.id).unwrap().unwrap();
    assert!(stored.workflow(new_id).is_none(), "not published");
    agent.handle.host_event("calls.meetingEnded", "meeting-9");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(agent.runs(new_id).await.len(), 0);
    let draft = agent
        .store()
        .workflow_revision(profile.id, new_id, 0)
        .unwrap()
        .unwrap();
    assert!(draft.definition.triggers_paused);
    // Published by the user, it joins the profile with its triggers paused
    // and its command still to set.
    agent
        .request(Request::PublishWorkflowDraft {
            workflow: new_id,
            note: None,
        })
        .await
        .unwrap();
    let stored = agent.store().load_profile(profile.id).unwrap().unwrap();
    let published = stored.workflow(new_id).unwrap();
    assert!(published.triggers_paused);
    assert!(
        !serde_json::to_string(published)
            .unwrap()
            .contains("/opt/fixture")
    );

    // Into an existing workflow, asked for: its draft; the published head
    // does not change.
    let Response::WorkflowImported { import: imported } =
        import_file(&agent, file.clone(), Some(workflow.id))
            .await
            .unwrap()
    else {
        panic!()
    };
    assert_eq!((imported.workflow, imported.existing), (workflow.id, true));
    assert_eq!(
        agent
            .store()
            .head_revision(profile.id, workflow.id)
            .unwrap(),
        Some(1)
    );

    // A newer format, or not a workflow file: refused with what to do.
    let mut newer = file.clone();
    newer["format"] = json!(2);
    let refused = import_file(&agent, newer, None).await.unwrap_err();
    let shown = format!("{refused:?}");
    assert!(
        shown.contains("workflowFileFormat") && shown.contains("update DeckPilot"),
        "{shown}"
    );
    let refused = import_file(
        &agent,
        json!({"kind": "deckpilot.layout", "format": 1}),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        format!("{refused:?}").contains("workflowFileInvalid"),
        "{refused:?}"
    );

    // Only the configuration app.
    let mut other = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    let refused = other
        .request(Request::ImportWorkflowFile {
            file,
            replace: None,
        })
        .await
        .unwrap_err();
    assert!(
        format!("{refused:?}").contains("Unauthorized"),
        "{refused:?}"
    );
    agent.shutdown().await;
}

/// Issue #630: `exportWorkflowFile` writes neither a sensitive variable's
/// initial value nor a sensitive input's default; the file imports again
/// as a draft with those values unset.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflow_file_carries_no_sensitive_value() {
    use deckpilot_core::graph::{ValueKind, WorkflowInput, WorkflowVariable};
    let dir = TempDir::new("deckpilot-idw-workflow-file-secrets");
    let mut profile = Profile::new("Work");
    let mut workflow = command_workflow("Tool", "/opt/fixture/tool", true);
    workflow.variables.push(WorkflowVariable {
        initial: Some("s3cr3t-initial-value".into()),
        sensitive: true,
        ..WorkflowVariable::new("token", ValueKind::Text)
    });
    workflow.inputs.push(WorkflowInput {
        default: Some("s3cr3t-input-default".into()),
        sensitive: true,
        ..WorkflowInput::new("password", ValueKind::Text)
    });
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;

    let Response::WorkflowFile { file } = agent
        .request(Request::ExportWorkflowFile {
            workflow: workflow.id,
            revision: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let bytes = serde_json::to_vec(&file).unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains("s3cr3t"),
        "{file}"
    );

    let Response::WorkflowImported { import: imported } =
        import_file(&agent, file, None).await.unwrap()
    else {
        panic!()
    };
    let draft = agent
        .store()
        .workflow_revision(profile.id, imported.workflow, 0)
        .unwrap()
        .unwrap()
        .definition;
    let token = draft.variables.iter().find(|v| v.key == "token").unwrap();
    assert!(token.sensitive && token.initial.is_none());
    let password = draft.inputs.iter().find(|i| i.key == "password").unwrap();
    assert!(password.sensitive && password.default.is_none());
    agent.shutdown().await;
}

/// Scenario D with a real crash (L7): the agent process is killed (no
/// shutdown) while the command runs; the next agent finds the checkpoint,
/// asks about the interrupted command and never runs it again by itself.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_flight_command_survives_a_killed_agent() {
    use deckpilot_storage::waiting_runs::RunPhase;
    let dir = TempDir::new("deckpilot-idw-killed");
    let (tool, log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let workflow = command_workflow("Slow", &format!("{}\nslow\n3", tool.display()), true);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[&tool]));
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_deckpilot-agent"))
        .args(["--headless", "--no-usb", "--disable-plugins"])
        .env("DECKPILOT_DATA_DIR", &paths.data_dir)
        .env_remove("DECKPILOT_TEST_AGENT_ARGS")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the agent starts");
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    let mut client = loop {
        match AgentClient::connect(&paths, ClientKind::Desktop).await {
            Ok(client) => break client,
            Err(_) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(error) => panic!("{error}"),
        }
    };
    client
        .request(Request::Unlock {
            key: deckpilot_ipc::KeyMaterial::new(key_.to_hex()),
        })
        .await
        .unwrap();
    let Response::ExecutionStarted { execution } = client
        .request(Request::StartWorkflow {
            workflow: workflow.id,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let store = support::open_store(&paths, &key_);
    loop {
        if store
            .waiting_run(execution.id)
            .unwrap()
            .is_some_and(|row| row.phase == RunPhase::Running && !row.snapshot.in_flight.is_empty())
            && !calls(&log).is_empty()
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no checkpoint");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    drop(store);
    // Killed: no shutdown, nothing cleaned up.
    child.kill().unwrap();
    child.wait().unwrap();
    let ran = calls(&log).len();

    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let waiting = paused(&agent, execution.id).await;
    assert!(
        matches!(
            waiting.interactions[0].kind,
            InteractionKind::Interrupted { .. }
        ),
        "{waiting:#?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(calls(&log).len(), ran, "not run again by itself");
    answer(&agent, execution.id, "run", Answer::MarkDone).await;
    let waiting = paused(&agent, execution.id).await;
    assert_eq!(waiting.interactions[0].node.as_str(), "ok");
    assert_eq!(calls(&log).len(), ran);
    agent.shutdown().await;
}

/// L5: a Wait for Event with `match` continues only on an occurrence whose
/// fields match.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_for_event_continues_only_on_a_matching_event() {
    let dir = TempDir::new("deckpilot-idw-event-match");
    let mut profile = Profile::new("Work");
    let workflow = v2(
        "Wait for the review",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "meeting", "type": "waitEvent", "source": "calls.meetingEnded",
                 "match": {"title": "Review"}},
                {"id": "done", "type": "stop"},
            ]),
            &json!([{"from": "start", "to": "meeting"}, {"from": "meeting", "to": "done"}]),
        ),
    );
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    paused(&agent, run).await;
    let field =
        |title: &str| std::collections::BTreeMap::from([("title".to_owned(), title.to_owned())]);
    agent.handle.host_event("calls.meetingEnded", "m-1");
    agent
        .handle
        .host_event_with("calls.meetingEnded", "m-2", field("Planning"));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        agent.execution(run).await.summary.state,
        ExecutionState::Waiting,
        "no match: it waits on"
    );
    agent
        .handle
        .host_event_with("calls.meetingEnded", "m-3", field("Review"));
    assert_eq!(
        agent.wait_finished(run).await.summary.state,
        ExecutionState::Succeeded
    );
    agent.shutdown().await;
}

/// Enabled belongs to the workflow (L3 review M2): publishing a draft or
/// restoring a revision never enables a disabled workflow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disabled_workflow_stays_disabled_across_publish_and_restore() {
    let dir = TempDir::new("deckpilot-idw-enabled");
    let mut profile = Profile::new("Work");
    let workflow = planning_workflow(&[("scrum", "Scrum")]);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    agent
        .request(Request::SetWorkflowEnabled {
            workflow: workflow.id,
            enabled: false,
        })
        .await
        .unwrap();
    let mut draft = workflow.clone();
    draft.graph = planning_workflow(&[("scrum", "Scrum"), ("hr", "HR")]).graph;
    agent
        .request(Request::SaveWorkflowDraft {
            workflow: Box::new(draft),
            note: None,
        })
        .await
        .unwrap();
    agent
        .request(Request::PublishWorkflowDraft {
            workflow: workflow.id,
            note: None,
        })
        .await
        .unwrap();
    let enabled = || {
        agent
            .store()
            .load_profile(profile.id)
            .unwrap()
            .unwrap()
            .workflow(workflow.id)
            .unwrap()
            .enabled
    };
    assert!(!enabled());
    agent
        .request(Request::RestoreWorkflowRevision {
            workflow: workflow.id,
            revision: 1,
        })
        .await
        .unwrap();
    assert!(!enabled());
    let refused = agent.start_workflow(workflow.id).await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("workflowDisabled"),
        "{refused:?}"
    );
    agent.shutdown().await;
}

/// Module settings for Interactive Terminal: sessions allowed and the
/// allow-list (commands stay off: the session gate is `allowSessions`).
fn session_settings(allowed: &[&Path]) -> Vec<(ModuleId, ActionParameters)> {
    let list = allowed
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    vec![(
        ModuleId::new("terminal").unwrap(),
        ActionParameters::new()
            .with("allowSessions", ParameterValue::Boolean(true))
            .with("executableAllowList", ParameterValue::Text(list)),
    )]
}

fn terminal_workflow(command: &str) -> Workflow {
    v2(
        "In a terminal",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "term", "type": "terminal",
                 "command": {"type": "template", "template": command}},
                {"id": "done", "type": "stop"},
            ]),
            &json!([{"from": "start", "to": "term"}, {"from": "term", "to": "done"}]),
        ),
    )
}

/// Interactive Terminal: the session starts, the run waits for it (the
/// app sees which session), only DeckPilot answers its end, and the run
/// continues when the program exits.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_terminal_waits_for_its_session() {
    let dir = TempDir::new("deckpilot-idw-terminal");
    let (tool, log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let workflow = terminal_workflow(&format!("{}\nslow\n1", tool.display()));
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &session_settings(&[&tool]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let waiting = paused(&agent, run).await;
    let InteractionKind::TerminalSession { session, .. } = waiting.interactions[0].kind else {
        panic!("{waiting:#?}")
    };
    assert_eq!(waiting.terminal_session_id, Some(session));
    // The app never answers a session's end.
    let refused = agent
        .request(Request::AnswerInteraction {
            execution: run,
            node: n("term"),
            answer: Answer::SessionEnded { exit_code: 0 },
        })
        .await
        .unwrap_err();
    assert!(
        format!("{refused:?}").contains("only DeckPilot"),
        "{refused:?}"
    );
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    let record = loop {
        let record = agent.execution(run).await;
        if record.summary.state != ExecutionState::Waiting
            && record.summary.state != ExecutionState::Running
        {
            break record;
        }
        if tokio::time::Instant::now() > deadline {
            let sessions = agent.request(Request::ListTerminals).await.unwrap();
            panic!("still waiting: {sessions:#?} {:?}", calls(&log));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(
        record.summary.state,
        ExecutionState::Succeeded,
        "{record:#?}"
    );
    assert_eq!(calls(&log), ["slow 1"]);
    let audited = audit(&paths);
    assert!(
        audited.contains("workflowCommand") && audited.contains("\"node\":\"term\""),
        "{audited}"
    );
    agent.shutdown().await;
}

/// After a restart the session is gone: the run asks (retry or mark as
/// done) and never starts the session again by itself.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_terminal_session_asks_after_a_restart() {
    let dir = TempDir::new("deckpilot-idw-terminal-lost");
    let (tool, log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let workflow = terminal_workflow(&format!("{}\nslow\n30", tool.display()));
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &session_settings(&[&tool]));
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let waiting = paused(&agent, run).await;
    assert!(matches!(
        waiting.interactions[0].kind,
        InteractionKind::TerminalSession { .. }
    ));
    // The program started in its session.
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    while calls(&log).is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session did not start"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    agent.shutdown().await;
    let agent = TestAgent::start_unlocked(&paths, &key_, &mock, None).await;
    let waiting = paused(&agent, run).await;
    assert!(
        matches!(
            waiting.interactions[0].kind,
            InteractionKind::Interrupted { .. }
        ),
        "{waiting:#?}"
    );
    assert_eq!(waiting.terminal_session_id, None);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(calls(&log).len(), 1, "not started again by itself");
    answer(&agent, run, "term", Answer::MarkDone).await;
    assert_eq!(
        agent.wait_finished(run).await.summary.state,
        ExecutionState::Succeeded
    );
    agent.shutdown().await;
}

/// With sessions off, an Interactive Terminal is refused (no consent).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_terminal_refused_while_sessions_are_off() {
    let dir = TempDir::new("deckpilot-idw-terminal-off");
    let mut profile = Profile::new("Work");
    let workflow = terminal_workflow("whatever");
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let record = agent.wait_finished(run).await;
    assert_eq!(record.summary.state, ExecutionState::Failed);
    // On Windows sessions are off whatever the setting (`WINDOWS_SESSIONS`).
    let expected = if cfg!(windows) && !deckpilot_modules::terminal::WINDOWS_SESSIONS {
        "terminal-unsupported"
    } else {
        "terminal-sessions-off"
    };
    assert_eq!(error_code(&record, "term").as_deref(), Some(expected));
    agent.shutdown().await;
}

/// A checklist past its deadline continues through `overdue` with the
/// ticks so far.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overdue_checklist_continues_through_overdue() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = TempDir::new("deckpilot-idw-overdue");
    let mut profile = Profile::new("Work");
    let workflow = v2(
        "After the meeting",
        graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "list", "type": "checklist", "items": [
                    {"key": "worklog", "label": "Update worklog"}],
                 "completion": {"type": "allRequired"}, "autoContinue": true,
                 "deadlineMinutes": 5},
                {"id": "done", "type": "stop", "label": "Done"},
                {"id": "late", "type": "stop", "label": "Late"},
            ]),
            &json!([
                {"from": "start", "to": "list"},
                {"from": "list", "port": "out", "to": "done"},
                {"from": "list", "port": "overdue", "to": "late"},
            ]),
        ),
    );
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &[]);
    let offset = Arc::new(AtomicU64::new(0));
    let clock: deckpilot_agent::Clock = {
        let offset = offset.clone();
        Arc::new(move || {
            std::time::SystemTime::now()
                + std::time::Duration::from_secs(offset.load(Ordering::SeqCst))
        })
    };
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), Some(clock)).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let waiting = paused(&agent, run).await;
    assert!(matches!(
        waiting.interactions[0].kind,
        InteractionKind::Checklist {
            due_at: Some(_),
            ..
        }
    ));
    offset.fetch_add(6 * 60, Ordering::SeqCst);
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    let record = loop {
        let record = agent.execution(run).await;
        if record.summary.state == ExecutionState::Succeeded {
            break record;
        }
        assert!(tokio::time::Instant::now() < deadline, "{record:#?}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(
        record.nodes.iter().any(|n| n.node.as_str() == "late"
            && n.status == deckpilot_core::graph::NodeStatus::Succeeded)
    );
    agent.shutdown().await;
}

/// D-L2: a session stopped or closed by the user while the run waits for
/// it: the run asks at once (retry or mark as done) instead of waiting on.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_stopped_by_the_user_makes_the_run_ask() {
    let dir = TempDir::new("deckpilot-idw-terminal-stopped");
    let (tool, log) = fixture(&dir);
    let mut profile = Profile::new("Work");
    let workflow = terminal_workflow(&format!("{}\nslow\n30", tool.display()));
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &session_settings(&[&tool]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    let run = agent.start_workflow(workflow.id).await.unwrap().id;
    let waiting = paused(&agent, run).await;
    let session = waiting.terminal_session_id.unwrap();
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    while calls(&log).is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session did not start"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    agent
        .request(Request::TerminateTerminal { session })
        .await
        .unwrap();
    let asked = loop {
        let runs = pending(&agent).await;
        let run = runs.into_iter().find(|r| r.execution == run).unwrap();
        if matches!(
            run.interactions[0].kind,
            InteractionKind::Interrupted { .. }
        ) {
            break run;
        }
        assert!(tokio::time::Instant::now() < deadline, "{run:#?}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(asked.terminal_session_id, None);
    answer(&agent, run, "term", Answer::MarkDone).await;
    assert_eq!(
        agent.wait_finished(run).await.summary.state,
        ExecutionState::Succeeded
    );
    agent.shutdown().await;
}

/// No program of a workflow command outlives the agent: stopping it stops
/// the command and everything it started — also descendants that ignore
/// `SIGTERM` and one whose parent already exited — and waits until they
/// are gone (#591).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_command_outlives_the_agent() {
    let dir = TempDir::new("deckpilot-idw-no-orphans");
    let (tool, log) = fixture(&dir);
    let pids = tool.with_file_name("descendants.pid");
    let mut profile = Profile::new("Work");
    let workflow = command_workflow("Slow", &format!("{}\nstubborn\n30", tool.display()), false);
    profile.workflows.push(workflow.clone());
    let (paths, key_) = support::data_dir(&dir, &profile, &command_settings(true, &[&tool]));
    let agent = TestAgent::start_unlocked(&paths, &key_, &MockBackend::new(), None).await;
    agent.start_workflow(workflow.id).await.unwrap();
    let deadline = tokio::time::Instant::now() + support::TIMEOUT;
    let descendants = loop {
        let listed: Vec<String> = calls(&pids);
        if !calls(&log).is_empty() && listed.len() >= 3 {
            break listed;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the command did not start: {listed:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    agent.shutdown().await;
    let running = std::process::Command::new("pgrep")
        .args(["-f", &tool.to_string_lossy()])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&running.stdout).trim(),
        "",
        "the command's program outlived the agent"
    );
    // A killed descendant may be a zombie for a moment, until its new
    // parent reaps it; it runs nothing any more.
    let alive = |pid: &String| {
        let out = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        !state.is_empty() && !state.starts_with('Z')
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while descendants.iter().any(alive) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let left: Vec<&String> = descendants.iter().filter(|p| alive(p)).collect();
    assert!(left.is_empty(), "descendants {left:?} outlived the agent");
}
