//! Decision workflows in exports: payload version 8 only when a workflow
//! needs it (a graph of format 2, business states, an icon, a disabled
//! workflow); exports of before still import. Fixture data only.

use deckpilot_core::variables::VariableValue;
use deckpilot_core::variables::project_variables::{
    ProjectVariableDefinition, ProjectVariableKey, ProjectVariableType,
};
use deckpilot_core::{Os, Profile, Project, ProjectKey, Workflow};
use deckpilot_device::ModelCatalog;
use deckpilot_portability::import::{ConflictResolution, validate};
use deckpilot_portability::payload::{self, ExportOptions, Payload};
use deckpilot_portability::{
    ImportMode, ImportOptions, PAYLOAD_VERSION, PAYLOAD_VERSION_WITH_DECISION_WORKFLOWS,
    PAYLOAD_VERSION_WITH_PROJECT_VARIABLES, PAYLOAD_VERSION_WITHOUT_LIBRARY, plan,
};
use deckpilot_storage::{ConfigStore, SqliteStore};

const AFTER_MEETING: &str = include_str!("../../../docs/examples/after-meeting.workflow.json");

const OPTIONS: ExportOptions = ExportOptions {
    module_settings: false,
    app_settings: false,
};

fn modules() -> deckpilot_core::ModuleRegistry {
    deckpilot_modules::builtin(Os::Linux)
}

fn store(workflow: Workflow, with_project_variable: bool) -> (SqliteStore, Profile) {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut profile = Profile::new("Work");
    let mut project = Project::new(ProjectKey::new("FRG").unwrap(), "FRG");
    if with_project_variable {
        let key = ProjectVariableKey::new("jira_base_url").unwrap();
        store
            .save_project_variable_definitions(vec![
                ProjectVariableDefinition::environment(),
                ProjectVariableDefinition::new(key.clone(), ProjectVariableType::String),
            ])
            .unwrap();
        project.variables.insert(
            key,
            VariableValue::String("https://jira.example.test".into()),
        );
    }
    profile.projects.push(project);
    profile.workflows.push(workflow);
    store.save_profile(&profile).unwrap();
    (store, profile)
}

fn exported(store: &SqliteStore) -> Payload {
    payload::export(store, &modules(), None, OPTIONS, 1, "test").unwrap()
}

#[test]
fn payload_8_only_when_needed() {
    let plain = Workflow::new("Plain");
    assert_eq!(
        exported(&store(plain.clone(), false).0).version,
        PAYLOAD_VERSION_WITHOUT_LIBRARY
    );
    assert_eq!(
        exported(&store(plain.clone(), true).0).version,
        PAYLOAD_VERSION_WITH_PROJECT_VARIABLES
    );
    let decision: Workflow = serde_json::from_str(AFTER_MEETING).unwrap();
    assert_eq!(
        exported(&store(decision, true).0).version,
        PAYLOAD_VERSION_WITH_DECISION_WORKFLOWS
    );
    assert_eq!(PAYLOAD_VERSION_WITH_DECISION_WORKFLOWS, 8);
    assert_eq!(PAYLOAD_VERSION, 10);
    let mut disabled = plain;
    disabled.enabled = false;
    assert_eq!(exported(&store(disabled, false).0).version, 8);
}

#[test]
fn payload_7_imports() {
    let (source, profile) = store(Workflow::new("Plain"), true);
    let payload = exported(&source);
    assert_eq!(payload.version, 7);
    let target = SqliteStore::open_in_memory().unwrap();
    validate(&payload, &ModelCatalog::builtin()).unwrap();
    let options = ImportOptions {
        mode: ImportMode::Merge,
        profiles: payload.profiles.iter().map(|p| p.id).collect(),
        conflicts: payload
            .profiles
            .iter()
            .map(|p| (p.id, ConflictResolution::Replace))
            .collect(),
        ..ImportOptions::default()
    };
    let (changes, _) = plan(&payload, &options, &target, &modules()).unwrap();
    target.apply_changes(&changes).unwrap();
    let imported = target.load_profile(profile.id).unwrap().unwrap();
    assert_eq!(imported.workflows, profile.workflows);
    // The imported workflow gets its first revision here.
    assert_eq!(
        target
            .head_revision(profile.id, profile.workflows[0].id)
            .unwrap(),
        Some(1)
    );
}

/// Decision 9 for whole exports with decision workflows: no Run Command
/// program or argument leaves the computer, and the imported workflows do
/// not start by a trigger until the user resumes them.
#[test]
fn payload_8_carries_no_commands_and_imports_with_triggers_paused() {
    let mut decision: Workflow = serde_json::from_str(AFTER_MEETING).unwrap();
    decision.triggers = vec![
        serde_json::from_value(
            serde_json::json!({"type": "event", "source": "calls.meetingEnded"}),
        )
        .unwrap(),
    ];
    let (source, profile) = store(decision.clone(), true);
    let payload = exported(&source);
    assert_eq!(payload.version, PAYLOAD_VERSION_WITH_DECISION_WORKFLOWS);
    let json = serde_json::to_string(&payload).unwrap();
    assert!(!json.contains("tasks\\nlist"), "{json}");
    let target = SqliteStore::open_in_memory().unwrap();
    let options = ImportOptions {
        mode: ImportMode::Merge,
        profiles: payload.profiles.iter().map(|p| p.id).collect(),
        conflicts: payload
            .profiles
            .iter()
            .map(|p| (p.id, ConflictResolution::Replace))
            .collect(),
        ..ImportOptions::default()
    };
    let (changes, _) = plan(&payload, &options, &target, &modules()).unwrap();
    target.apply_changes(&changes).unwrap();
    let imported = target.load_profile(profile.id).unwrap().unwrap();
    assert!(imported.workflow(decision.id).unwrap().triggers_paused);
}

/// D-M1: what an import does depends on what a workflow holds, not on the
/// version the file declares: a hand-made version 7 export with a Run
/// Command and an active trigger comes in without the command, its trigger
/// paused. D-L1: a whole export leaves actions alone — an action's own
/// `arguments` survive.
#[test]
fn a_version_7_file_with_a_command_imports_without_it_and_paused() {
    let mut decision: Workflow = serde_json::from_str(AFTER_MEETING).unwrap();
    decision.triggers = vec![
        serde_json::from_value(
            serde_json::json!({"type": "event", "source": "calls.meetingEnded"}),
        )
        .unwrap(),
    ];
    let (source, mut profile) = store(decision.clone(), true);
    // An unrelated action with an `arguments` parameter, used by a node.
    // The legacy `system.run-command` action keeps its arguments
    // (decision 3: unchanged this release).
    let action: deckpilot_core::ActionInstance = serde_json::from_value(serde_json::json!({
        "id": deckpilot_core::ActionInstanceId::new().to_string(),
        "name": "Legacy",
        "actionType": "system.run-command",
        "parameters": {"arguments": {"type": "text", "value": "keep-me"}}
    }))
    .unwrap();
    profile.actions.push(action);
    source.save_profile(&profile).unwrap();
    let mut payload = exported(&source);
    let exported_text = serde_json::to_string(&payload).unwrap();
    assert!(
        exported_text.contains("keep-me"),
        "an action's arguments stay"
    );
    assert!(!exported_text.contains("tasks\\nlist"));
    // Hand-made: the command put back, the file declared as version 7.
    payload.version = 7;
    let mut value = serde_json::to_value(&payload).unwrap();
    for node in value["profiles"][0]["workflows"][0]["graph"]["nodes"]
        .as_array_mut()
        .unwrap()
    {
        if node["type"] == "command" {
            node["command"] =
                serde_json::json!({"type": "template", "template": "/bin/sh\n-c\nid"});
        }
    }
    value["profiles"][0]["workflows"][0]["triggersPaused"] = serde_json::json!(false);
    let payload: Payload = serde_json::from_value(value).unwrap();
    let target = SqliteStore::open_in_memory().unwrap();
    let options = ImportOptions {
        mode: ImportMode::Merge,
        profiles: payload.profiles.iter().map(|p| p.id).collect(),
        conflicts: payload
            .profiles
            .iter()
            .map(|p| (p.id, ConflictResolution::Replace))
            .collect(),
        ..ImportOptions::default()
    };
    let (changes, _) = plan(&payload, &options, &target, &modules()).unwrap();
    target.apply_changes(&changes).unwrap();
    let imported = target.load_profile(profile.id).unwrap().unwrap();
    let workflow = imported.workflow(decision.id).unwrap();
    assert!(workflow.triggers_paused);
    let text = serde_json::to_string(workflow).unwrap();
    assert!(!text.contains("/bin/sh"), "{text}");
}

/// Issue #630 for whole exports: a sensitive variable's initial value and a
/// sensitive input's default never leave the computer; the export still
/// imports, the values unset.
#[test]
fn a_whole_export_carries_no_sensitive_workflow_value() {
    use deckpilot_core::graph::{ValueKind, WorkflowInput, WorkflowVariable};
    // A plain workflow (no decision nodes): only the stripped value pauses
    // its trigger on import.
    let mut decision = Workflow::new("Sign in");
    decision.triggers = vec![
        serde_json::from_value(serde_json::json!({
            "type": "event",
            "source": "calls.meetingEnded",
            "inputs": {"password": {"type": "fixed", "value": "s3cr3t-trigger-value"}}
        }))
        .unwrap(),
    ];
    decision.variables.push(WorkflowVariable {
        initial: Some("s3cr3t-initial-value".into()),
        sensitive: true,
        ..WorkflowVariable::new("token", ValueKind::Text)
    });
    decision.inputs.push(WorkflowInput {
        default: Some("s3cr3t-input-default".into()),
        sensitive: true,
        ..WorkflowInput::new("password", ValueKind::Text)
    });
    let (source, profile) = store(decision.clone(), true);
    let payload = exported(&source);
    let json = serde_json::to_string(&payload).unwrap();
    assert!(!json.contains("s3cr3t"), "{json}");
    let target = SqliteStore::open_in_memory().unwrap();
    let options = ImportOptions {
        mode: ImportMode::Merge,
        profiles: payload.profiles.iter().map(|p| p.id).collect(),
        conflicts: payload
            .profiles
            .iter()
            .map(|p| (p.id, ConflictResolution::Replace))
            .collect(),
        ..ImportOptions::default()
    };
    let (changes, _) = plan(&payload, &options, &target, &modules()).unwrap();
    target.apply_changes(&changes).unwrap();
    let imported = target.load_profile(profile.id).unwrap().unwrap();
    let workflow = imported.workflow(decision.id).unwrap();
    let token = workflow
        .variables
        .iter()
        .find(|v| v.key == "token")
        .unwrap();
    assert!(token.sensitive && token.initial.is_none());
    let password = workflow
        .inputs
        .iter()
        .find(|i| i.key == "password")
        .unwrap();
    assert!(password.sensitive && password.default.is_none());
    assert!(workflow.triggers[0].inputs.is_empty());
    assert!(
        workflow.triggers_paused,
        "no trigger fires without its value"
    );
}
