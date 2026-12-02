//! Project variables in exports (`docs/variables.md`, "Project
//! variables"): definitions travel once, database-wide; each project's own
//! values travel with the project. `argv` defaults and values name a
//! program and are machine-local: never exported, dropped on import.
//! `secretRef` values travel as credential names only. Fixture data only.

use deckpilot_core::variables::VariableValue;
use deckpilot_core::variables::project_variables::{
    ProjectVariableDefinition, ProjectVariableKey, ProjectVariableType,
};
use deckpilot_core::{CredentialId, Os, Profile, Project, ProjectKey};
use deckpilot_device::ModelCatalog;
use deckpilot_portability::import::{ConflictResolution, validate};
use deckpilot_portability::payload::{self, ExportOptions, Payload};
use deckpilot_portability::{
    ImportMode, ImportOptions, PAYLOAD_VERSION_WITH_PROJECT_VARIABLES, plan,
};
use deckpilot_storage::crypto::{KdfParams, Password};
use deckpilot_storage::{ConfigStore, SqliteStore};

const OPTIONS: ExportOptions = ExportOptions {
    module_settings: false,
    app_settings: false,
};

fn modules() -> deckpilot_core::ModuleRegistry {
    deckpilot_modules::builtin(Os::Linux)
}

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
    command.default = Some(argv(&["bonprix", "status"]));
    let mut suffix = ProjectVariableDefinition::new(key("suffix"), ProjectVariableType::String);
    suffix.default = Some(text("--all"));
    let token = ProjectVariableDefinition::new(key("token"), ProjectVariableType::SecretRef);
    vec![
        ProjectVariableDefinition::environment(),
        command,
        suffix,
        token,
    ]
}

/// PLG/FRG/Shared with their own values (fixture only).
fn store() -> (SqliteStore, Profile) {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .save_project_variable_definitions(definitions())
        .unwrap();
    let mut profile = Profile::new("Work");
    for (code, command, environment) in [
        ("PLG", Some(argv(&["bonprix", "start", "--plg"])), "plg"),
        ("FRG", Some(argv(&["bonprix", "start", "--frg"])), "frg"),
        ("Shared", None, ""),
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
    profile.projects[1].variables.insert(
        key("token"),
        VariableValue::SecretRef(CredentialId::new("frg.deploy").unwrap()),
    );
    store.save_profile(&profile).unwrap();
    (store, profile)
}

fn exported(store: &SqliteStore) -> (Payload, serde_json::Value) {
    let password = Password::new("test-export-project-variables-0001".to_owned());
    let payload = payload::export(store, &modules(), None, OPTIONS, 1, "test").unwrap();
    let bytes = payload::seal(&payload, &password, KdfParams::for_tests()).unwrap();
    let opened = payload::open(&bytes, &password).unwrap();
    let json = serde_json::to_value(&opened).unwrap();
    (opened, json)
}

fn import_into(
    store: &SqliteStore,
    payload: &Payload,
) -> deckpilot_portability::import::ImportSummary {
    validate(payload, &ModelCatalog::builtin()).unwrap();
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
    let (changes, summary) = plan(payload, &options, store, &modules()).unwrap();
    store.apply_changes(&changes).unwrap();
    summary
}

#[test]
fn definitions_and_values_round_trip_without_programs() {
    let (store, profile) = store();
    let (payload, json) = exported(&store);
    assert_eq!(payload.version, PAYLOAD_VERSION_WITH_PROJECT_VARIABLES);
    assert_eq!(payload.version, 7);
    let text_json = json.to_string();
    // No program anywhere: neither the argv default nor a project's argv.
    for program in ["bonprix", "--frg", "--plg"] {
        assert!(!text_json.contains(program), "{program} was exported");
    }
    let exported_definitions = &json["projectVariables"];
    assert_eq!(exported_definitions.as_array().unwrap().len(), 4);
    assert!(exported_definitions[1].get("default").is_none());
    // Definitions are not repeated in every profile.
    assert!(json["profiles"][0].get("projectVariables").is_none());
    let frg = &json["profiles"][0]["projects"][1]["variables"];
    assert_eq!(
        frg["suffix"],
        serde_json::json!({"type": "string", "value": ""})
    );
    assert_eq!(
        frg["token"],
        serde_json::json!({"type": "secretRef", "value": "frg.deploy"})
    );

    let target = SqliteStore::open_in_memory().unwrap();
    let summary = import_into(&target, &payload);
    assert_eq!(summary.project_variables, ["command", "suffix", "token"]);
    let mut expected_definitions = definitions();
    expected_definitions[1].default = None;
    assert_eq!(
        target.project_variable_definitions().unwrap(),
        expected_definitions
    );
    let imported = target.load_profile(profile.id).unwrap().unwrap();
    for (index, project) in imported.projects.iter().enumerate() {
        let mut expected = profile.projects[index].variables.clone();
        expected.remove(&key("command"));
        assert_eq!(project.variables, expected, "{}", project.key);
    }
}

#[test]
fn an_export_without_project_variables_keeps_its_version() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut profile = Profile::new("Work");
    profile
        .projects
        .push(Project::new(ProjectKey::new("PLG").unwrap(), "PLG"));
    store.save_profile(&profile).unwrap();
    let (payload, json) = exported(&store);
    assert!(payload.version < 7, "{}", payload.version);
    assert!(json.get("projectVariables").is_none());
    // An older export (no project variables) still imports.
    let target = SqliteStore::open_in_memory().unwrap();
    import_into(&target, &payload);
    assert_eq!(
        target.project_variable_definitions().unwrap(),
        [ProjectVariableDefinition::environment()]
    );
}

/// A crafted file that carries programs (argv defaults and values) never
/// brings them in; a local definition is never replaced, and values that
/// do not fit it are skipped and reported.
#[test]
fn an_import_never_brings_programs_or_replaces_local_definitions() {
    let (store, profile) = store();
    let (mut payload, _) = exported(&store);
    payload.project_variables[1].default = Some(argv(&["/bin/sh", "-c", "evil"]));
    payload.profiles[0].projects[0]
        .variables
        .insert(key("command"), argv(&["/bin/sh", "-c", "evil"]));
    payload.profiles[0].project_variables = definitions();

    let target = SqliteStore::open_in_memory().unwrap();
    // Locally, `suffix` is an integer: the local definition wins.
    let mut local = vec![ProjectVariableDefinition::environment()];
    local.push(ProjectVariableDefinition::new(
        key("suffix"),
        ProjectVariableType::Integer,
    ));
    target.save_project_variable_definitions(local).unwrap();
    let summary = import_into(&target, &payload);
    assert_eq!(summary.project_variables, ["command", "token"]);
    let stored = target.project_variable_definitions().unwrap();
    assert_eq!(stored[1].value_type, ProjectVariableType::Integer);
    let command = stored.iter().find(|d| d.key.as_str() == "command").unwrap();
    assert_eq!(command.default, None);
    let imported = target.load_profile(profile.id).unwrap().unwrap();
    assert!(!imported.projects[0].variables.contains_key(&key("command")));
    assert!(!imported.projects[1].variables.contains_key(&key("suffix")));
    assert!(
        summary
            .skipped_values
            .iter()
            .any(|s| s.contains("FRG") && s.contains("suffix")),
        "{:?}",
        summary.skipped_values
    );
    assert_eq!(imported.project_variables, []);
}

#[test]
fn invalid_or_duplicate_definitions_refuse_the_file() {
    let (store, _) = store();
    let (payload, _) = exported(&store);
    let mut twice = payload.clone();
    twice
        .project_variables
        .push(twice.project_variables[2].clone());
    assert!(validate(&twice, &ModelCatalog::builtin()).is_err());
    let mut reserved = payload;
    reserved.project_variables[2].key = key("repository");
    assert!(validate(&reserved, &ModelCatalog::builtin()).is_err());
}
