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
    ImportMode, ImportOptions, PAYLOAD_VERSION, PAYLOAD_VERSION_WITH_PROJECT_VARIABLES,
    PAYLOAD_VERSION_WITHOUT_LIBRARY, plan,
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
    assert_eq!(exported(&store(decision, true).0).version, PAYLOAD_VERSION);
    assert_eq!(PAYLOAD_VERSION, 8);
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
    assert_eq!(payload.version, PAYLOAD_VERSION);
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
