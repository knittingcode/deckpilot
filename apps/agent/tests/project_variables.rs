//! Project variables in the agent (`docs/variables.md` §2.9), through the
//! real agent with the released Projects plugin enabled (project variables
//! follow its availability). The owner's scenario is the fixture, never
//! production data: `command` defaults to `bonprix status`, FRG overrides
//! it with `bonprix start --frg`, PLG with `bonprix start --plg`, Shared
//! inherits. No program is started: these tests read values (previews,
//! `general.log` messages); running a command is the terminal's (lane V2).
//!
//! The owner's acceptance criteria, by test:
//!
//! * 1–6 `the_example_command_per_project_and_how_overrides_behave`: FRG,
//!   PLG and Shared resolve their own command (an `argv` value, which fills
//!   a one-argument-per-line parameter); a new default reaches Shared only;
//!   removing FRG's override restores the default; FRG's explicit empty
//!   string stays a value;
//! * 6–7 `workflows_read_the_active_project_and_a_switch_affects_the_next_run`;
//! * 8 `a_running_run_keeps_what_it_started_with`;
//! * 9 `a_paused_run_keeps_its_values_across_an_agent_restart`;
//! * 10 `unknown_and_invalid_references_fail_safely`.
//!
//! A run paused by an older version (snapshot 1) still continues:
//! `a_version_1_snapshot_resumes_with_today_s_values`.
//!
//! Criterion 12 (existing Projects data survives the migration) is
//! `existing_projects_data_survives_the_upgrade_to_19` in
//! `deckpilot-storage`; 11 (the terminal) is lane V2's.
#![cfg(feature = "plugins")]

#[path = "support/first_party.rs"]
mod first_party;
mod support;

use deckpilot_core::graph::{Answer, NodeId, NodeStatus};
use deckpilot_core::variables::project_variables::{
    ProjectVariableDefinition, ProjectVariableKey, ProjectVariableType,
};
use deckpilot_core::variables::{
    MissingReason, PreviewItem, ProjectSource, ReferenceStatus, ResolutionContext, VariableValue,
};
use deckpilot_core::{
    ExecutionRecord, ExecutionState, ParameterKind, ParameterValue, Profile, Project, ProjectId,
    ProjectKey,
};
use deckpilot_ipc::{Request, Response};
use deckpilot_plugin_bundled::BundleClass;
use deckpilot_storage::ConfigStore;
use first_party::{Agent, Env, PROJECTS};
use serde_json::json;

fn key(text: &str) -> ProjectVariableKey {
    ProjectVariableKey::new(text).unwrap()
}

fn argv(items: &[&str]) -> VariableValue {
    VariableValue::Argv(items.iter().map(|i| (*i).to_owned()).collect())
}

fn text(value: &str) -> VariableValue {
    VariableValue::String(value.into())
}

fn definitions() -> Vec<ProjectVariableDefinition> {
    let mut command = ProjectVariableDefinition::new(key("command"), ProjectVariableType::Argv);
    command.label = "Command".into();
    command.default = Some(argv(&["bonprix", "status"]));
    command.required = true;
    let mut suffix = ProjectVariableDefinition::new(key("suffix"), ProjectVariableType::String);
    suffix.default = Some(text("--all"));
    let mut token = ProjectVariableDefinition::new(key("token"), ProjectVariableType::SecretRef);
    token.required = true;
    vec![
        ProjectVariableDefinition::environment(),
        command,
        suffix,
        token,
    ]
}

/// PLG, FRG and Shared (fixture only), FRG active.
fn scenario() -> Profile {
    let mut profile = Profile::new("Work");
    for (code, command, environment) in [
        ("PLG", Some(argv(&["bonprix", "start", "--plg"])), "plg"),
        ("FRG", Some(argv(&["bonprix", "start", "--frg"])), "frg"),
        ("Shared", None, "shared"),
    ] {
        let mut project = Project::new(ProjectKey::new(code).unwrap(), code);
        if let Some(command) = command {
            project.variables.insert(key("command"), command);
        }
        project
            .variables
            .insert(key("environment"), text(environment));
        profile.projects.push(project);
    }
    profile.projects[1]
        .variables
        .insert(key("suffix"), text(""));
    profile
}

struct Fixture {
    env: Env,
    profile: Profile,
}

impl Fixture {
    fn project(&self, code: &str) -> ProjectId {
        self.profile
            .projects
            .iter()
            .find(|p| p.key.as_str() == code)
            .unwrap()
            .id
    }

    /// Changes the stored configuration as the app does, then makes the
    /// running agent read it.
    async fn change(&self, agent: &Agent, edit: impl FnOnce(&deckpilot_storage::SqliteStore)) {
        let store = support::open_store(&self.env.paths, &self.env.key);
        edit(&store);
        drop(store);
        agent.ok(Request::ReloadConfiguration).await;
    }
}

fn fixture(name: &str, mut profile: Profile) -> Fixture {
    let env = Env::new(name, PROJECTS, BundleClass::Default, None, None);
    let store = support::open_store(&env.paths, &env.key);
    store
        .save_project_variable_definitions(definitions())
        .unwrap();
    profile.default_project = Some(profile.projects[1].id);
    store.save_profile(&profile).unwrap();
    store.set_active_profile(Some(profile.id)).unwrap();
    store
        .set_active_project(profile.id, Some(profile.projects[1].id))
        .unwrap();
    drop(store);
    Fixture { env, profile }
}

async fn started(f: &Fixture) -> Agent {
    let agent = f.env.start().await;
    agent.seeded().await;
    agent.enable().await;
    agent
}

/// What `references` resolve to in `project`, for a parameter of
/// `expected` kind (or for display).
async fn preview(
    agent: &Agent,
    profile: &Profile,
    project: ProjectId,
    references: &[&str],
    expected: Option<ParameterKind>,
) -> Vec<ReferenceStatus> {
    let items = references
        .iter()
        .map(|reference| PreviewItem {
            reference: (*reference).to_owned(),
            expected: expected.clone(),
        })
        .collect();
    let context =
        ResolutionContext::preview(profile.id).with_project(Some(project), ProjectSource::Explicit);
    match agent
        .ok(Request::PreviewReferences {
            context: Box::new(context),
            items,
        })
        .await
    {
        Response::ReferencePreviews { previews } => {
            previews.into_iter().map(|p| p.status).collect()
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn value(status: &ReferenceStatus) -> Option<VariableValue> {
    match status {
        ReferenceStatus::Resolved { value, .. } => Some(value.clone()),
        _ => None,
    }
}

fn lines() -> ParameterKind {
    serde_json::from_value(json!({"type": "lines"})).unwrap()
}

fn n(id: &str) -> NodeId {
    NodeId::new(id).unwrap()
}

fn message(record: &ExecutionRecord, node: &str) -> (NodeStatus, String, Option<String>) {
    let report = first_party::node(record, node);
    (
        report.status,
        report.message.clone(),
        report
            .error
            .as_ref()
            .map(|e| format!("{} {}", e.code, e.message)),
    )
}

async fn start(agent: &Agent, workflow: deckpilot_core::WorkflowId) -> deckpilot_core::ExecutionId {
    match agent.ok(Request::StartWorkflow { workflow }).await {
        Response::ExecutionStarted { execution } => execution.id,
        other => panic!("unexpected {other:?}"),
    }
}

/// A workflow `start → [first, left by `port`] → log` whose log node shows
/// the run's project's `environment` and `suffix`.
fn logging_workflow(
    profile: &mut Profile,
    name: &str,
    first: Option<(serde_json::Value, &str)>,
) -> deckpilot_core::WorkflowId {
    let log = first_party::instance(
        profile,
        "general",
        "log",
        &[(
            "message",
            ParameterValue::Template(
                "{{ projects.current.environment }}|{{ projects.current.suffix }}".into(),
            ),
        )],
    );
    let mut nodes = vec![json!({"id": "start", "type": "trigger"})];
    let mut edges = Vec::new();
    match first {
        Some((node, port)) => {
            nodes.push(node);
            edges.push(json!({"from": "start", "to": "first"}));
            edges.push(json!({"from": "first", "port": port, "to": "log"}));
        }
        None => edges.push(json!({"from": "start", "to": "log"})),
    }
    nodes.push(json!({"id": "log", "type": "action", "action": log}));
    let workflow = support::graph_workflow(
        name,
        support::graph(
            &serde_json::Value::Array(nodes),
            &serde_json::Value::Array(edges),
        ),
    );
    let id = workflow.id;
    profile.workflows.push(workflow);
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // Criteria 1–6 in order, one fixture.
async fn the_example_command_per_project_and_how_overrides_behave() {
    let f = fixture("project-variables-example", scenario());
    let agent = started(&f).await;
    let (plg, frg, shared) = (f.project("PLG"), f.project("FRG"), f.project("Shared"));
    let command = |project| {
        preview(
            &agent,
            &f.profile,
            project,
            &["projects.current.command"],
            Some(lines()),
        )
    };

    // 1–3: each project's own command, Shared the default; an argv value
    // fills a one-argument-per-line parameter.
    assert_eq!(
        value(&command(frg).await[0]),
        Some(argv(&["bonprix", "start", "--frg"]))
    );
    assert_eq!(
        value(&command(plg).await[0]),
        Some(argv(&["bonprix", "start", "--plg"]))
    );
    assert_eq!(
        value(&command(shared).await[0]),
        Some(argv(&["bonprix", "status"]))
    );
    // The long spelling is the same variable.
    let long = preview(
        &agent,
        &f.profile,
        frg,
        &["plugins.deckpilot.projects.current.command"],
        None,
    )
    .await;
    assert_eq!(value(&long[0]), Some(argv(&["bonprix", "start", "--frg"])));

    // 4: a new default reaches Shared only.
    f.change(&agent, |store| {
        let mut definitions = store.project_variable_definitions().unwrap();
        definitions[1].default = Some(argv(&["bonprix", "status", "--verbose"]));
        store
            .save_project_variable_definitions(definitions)
            .unwrap();
    })
    .await;
    assert_eq!(
        value(&command(frg).await[0]),
        Some(argv(&["bonprix", "start", "--frg"]))
    );
    assert_eq!(
        value(&command(plg).await[0]),
        Some(argv(&["bonprix", "start", "--plg"]))
    );
    assert_eq!(
        value(&command(shared).await[0]),
        Some(argv(&["bonprix", "status", "--verbose"]))
    );

    // 6: FRG's explicit empty suffix is a value; Shared inherits.
    let suffix = |project| {
        preview(
            &agent,
            &f.profile,
            project,
            &["projects.current.suffix"],
            None,
        )
    };
    assert_eq!(value(&suffix(frg).await[0]), Some(text("")));
    assert_eq!(value(&suffix(shared).await[0]), Some(text("--all")));

    // 5: removing FRG's override restores the default.
    f.change(&agent, |store| {
        let mut profile = store.load_profile(f.profile.id).unwrap().unwrap();
        profile.projects[1].variables.remove(&key("command"));
        store.save_profile(&profile).unwrap();
    })
    .await;
    assert_eq!(
        value(&command(frg).await[0]),
        Some(argv(&["bonprix", "status", "--verbose"]))
    );
    assert_eq!(
        value(&command(plg).await[0]),
        Some(argv(&["bonprix", "start", "--plg"]))
    );

    // The picker lists them under the short spelling.
    let Response::Variables { entries } = agent
        .ok(Request::ListVariables {
            context: Box::new(
                ResolutionContext::preview(f.profile.id)
                    .with_project(Some(frg), ProjectSource::Explicit),
            ),
            filter: Box::default(),
        })
        .await
    else {
        panic!("variables")
    };
    let listed: Vec<String> = entries
        .iter()
        .map(|e| e.reference.to_string())
        .filter(|r| r.starts_with("projects.current."))
        .collect();
    for expected in [
        "projects.current.environment",
        "projects.current.command",
        "projects.current.suffix",
    ] {
        assert!(
            listed.iter().any(|r| r == expected),
            "{expected}: {listed:?}"
        );
    }
    agent.stop().await;
}

/// Criteria 6 and 7: a workflow reads the active project's values; after a
/// switch, the next run reads the new project's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflows_read_the_active_project_and_a_switch_affects_the_next_run() {
    let mut profile = scenario();
    let workflow = logging_workflow(&mut profile, "Environment", None);
    let f = fixture("project-variables-switch", profile);
    let agent = started(&f).await;

    let run = agent.finished(start(&agent, workflow).await).await;
    assert_eq!(message(&run, "log").1, "frg|", "{run:#?}");

    agent
        .ok(Request::SelectProject {
            project: f.project("PLG"),
        })
        .await;
    let run = agent.finished(start(&agent, workflow).await).await;
    assert_eq!(message(&run, "log").1, "plg|--all", "{run:#?}");
    agent.stop().await;
}

/// Criterion 8: a run that is running when the project switches and its
/// values change keeps what it started with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_run_keeps_what_it_started_with() {
    let mut profile = scenario();
    let workflow = logging_workflow(
        &mut profile,
        "Slow",
        Some((json!({"id": "first", "type": "delay", "ms": 1500}), "out")),
    );
    let f = fixture("project-variables-running", profile);
    let agent = started(&f).await;

    let execution = start(&agent, workflow).await;
    agent
        .ok(Request::SelectProject {
            project: f.project("PLG"),
        })
        .await;
    f.change(&agent, |store| {
        let mut profile = store.load_profile(f.profile.id).unwrap().unwrap();
        profile.projects[1]
            .variables
            .insert(key("environment"), text("frg-edited"));
        profile.projects[1].variables.remove(&key("suffix"));
        store.save_profile(&profile).unwrap();
    })
    .await;
    let run = agent.finished(execution).await;
    assert_eq!(message(&run, "log").1, "frg|", "{run:#?}");
    // A new run sees today's values of the active project.
    let run = agent.finished(start(&agent, workflow).await).await;
    assert_eq!(message(&run, "log").1, "plg|--all");
    agent.stop().await;
}

/// Criterion 9: a run paused at a question keeps the values it started
/// with across a switch, an edit and an agent restart; the snapshot holds
/// them (version 2 and later), a secret reference only as its name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paused_run_keeps_its_values_across_an_agent_restart() {
    let mut profile = scenario();
    let workflow = logging_workflow(
        &mut profile,
        "Ask first",
        Some((
            json!({
                "id": "first", "type": "question", "label": "Go?",
                "prompt": "Go on?", "answer": {"type": "yesNo"},
            }),
            "true",
        )),
    );
    let f = fixture("project-variables-paused", profile);
    let agent = started(&f).await;
    let execution = start(&agent, workflow).await;
    let record = agent.finished(execution).await;
    assert_eq!(record.summary.state, ExecutionState::Waiting, "{record:#?}");

    agent
        .ok(Request::SelectProject {
            project: f.project("PLG"),
        })
        .await;
    f.change(&agent, |store| {
        let mut profile = store.load_profile(f.profile.id).unwrap().unwrap();
        profile.projects[1]
            .variables
            .insert(key("environment"), text("frg-edited"));
        store.save_profile(&profile).unwrap();
        let mut definitions = store.project_variable_definitions().unwrap();
        definitions[2].default = Some(text("--changed"));
        store
            .save_project_variable_definitions(definitions)
            .unwrap();
    })
    .await;
    agent.stop().await;

    // The stored snapshot (version 3, which keeps version 2's captured
    // context) holds FRG's values as they were.
    let store = support::open_store(&f.env.paths, &f.env.key);
    let waiting = store.waiting_run(execution).unwrap().unwrap();
    assert_eq!(
        waiting.snapshot.version,
        deckpilot_core::graph::interactive::SNAPSHOT_VERSION
    );
    assert!(waiting.snapshot.version >= 2);
    let captured = waiting.snapshot.captured.as_ref().expect("captured");
    assert_eq!(
        captured.projects[&f.project("FRG")].variables[&key("environment")],
        text("frg")
    );
    drop(store);

    let agent = f.env.start().await;
    agent
        .wait_state(deckpilot_ipc::plugins::PluginState::Enabled)
        .await;
    // Only the configuration app answers.
    agent.client().await;
    let mut app =
        deckpilot_ipc::AgentClient::connect(&f.env.paths, deckpilot_ipc::ClientKind::Desktop)
            .await
            .unwrap();
    app.request(Request::AnswerInteraction {
        execution,
        node: n("first"),
        answer: Answer::YesNo { value: true },
    })
    .await
    .unwrap();
    let run = agent.finished(execution).await;
    assert_eq!(message(&run, "log").1, "frg|", "{run:#?}\n{}", agent.log());
    // Today's values for a new run of the active project.
    let run = agent.finished(start(&agent, workflow).await).await;
    assert_eq!(run.summary.state, ExecutionState::Waiting);
    agent.stop().await;
}

/// A run paused by the previous release (snapshot version 2, with its
/// captured context and none of version 3's fields) continues under
/// version 3 with the values it captured.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_2_snapshot_resumes_under_version_3() {
    let mut profile = scenario();
    let workflow = logging_workflow(
        &mut profile,
        "Ask first",
        Some((
            json!({
                "id": "first", "type": "question", "label": "Go?",
                "prompt": "Go on?", "answer": {"type": "yesNo"},
            }),
            "true",
        )),
    );
    let f = fixture("project-variables-v2", profile);
    let agent = started(&f).await;
    let execution = start(&agent, workflow).await;
    assert_eq!(
        agent.finished(execution).await.summary.state,
        ExecutionState::Waiting
    );
    agent.stop().await;

    // As version 0.18 stored it: version 2, captured context, no
    // revision, business state, checkpoints, in-flight nodes or test.
    let store = support::open_store(&f.env.paths, &f.env.key);
    let mut waiting = store.waiting_run(execution).unwrap().unwrap();
    let mut json = serde_json::to_value(&waiting.snapshot).unwrap();
    json["version"] = json!(2);
    for field in [
        "revision",
        "businessState",
        "checkpoints",
        "inFlight",
        "test",
    ] {
        json.as_object_mut().unwrap().remove(field);
    }
    assert!(json.get("captured").is_some(), "{json:#}");
    waiting.snapshot = serde_json::from_value(json).unwrap();
    assert_eq!(waiting.snapshot.version, 2);
    store.save_waiting_run(&waiting).unwrap();
    // Today's FRG differs from when it paused.
    let mut today = store.load_profile(f.profile.id).unwrap().unwrap();
    today.projects[1]
        .variables
        .insert(key("environment"), text("frg-today"));
    store.save_profile(&today).unwrap();
    drop(store);

    let agent = f.env.start().await;
    agent
        .wait_state(deckpilot_ipc::plugins::PluginState::Enabled)
        .await;
    agent.client().await;
    let mut app =
        deckpilot_ipc::AgentClient::connect(&f.env.paths, deckpilot_ipc::ClientKind::Desktop)
            .await
            .unwrap();
    app.request(Request::AnswerInteraction {
        execution,
        node: n("first"),
        answer: Answer::YesNo { value: true },
    })
    .await
    .unwrap();
    let run = agent.finished(execution).await;
    // The captured values, not today's.
    assert_eq!(message(&run, "log").1, "frg|", "{run:#?}");
    agent.stop().await;
}

/// Criterion 10: unknown variables, required ones without a value, values
/// of the wrong type and values that look like references fail safely or
/// stay text; nothing resolves while the Projects plugin is off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_and_invalid_references_fail_safely() {
    let mut profile = scenario();
    profile.projects[2]
        .variables
        .insert(key("suffix"), text("{{ projects.current.command }}"));
    let unknown = first_party::instance(
        &mut profile,
        "general",
        "log",
        &[(
            "message",
            ParameterValue::Template("deploy {{ projects.current.nope }}".into()),
        )],
    );
    let as_text = first_party::instance(
        &mut profile,
        "general",
        "log",
        &[(
            "message",
            ParameterValue::Template("run {{ projects.current.command }}".into()),
        )],
    );
    let f = fixture("project-variables-unknown", profile);
    let agent = started(&f).await;
    let shared = f.project("Shared");

    let statuses = preview(
        &agent,
        &f.profile,
        shared,
        &[
            "projects.current.nope",
            "projects.current.token",
            "projects.current.suffix",
            "projects.current.command",
        ],
        Some(ParameterKind::Text {
            multiline: false,
            max_length: None,
        }),
    )
    .await;
    assert_eq!(
        statuses[0],
        ReferenceStatus::Missing {
            reason: MissingReason::UnknownVariable
        }
    );
    assert_eq!(
        statuses[1],
        ReferenceStatus::Missing {
            reason: MissingReason::RequiredWithoutValue
        }
    );
    // A value that looks like a reference is text, never expanded.
    assert_eq!(
        value(&statuses[2]),
        Some(text("{{ projects.current.command }}"))
    );
    // A program and its arguments never become text.
    assert!(
        matches!(statuses[3], ReferenceStatus::TypeMismatch { .. }),
        "{:?}",
        statuses[3]
    );

    for (action, code, says) in [
        (
            unknown,
            "reference-missing",
            "define it in Projects › Variables",
        ),
        (as_text, "reference-type", "argv"),
    ] {
        let outcome = agent.run_action(action).await;
        assert!(!outcome.ok, "{outcome:?}");
        assert_eq!(outcome.code.as_deref(), Some(code), "{outcome:?}");
        assert!(outcome.message.contains(says), "{outcome:?}");
    }

    // Off with the plugin: unavailable, never a stale value.
    agent.disable().await;
    let statuses = preview(
        &agent,
        &f.profile,
        shared,
        &["projects.current.command"],
        None,
    )
    .await;
    assert_eq!(
        statuses[0],
        ReferenceStatus::Unavailable {
            owner: "deckpilot.projects".into()
        }
    );
    agent.stop().await;
}

/// A run paused by an older version (snapshot version 1, no capture) still
/// continues after the upgrade, with the project variables as they are
/// when it continues.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_1_snapshot_resumes_with_today_s_values() {
    let mut profile = scenario();
    let workflow = logging_workflow(
        &mut profile,
        "Ask first",
        Some((
            json!({
                "id": "first", "type": "question", "label": "Go?",
                "prompt": "Go on?", "answer": {"type": "yesNo"},
            }),
            "true",
        )),
    );
    let f = fixture("project-variables-v1", profile);
    let agent = started(&f).await;
    let execution = start(&agent, workflow).await;
    assert_eq!(
        agent.finished(execution).await.summary.state,
        ExecutionState::Waiting
    );
    agent.stop().await;

    // As an older version stored it: version 1, nothing captured.
    let store = support::open_store(&f.env.paths, &f.env.key);
    let mut waiting = store.waiting_run(execution).unwrap().unwrap();
    let mut json = serde_json::to_value(&waiting.snapshot).unwrap();
    json["version"] = json!(1);
    json.as_object_mut().unwrap().remove("captured");
    waiting.snapshot = serde_json::from_value(json).unwrap();
    assert_eq!(waiting.snapshot.captured, None);
    store.save_waiting_run(&waiting).unwrap();
    // Today's FRG differs from when it paused.
    let mut today = store.load_profile(f.profile.id).unwrap().unwrap();
    today.projects[1]
        .variables
        .insert(key("environment"), text("frg-today"));
    store.save_profile(&today).unwrap();
    drop(store);

    let agent = f.env.start().await;
    agent
        .wait_state(deckpilot_ipc::plugins::PluginState::Enabled)
        .await;
    agent.client().await;
    let mut app =
        deckpilot_ipc::AgentClient::connect(&f.env.paths, deckpilot_ipc::ClientKind::Desktop)
            .await
            .unwrap();
    app.request(Request::AnswerInteraction {
        execution,
        node: n("first"),
        answer: Answer::YesNo { value: true },
    })
    .await
    .unwrap();
    let run = agent.finished(execution).await;
    assert_eq!(message(&run, "log").1, "frg-today|", "{run:#?}");
    agent.stop().await;
}
