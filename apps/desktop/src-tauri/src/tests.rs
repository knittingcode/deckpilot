//! Exercises the commands through Tauri's mock IPC runtime, using the same
//! argument names and JSON shapes as the frontend (`src/lib/api.ts`).

use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use deckpilot_agent::{Agent, AgentOptions, InstanceLock};
use deckpilot_device::{mock::MockBackend, models};
use deckpilot_ipc::AgentPaths;

use crate::state::AppState;
use deckpilot_keystore::MemoryKeyStore;
use deckpilot_presence::{Method, PresenceCheck, Scripted, Unavailable};
use std::sync::Arc;

/// Origin the bundled frontend is served from. Requests from any other origin
/// are treated as remote and rejected by Tauri's access control.
const APP_ORIGIN: &str = if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};

/// Password of the test databases. Not used anywhere else.
const PASSWORD: &str = "test password 1";

struct Harness {
    window: WebviewWindow<tauri::test::MockRuntime>,
    paths: AgentPaths,
}

impl Harness {
    fn new() -> Self {
        Self::new_on(Self::temp_paths())
    }

    /// A password-protected configuration in `paths`.
    fn new_on(paths: AgentPaths) -> Self {
        let harness = Self::without_setup(paths);
        // First start: the user sets a password, which creates the
        // encrypted database.
        harness.ok(
            "setup_password",
            json!({ "input": { "password": PASSWORD, "confirmation": PASSWORD } }),
        );
        harness
    }

    fn temp_paths() -> AgentPaths {
        let data_dir = std::env::temp_dir().join(format!(
            "deckpilot-desktop-test-{}",
            deckpilot_core::ProfileId::new()
        ));
        AgentPaths::in_dir(data_dir)
    }

    /// The app started on `paths` without any user interaction. The
    /// computer offers no system authentication.
    fn without_setup(paths: AgentPaths) -> Self {
        Self::with_presence(paths, Arc::new(Unavailable))
    }

    /// As `without_setup`, with a scripted Touch ID (never the real one).
    fn with_presence(paths: AgentPaths, presence: Arc<dyn PresenceCheck>) -> Self {
        let app = mock_builder()
            .manage(AppState::with_presence(paths.clone(), presence).expect("open state"))
            .manage(crate::updates::UpdateManager::default())
            .manage(crate::commands::portability::PendingImport::default())
            .manage(crate::commands::diagnostics::PendingDiagnostics::default())
            .manage(crate::commands::plugins::PluginEvents::default())
            .manage(crate::windows::WindowRegistry::default())
            .invoke_handler(crate::commands::handler())
            .build(mock_context(noop_assets()))
            .expect("build app");
        let window = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
            .build()
            .expect("build window");
        // As the app with its bundled first-party plugins: the Workflows
        // and Projects features are on (the built-in `projects` module is
        // gone, WP-C6). The tests of the gates change this.
        window.state::<AppState>().plugin_actions().replace(&[
            first_party("deckpilot.workflows", "enabled"),
            first_party("deckpilot.projects", "enabled"),
        ]);
        Self { window, paths }
    }

    fn error(&self, cmd: &str, args: Value) -> String {
        self.call(cmd, args)
            .expect_err(cmd)
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    /// Unlocks the app (and a running agent) as the unlock screen does.
    fn unlock(&self) {
        self.ok("unlock", json!({ "password": PASSWORD }));
    }

    /// The command's answer; a `CommandError` as its English message (the
    /// payload's `message`), other errors (plugin refusals) as they are.
    fn call(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        self.call_raw(cmd, args).map_err(|error| {
            if error["code"].is_string() && error.get("reason").is_none() {
                error["message"].clone()
            } else {
                error
            }
        })
    }

    /// The command's answer with errors exactly as the frontend gets them.
    fn call_raw(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        let request = InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: APP_ORIGIN.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: tauri::http::HeaderMap::default(),
            invoke_key: INVOKE_KEY.to_string(),
        };
        get_ipc_response(&self.window, request).map(|body| body.deserialize().unwrap())
    }

    fn ok(&self, cmd: &str, args: Value) -> Value {
        self.call(cmd, args)
            .unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.paths.data_dir);
    }
}

// A single end-to-end scenario reads better than artificially split helpers.
#[allow(clippy::too_many_lines)]
#[test]
fn configuration_flow_through_ipc() {
    let h = Harness::new();

    let profiles = h.ok("list_profiles", json!({}));
    assert_eq!(profiles["profiles"], json!([]));
    assert_eq!(profiles["activeProfileId"], Value::Null);

    let profile = h.ok(
        "create_profile",
        json!({ "name": "Work", "description": "" }),
    );
    let profile_id = profile["id"].as_str().unwrap().to_owned();
    assert_eq!(
        h.ok("list_profiles", json!({}))["activeProfileId"],
        json!(profile_id)
    );

    let mut project_ids = Vec::new();
    for key in ["SHOP", "CMR", "CMS"] {
        let project = h.ok(
            "create_project",
            json!({
                "profileId": profile_id,
                "project": {
                    "key": key,
                    "name": "",
                    "resources": { "repository": format!("{}.repository", key.to_lowercase()) }
                }
            }),
        );
        assert_eq!(project["name"], key);
        project_ids.push(project["id"].as_str().unwrap().to_owned());
    }
    let duplicate = h.call(
        "create_project",
        json!({ "profileId": profile_id, "project": { "key": "shop", "name": "" } }),
    );
    assert!(duplicate.is_err());

    // SHOP -> CMR -> CMS -> SHOP
    for expected in [1, 2, 0] {
        let active = h.ok(
            "cycle_project",
            json!({ "profileId": profile_id, "direction": "next" }),
        );
        assert_eq!(active, json!(project_ids[expected]));
    }
    let active = h.ok(
        "cycle_project",
        json!({ "profileId": profile_id, "direction": "previous" }),
    );
    assert_eq!(active, json!(project_ids[2]));

    let machine = h.ok(
        "set_resource_binding",
        json!({ "key": "shop.repository", "kind": "directory", "value": "/src/shop" }),
    );
    assert_eq!(machine["bindings"][0]["value"], "/src/shop");

    let action = h.ok(
        "create_action",
        json!({
            "profileId": profile_id,
            "action": {
                "name": "Where am I",
                "actionType": "general.log",
                "parameters": { "message": { "type": "text", "value": "on {project.key}" } }
            }
        }),
    );
    let action_id = action["id"].as_str().unwrap().to_owned();

    // Without a running agent, runtime state is written to storage and
    // actions cannot run.
    h.ok(
        "select_project",
        json!({ "profileId": profile_id, "projectId": project_ids[1] }),
    );
    let refused = h.call(
        "run_action",
        json!({ "profileId": profile_id, "actionId": action_id }),
    );
    assert!(refused.unwrap_err().as_str().unwrap().contains("agent"));
    assert_eq!(h.ok("agent_status", json!({}))["running"], false);

    let invalid = h.call(
        "create_action",
        json!({
            "profileId": profile_id,
            "action": { "name": "Broken", "actionType": "general.log",
                        "parameters": { "message": { "type": "integer", "value": 1 } } }
        }),
    );
    assert!(invalid.unwrap_err().as_str().unwrap().contains("message"));

    let overview = h.ok("get_overview", json!({}));
    assert_eq!(overview["activeProject"]["key"], "CMR");
    assert_eq!(overview["resourceBindingCount"], 1);

    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(view["profile"]["actions"].as_array().unwrap().len(), 1);
    assert_eq!(view["issues"], json!([]));

    h.ok(
        "delete_action",
        json!({ "profileId": profile_id, "actionId": action_id }),
    );
    h.ok(
        "delete_project",
        json!({ "profileId": profile_id, "projectId": project_ids[1] }),
    );
    h.ok(
        "remove_resource_binding",
        json!({ "key": "shop.repository" }),
    );
    h.ok("delete_profile", json!({ "profileId": profile_id }));
    assert_eq!(h.ok("list_profiles", json!({}))["profiles"], json!([]));
}

#[test]
fn lists_static_catalogs() {
    let h = Harness::new();
    let types = h.ok("list_action_types", json!({}));
    assert!(
        types
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "general.log")
    );
    let models = h.ok("list_device_models", json!({}));
    assert_eq!(models[0]["id"], "elgato.streamdeck.mk2");
    assert_eq!(models[0]["support"], "verified");
    assert_eq!(models.as_array().unwrap().len(), 3);
    // Per-platform verification with evidence; only the MK.2 on macOS was
    // tested on a physical device.
    let verification = models[0]["verification"].as_array().unwrap();
    assert_eq!(verification.len(), 3);
    assert_eq!(verification[0]["platform"], "macos");
    assert_eq!(verification[0]["level"], "physicallyVerified");
    assert_eq!(verification[0]["evidenceDate"], "2026-11-13");
    for entry in &verification[1..] {
        assert_eq!(entry["level"], "automatedTests");
    }
    for model in &models.as_array().unwrap()[1..] {
        assert!(
            model["verification"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["level"] == "defined")
        );
    }
}

fn new_profile(h: &Harness, name: &str) -> String {
    let profile = h.ok("create_profile", json!({ "name": name, "description": "" }));
    profile["id"].as_str().unwrap().to_owned()
}

fn log_action(h: &Harness, profile_id: &str, name: &str, message: &str) -> Value {
    h.ok(
        "create_action",
        json!({
            "profileId": profile_id,
            "action": {
                "name": name,
                "actionType": "general.log",
                "parameters": { "message": { "type": "text", "value": message } },
                "description": "Says hello",
                "icon": "megaphone",
                "label": "{project.key}"
            }
        }),
    )
}

#[test]
fn actions_can_be_edited_duplicated_and_are_protected_while_used() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let action = log_action(&h, &profile_id, "Hello", "hi");
    assert_eq!(action["icon"], "megaphone");
    assert_eq!(action["label"], "{project.key}");

    // Edit: same id, new parameters; invalid edits are rejected.
    let mut edited = action.clone();
    edited["name"] = json!("Hello again");
    edited["parameters"]["message"]["value"] = json!("hi again");
    let saved = h.ok(
        "update_action",
        json!({ "profileId": profile_id, "action": edited }),
    );
    assert_eq!(saved["id"], action["id"]);
    let mut invalid = saved.clone();
    invalid["parameters"] = json!({ "message": { "type": "boolean", "value": true } });
    assert!(
        h.call(
            "update_action",
            json!({ "profileId": profile_id, "action": invalid })
        )
        .is_err()
    );
    let mut bad_icon = saved.clone();
    bad_icon["icon"] = json!("Not An Icon!");
    assert!(
        h.call(
            "update_action",
            json!({ "profileId": profile_id, "action": bad_icon })
        )
        .is_err()
    );

    // The same type instantiated twice with different parameters.
    let copy = h.ok(
        "duplicate_action",
        json!({ "profileId": profile_id, "actionId": action["id"], "name": "Hello — copy" }),
    );
    assert_ne!(copy["id"], action["id"]);

    // A workflow uses the copy, so it cannot be deleted.
    let workflow = h.ok(
        "save_workflow",
        json!({
            "profileId": profile_id,
            "workflow": {
                "id": "00000000-0000-4000-8000-000000000001",
                "name": "Start Work",
                "steps": [{ "action": copy["id"], "onFailure": "continue" }]
            }
        }),
    );
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    let usages = &view["actionUsages"][copy["id"].as_str().unwrap()];
    assert_eq!(usages[0]["type"], "workflowStep");
    let refused = h.call(
        "delete_action",
        json!({ "profileId": profile_id, "actionId": copy["id"] }),
    );
    assert!(
        refused
            .unwrap_err()
            .as_str()
            .unwrap()
            .contains("still used")
    );

    h.ok(
        "delete_workflow",
        json!({ "profileId": profile_id, "workflowId": workflow["id"] }),
    );
    h.ok(
        "delete_action",
        json!({ "profileId": profile_id, "actionId": copy["id"] }),
    );
}

#[test]
fn workflows_are_validated_and_keep_their_step_order() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let first = log_action(&h, &profile_id, "First", "1");
    let second = log_action(&h, &profile_id, "Second", "2");
    let id = "00000000-0000-4000-8000-000000000002";
    let save = |steps: Value, name: &str| {
        h.call(
            "save_workflow",
            json!({ "profileId": profile_id, "workflow": { "id": id, "name": name, "steps": steps } }),
        )
    };

    // Unknown action, empty name and a bad override are all reported.
    let errors = save(
        json!([
            { "action": "00000000-0000-4000-8000-0000000000ff" },
            { "action": first["id"], "overrides": { "message": { "type": "integer", "value": 1 } } }
        ]),
        " ",
    )
    .unwrap_err();
    let message = errors.as_str().unwrap();
    assert!(
        message.contains("name") && message.contains("step 1") && message.contains("step 2"),
        "{message}"
    );

    // Reordering is saved as given.
    save(
        json!([{ "action": first["id"] }, { "action": second["id"] }]),
        "Start Work",
    )
    .unwrap();
    save(
        json!([
            { "action": second["id"], "condition": { "type": "always" } },
            { "action": first["id"], "condition": { "type": "previousSucceeded" }, "onFailure": "continue" }
        ]),
        "Start Work",
    )
    .unwrap();
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    let steps = &view["profile"]["workflows"][0]["steps"];
    assert_eq!(view["profile"]["workflows"].as_array().unwrap().len(), 1);
    assert_eq!(steps[0]["action"], second["id"]);
    assert_eq!(steps[1]["condition"]["type"], "previousSucceeded");
}

/// A `listPlugins` entry for a first-party plugin without actions.
fn first_party(id: &str, state: &str) -> deckpilot_ipc::plugins::PluginSummary {
    serde_json::from_value(json!({
        "id": id, "name": id, "publisher": "DeckPilot", "version": "0.1.0",
        "state": state, "origin": { "type": "bundled" }, "actions": [],
    }))
    .unwrap()
}

/// The code and the feature of a refusal while a plugin's feature is off.
fn feature_off(h: &Harness, cmd: &str, args: Value) -> (String, String) {
    let error = h.call_raw(cmd, args).expect_err(cmd);
    (
        error["code"].as_str().unwrap_or_default().to_owned(),
        error["params"]["feature"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

/// Workflow management and the Projects commands follow their plugins
/// (decisions D1/D6 of 2026-11-20): on before any plugin answer (a build
/// without plugins), refused with `invalid.pluginFeatureOff` once plugins
/// are listed without them, on again with the plugin enabled. Multi
/// Actions (step workflows) and the core resource bindings keep working.
#[allow(clippy::too_many_lines)] // One life of both features.
#[test]
fn workflow_and_project_commands_require_their_plugins() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let first = log_action(&h, &profile_id, "First", "1");
    let graph_id = "00000000-0000-4000-8000-0000000000a1";
    let graph = json!({ "id": graph_id, "name": "Graph", "steps": [], "graph": {
        "version": 1,
        "nodes": [
            { "id": "start", "type": "trigger" },
            { "id": "log", "type": "action", "action": first["id"] }
        ],
        "edges": [{ "from": "start", "to": "log" }]
    }});
    let steps = json!({ "id": "00000000-0000-4000-8000-0000000000a2", "name": "Multi Action",
        "steps": [{ "action": first["id"] }] });
    let save = |workflow: &Value| {
        h.call_raw(
            "save_workflow",
            json!({ "profileId": profile_id, "workflow": workflow }),
        )
    };
    let project = |key: &str| {
        h.call_raw(
            "create_project",
            json!({ "profileId": profile_id, "project": { "key": key, "name": key } }),
        )
    };

    // No plugin answer yet (a build without plugins): Workflows as before
    // the extraction; Projects come only from the Projects plugin now
    // that the built-in module is gone (WP-C6).
    let off = |name: &str| ("invalid.pluginFeatureOff".to_owned(), name.to_owned());
    let state = h.window.state::<AppState>();
    *state.plugin_actions() = crate::plugin_actions::PluginActions::default();
    h.ok(
        "convert_workflow",
        json!({ "profileId": profile_id, "workflow": steps }),
    );
    save(&graph).unwrap();
    let refused = project("SHOP").unwrap_err();
    assert_eq!(refused["code"], "invalid.pluginFeatureOff", "{refused}");
    assert_eq!(refused["params"]["feature"], "Projects");
    state
        .plugin_actions()
        .replace(&[first_party("deckpilot.projects", "enabled")]);
    project("SHOP").unwrap();
    project("CMS").unwrap();

    // Plugins listed, neither of the two among them: both features off.
    state.plugin_actions().replace(&[]);
    assert_eq!(
        feature_off(
            &h,
            "validate_workflow_graph",
            json!({ "profileId": profile_id, "workflow": graph })
        ),
        off("Workflows")
    );
    assert_eq!(
        feature_off(
            &h,
            "convert_workflow",
            json!({ "profileId": profile_id, "workflow": steps })
        ),
        off("Workflows")
    );
    let refused = save(&graph).unwrap_err();
    assert_eq!(refused["code"], "invalid.pluginFeatureOff", "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("the Workflows plugin is off"),
        "{refused}"
    );
    // A Multi Action is the key editor's: saved, duplicated and deleted.
    save(&steps).unwrap();
    let copy = h.ok(
        "duplicate_workflow",
        json!({ "profileId": profile_id, "workflowId": steps["id"], "name": "Copy" }),
    );
    h.ok(
        "delete_workflow",
        json!({ "profileId": profile_id, "workflowId": copy["id"] }),
    );
    assert_eq!(
        feature_off(
            &h,
            "delete_workflow",
            json!({ "profileId": profile_id, "workflowId": graph_id })
        ),
        off("Workflows")
    );
    // Nor can a graph be replaced by steps behind the plugin's back.
    let flattened = json!({ "id": graph_id, "name": "Graph", "steps": [] });
    let refused = save(&flattened).unwrap_err();
    assert_eq!(refused["code"], "invalid.pluginFeatureOff", "{refused}");
    let refused = project("CMR").unwrap_err();
    assert_eq!(refused["code"], "invalid.pluginFeatureOff", "{refused}");
    assert_eq!(refused["params"]["feature"], "Projects");
    assert_eq!(
        feature_off(
            &h,
            "cycle_project",
            json!({ "profileId": profile_id, "direction": "next" })
        ),
        off("Projects")
    );
    // Resources are core.
    h.ok("check_resources", json!({ "profileId": profile_id }));
    // Nothing was deleted.
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(view["profile"]["projects"].as_array().unwrap().len(), 2);

    // Both plugins enabled: on.
    state.plugin_actions().replace(&[
        first_party("deckpilot.workflows", "enabled"),
        first_party("deckpilot.projects", "enabled"),
    ]);
    h.ok(
        "convert_workflow",
        json!({ "profileId": profile_id, "workflow": steps }),
    );
    project("CMR").unwrap();
    // Disabled: off again.
    state
        .plugin_actions()
        .upsert(&first_party("deckpilot.workflows", "disabled"));
    assert_eq!(
        feature_off(
            &h,
            "convert_workflow",
            json!({ "profileId": profile_id, "workflow": steps })
        ),
        off("Workflows")
    );
}

#[test]
fn duplicated_profiles_are_isolated() {
    let h = Harness::new();
    let work = new_profile(&h, "Work");
    let action = log_action(&h, &work, "Hello", "work");
    let copy = h.ok(
        "duplicate_profile",
        json!({ "profileId": work, "name": "Home" }),
    );
    let home = copy["id"].as_str().unwrap().to_owned();

    let home_view = h.ok("get_profile", json!({ "profileId": home }));
    let mut home_action = home_view["profile"]["actions"][0].clone();
    assert_ne!(home_action["id"], action["id"]);
    home_action["parameters"]["message"]["value"] = json!("home");
    h.ok(
        "update_action",
        json!({ "profileId": home, "action": home_action }),
    );

    let work_view = h.ok("get_profile", json!({ "profileId": work }));
    assert_eq!(
        work_view["profile"]["actions"][0]["parameters"]["message"]["value"],
        "work"
    );
    h.ok(
        "update_profile_details",
        json!({ "profileId": home, "name": "Personal", "description": "x" }),
    );
    let profiles = h.ok("list_profiles", json!({}));
    assert!(
        profiles["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "Personal")
    );
}

/// A duplicated profile is announced by the running agent like a created
/// one: the agent is asked to reload, and its next state lists the copy.
/// Without that, the tray and every other client kept the old list until
/// something else made the agent publish its state.
#[test]
fn a_duplicated_profile_is_announced_by_the_agent() {
    let h = Harness::new();
    let work = new_profile(&h, "Work");
    let (runtime, _mock, agent) = launch_agent(&h.paths, None);
    h.unlock();
    wait_for(&h, |s| {
        s["running"] == true && s["status"]["devices"][0]["state"] == "connected"
    });
    // Only states published from here on count.
    let mut events = agent.subscribe();

    h.ok(
        "duplicate_profile",
        json!({ "profileId": work, "name": "Home" }),
    );
    let announced = runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                match events.recv().await {
                    Ok(deckpilot_ipc::AgentEvent::State { status })
                        if status.profiles.iter().any(|p| p.name == "Home") =>
                    {
                        return true;
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return false,
                }
            }
        })
        .await
    });
    assert_eq!(
        announced,
        Ok(true),
        "the agent published no state with the duplicated profile"
    );
}

#[test]
fn projects_reorder_and_resources_are_checked() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let mut ids = Vec::new();
    for key in ["SHOP", "CMR", "CMS"] {
        let project = h.ok(
            "create_project",
            json!({
                "profileId": profile_id,
                "project": { "key": key, "name": "", "resources": { "repository": format!("{}.repository", key.to_lowercase()) } }
            }),
        );
        ids.push(project["id"].as_str().unwrap().to_owned());
    }
    h.ok(
        "move_project",
        json!({ "profileId": profile_id, "projectId": ids[2], "index": 0 }),
    );
    h.ok(
        "set_default_project",
        json!({ "profileId": profile_id, "projectId": ids[1] }),
    );
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    let keys: Vec<_> = view["profile"]["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["key"].clone())
        .collect();
    assert_eq!(keys, [json!("CMS"), json!("SHOP"), json!("CMR")]);
    assert_eq!(view["profile"]["defaultProject"], json!(ids[1]));

    let updated = h.ok(
        "update_project",
        json!({ "profileId": profile_id, "projectId": ids[0], "project": { "key": "SHOP2", "name": "Shop", "resources": {} } }),
    );
    assert_eq!(updated["id"], json!(ids[0]));

    let existing = h.paths.data_dir.display().to_string();
    h.ok(
        "set_resource_binding",
        json!({ "key": "cmr.repository", "kind": "directory", "value": existing }),
    );
    h.ok("set_resource_binding", json!({ "key": "cms.repository", "kind": "directory", "value": "/definitely/missing/path" }));
    let checks = h.ok("check_resources", json!({ "profileId": profile_id }));
    let status = |key: &str| {
        checks
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["key"] == key)
            .map(|c| c["status"].clone())
    };
    assert_eq!(status("cmr.repository"), Some(json!("ok")));
    assert_eq!(status("cms.repository"), Some(json!("missing")));
    // shop.repository was removed from SHOP2, so nothing refers to it any more.
    assert_eq!(status("shop.repository"), None);
}

/// Repositories of a project (`docs/data-model.md`, "Repositories"): the
/// derived one is shown, several are saved with unique keys, the default
/// follows into the `repository` role, remotes survive every editor save,
/// removing never deletes a binding, and a missing folder is only a status.
#[test]
#[allow(clippy::too_many_lines)] // One editing session, step by step.
fn project_repositories_are_edited_and_never_deleted_automatically() {
    let h = Harness::new();
    let work = new_profile(&h, "Work");
    let shop = h.ok(
        "create_project",
        json!({ "profileId": work, "project": { "key": "SHOP", "name": "Online Shop",
            "resources": { "repository": "shop.repository", "docs": "shop.docs" } } }),
    );
    let shop_id = shop["id"].as_str().unwrap().to_owned();
    // Nothing is stored yet; the view shows the derived repository (R3).
    assert!(shop.get("repositories").is_none());
    let view = h.ok("get_profile", json!({ "profileId": work }));
    let shown = &view["profile"]["projects"][0];
    let derived = deckpilot_core::RepositoryId::derived(shop_id.parse().unwrap()).to_string();
    assert_eq!(shown["repositories"][0]["id"], json!(derived));
    assert_eq!(shown["repositories"][0]["key"], "main");
    assert_eq!(shown["repositories"][0]["name"], "Online Shop");
    assert_eq!(shown["repositories"][0]["resource"], "shop.repository");
    assert_eq!(shown["defaultRepository"], json!(derived));

    let roles = json!({ "repository": "shop.repository", "docs": "shop.docs" });
    let save = |repositories: Value, default: Value| {
        h.call_raw(
            "update_project",
            json!({ "profileId": work, "projectId": shop_id, "project": {
                "key": "SHOP", "name": "Online Shop", "resources": roles,
                "repositories": repositories, "defaultRepository": default } }),
        )
    };
    // Several repositories; a new one gets a resource key of its own.
    let saved = save(
        json!([
            { "id": derived, "key": "main", "name": "Online Shop", "resource": "shop.repository" },
            { "key": "cms", "name": "  CMS  ", "description": "Content" },
        ]),
        json!(derived),
    )
    .unwrap();
    let cms = saved["repositories"][1].clone();
    let cms_id = cms["id"].as_str().unwrap().to_owned();
    assert_eq!(cms["resource"], "shop.cms");
    assert_eq!(cms["name"], "CMS");
    assert_eq!(saved["resources"], roles);

    // Duplicate and invalid keys are refused with their codes.
    let refused = save(
        json!([
            { "id": derived, "key": "main", "name": "A", "resource": "shop.repository" },
            { "id": cms_id, "key": "main", "name": "B", "resource": "shop.cms" },
        ]),
        Value::Null,
    )
    .unwrap_err();
    assert_eq!(refused["code"], "repository.duplicateKey", "{refused}");
    assert_eq!(refused["params"]["key"], "main");
    let refused = save(json!([{ "key": "Bad-Key", "name": "x" }]), Value::Null).unwrap_err();
    assert_eq!(refused["code"], "repository.invalidKey", "{refused}");
    let refused = save(
        json!([{ "key": "a", "name": "x" }]),
        json!(deckpilot_core::RepositoryId::new()),
    )
    .unwrap_err();
    assert_eq!(refused["code"], "repository.unknownDefault", "{refused}");

    // The app (Git Providers, later) links a remote; editor saves keep it.
    {
        let state = h.window.state::<AppState>();
        let store = state.store().unwrap();
        let mut profile = crate::state::load_profile(&store, work.parse().unwrap()).unwrap();
        let project = &mut profile.projects[0];
        project
            .set_repository_remotes(
                cms_id.parse().unwrap(),
                vec![deckpilot_core::RepositoryRemote {
                    name: "origin".into(),
                    primary: true,
                    connection_id: Some("conn-1".into()),
                    remote_repository_id: Some("gh:R_1".into()),
                    remote_url: Some("https://github.com/example/cms.git".into()),
                    default_branch: Some("main".into()),
                }],
            )
            .unwrap();
        deckpilot_storage::ConfigStore::save_profile(&*store, &profile).unwrap();
    }
    // Rename (same id, new key and name) and reorder.
    let saved = save(
        json!([
            { "id": cms_id, "key": "content", "name": "Content", "resource": "shop.cms" },
            { "id": derived, "key": "main", "name": "Online Shop", "resource": "shop.repository" },
        ]),
        json!(derived),
    )
    .unwrap();
    assert_eq!(saved["repositories"][0]["id"], json!(cms_id));
    assert_eq!(saved["repositories"][0]["key"], "content");
    assert_eq!(
        saved["repositories"][0]["remotes"][0]["connectionId"],
        "conn-1"
    );
    // A save without repositories (an older editor) keeps them all.
    let kept = h.ok(
        "update_project",
        json!({ "profileId": work, "projectId": shop_id, "project": {
            "key": "SHOP", "name": "Shop", "resources": roles } }),
    );
    assert_eq!(kept["repositories"], saved["repositories"]);
    assert_eq!(kept["defaultRepository"], json!(derived));

    // R2: marking the default points the role at it, other roles stay.
    let marked = h.ok(
        "set_default_repository",
        json!({ "profileId": work, "projectId": shop_id, "repositoryId": cms_id }),
    );
    assert_eq!(marked["defaultRepository"], json!(cms_id));
    assert_eq!(marked["resources"]["repository"], "shop.cms");
    assert_eq!(marked["resources"]["docs"], "shop.docs");
    let refused = h
        .call_raw(
            "set_default_repository",
            json!({ "profileId": work, "projectId": shop_id,
                "repositoryId": deckpilot_core::RepositoryId::new() }),
        )
        .unwrap_err();
    assert_eq!(refused["code"], "repository.notFound", "{refused}");

    // A folder that is gone is reported, never removed.
    h.ok(
        "set_resource_binding",
        json!({ "key": "shop.cms", "kind": "directory", "value": "/definitely/missing/cms" }),
    );
    let checks = h.ok("check_resources", json!({ "profileId": work }));
    let check = |key: &str| {
        checks
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["key"] == key)
            .cloned()
            .unwrap()
    };
    assert_eq!(check("shop.cms")["status"], "missing");
    assert_eq!(
        check("shop.cms")["usedBy"],
        json!(["SHOP repository", "SHOP repositories.content"])
    );
    assert_eq!(check("shop.repository")["status"], "unbound");

    // Removing the default repository: the entry goes, the binding and the
    // role stay, and the project has no default.
    let marked_roles = marked["resources"].clone();
    let removed = h
        .call_raw(
            "update_project",
            json!({ "profileId": work, "projectId": shop_id, "project": {
                "key": "SHOP", "name": "Shop", "resources": marked_roles,
                "repositories": [{ "id": derived, "key": "main", "name": "Online Shop",
                    "resource": "shop.repository" }],
                "defaultRepository": null } }),
        )
        .unwrap();
    assert_eq!(removed["repositories"].as_array().unwrap().len(), 1);
    assert!(removed.get("defaultRepository").is_none());
    assert_eq!(removed["resources"]["repository"], "shop.cms");
    let checks = h.ok("check_resources", json!({ "profileId": work }));
    let cms = checks
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["key"] == "shop.cms")
        .unwrap();
    assert_eq!(cms["value"], "/definitely/missing/cms");

    // Profile isolation: a copy in another profile has ids of its own.
    let home = new_profile(&h, "Home");
    let copy = h.ok(
        "copy_project",
        json!({ "profileId": work, "projectId": shop_id, "targetProfileId": home }),
    );
    assert_ne!(copy["id"], json!(shop_id));
    assert_ne!(copy["repositories"][0]["id"], json!(derived));
    assert_eq!(copy["repositories"][0]["key"], "main");
    let home_view = h.ok("get_profile", json!({ "profileId": home }));
    let work_view = h.ok("get_profile", json!({ "profileId": work }));
    assert_ne!(
        home_view["profile"]["projects"][0]["repositories"][0]["id"],
        work_view["profile"]["projects"][0]["repositories"][0]["id"]
    );
}

/// Review of #449: the repository the migration stored for the role
/// follows a rename or a new role (and exports as before), the last
/// repository is not removed while the role would bring it back, and a save
/// without `defaultRepository` keeps the default.
#[test]
#[allow(clippy::too_many_lines)] // One review finding after the other.
fn a_migrated_repository_follows_its_project_and_the_last_one_stays() {
    let h = Harness::new();
    let work = new_profile(&h, "Work");
    let shop = h.ok(
        "create_project",
        json!({ "profileId": work, "project": { "key": "SHOP", "name": "Shop",
            "resources": { "repository": "shop.repository" } } }),
    );
    let shop_id = shop["id"].as_str().unwrap().to_owned();
    let derived = deckpilot_core::RepositoryId::derived(shop_id.parse().unwrap());
    let stored = || {
        let state = h.window.state::<AppState>();
        let store = state.store().unwrap();
        crate::state::load_profile(&store, work.parse().unwrap()).unwrap()
    };
    // As migration 14 stores it.
    {
        let state = h.window.state::<AppState>();
        let store = state.store().unwrap();
        let mut profile = crate::state::load_profile(&store, work.parse().unwrap()).unwrap();
        assert!(profile.projects[0].materialize_repositories());
        deckpilot_storage::ConfigStore::save_profile(&*store, &profile).unwrap();
    }
    assert_eq!(stored().projects[0].repositories.len(), 1);

    // Today's editor saves without repositories: a rename and a new role.
    h.ok(
        "update_project",
        json!({ "profileId": work, "projectId": shop_id, "project": { "key": "SHOP",
            "name": "Online Shop", "resources": { "repository": "shop.checkout" } } }),
    );
    let project = stored().projects[0].clone();
    assert_eq!(project.repositories, []);
    let main = project.default_repository().unwrap();
    assert_eq!(main.id, derived);
    assert_eq!(main.name, "Online Shop");
    assert_eq!(main.resource.as_str(), "shop.checkout");
    let view = h.ok("get_profile", json!({ "profileId": work }));
    assert_eq!(
        view["profile"]["projects"][0]["repositories"][0]["name"],
        "Online Shop"
    );
    // It exports as before (payload 2), which 0.14 imports.
    {
        let state = h.window.state::<AppState>();
        let store = state.store().unwrap();
        let payload = deckpilot_portability::payload::export(
            &store,
            &state.modules(),
            None,
            deckpilot_portability::ExportOptions {
                module_settings: false,
                app_settings: false,
            },
            0,
            "test",
        )
        .unwrap();
        assert_eq!(
            payload.version,
            deckpilot_portability::PAYLOAD_VERSION_WITHOUT_LIBRARY
        );
    }

    // Removing the last repository while the role exists is refused...
    let save = |project: Value| {
        h.call_raw(
            "update_project",
            json!({ "profileId": work, "projectId": shop_id, "project": project }),
        )
    };
    let refused = save(json!({ "key": "SHOP", "name": "Online Shop",
        "resources": { "repository": "shop.checkout" }, "repositories": [] }))
    .unwrap_err();
    assert_eq!(refused["code"], "repository.lastWithRole", "{refused}");
    // ...and allowed together with the role.
    let removed = save(
        json!({ "key": "SHOP", "name": "Online Shop", "resources": {},
        "repositories": [] }),
    )
    .unwrap();
    assert!(removed.get("repositories").is_none());
    assert_eq!(stored().projects[0].effective_repositories().len(), 0);

    // Repositories sent without `defaultRepository` keep the default.
    let roles = json!({ "repository": "shop.checkout" });
    let two = json!([
        { "id": derived, "key": "main", "name": "Online Shop", "resource": "shop.checkout" },
        { "key": "cms", "name": "CMS" },
    ]);
    save(
        json!({ "key": "SHOP", "name": "Online Shop", "resources": roles,
        "repositories": two, "defaultRepository": derived }),
    )
    .unwrap();
    let kept = save(
        json!({ "key": "SHOP", "name": "Online Shop", "resources": roles,
        "repositories": [
            { "id": derived, "key": "main", "name": "Main", "resource": "shop.checkout" },
        ] }),
    )
    .unwrap();
    assert_eq!(kept["defaultRepository"], json!(derived));
    // `null` clears it.
    let cleared = save(
        json!({ "key": "SHOP", "name": "Online Shop", "resources": roles,
        "repositories": [
            { "id": derived, "key": "main", "name": "Main", "resource": "shop.checkout" },
        ], "defaultRepository": null }),
    )
    .unwrap();
    assert!(cleared.get("defaultRepository").is_none());
}

#[test]
fn layouts_are_designed_offline_and_validated() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let action = log_action(&h, &profile_id, "Hello", "hi");
    for model in [
        "elgato.streamdeck.mk2",
        "elgato.streamdeck.xl",
        "elgato.streamdeck.plus",
    ] {
        let mut layout = h.ok(
            "create_layout",
            json!({ "profileId": profile_id, "modelId": model, "name": "Main", "generate": false }),
        );
        let page = layout["homePage"].clone();
        layout["pages"][0]["bindings"] = json!([{
            "control": { "kind": "key", "index": 0 },
            "trigger": { "type": "press" },
            "target": { "type": "action", "action": action["id"] },
            "label": "{project.key}"
        }]);
        h.ok(
            "save_layout",
            json!({ "profileId": profile_id, "layout": layout }),
        );
        let preview = h.ok(
            "preview_layout",
            json!({ "profileId": profile_id, "layout": layout, "pageId": page, "projectId": null }),
        );
        let first = &preview[0];
        assert_eq!(first["control"]["index"], 0);
        assert_eq!(first["face"]["style"], "action");
        assert_eq!(first["face"]["title"], "-", "no project is active");
    }

    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    let mut mk2 = view["profile"]["layouts"][0].clone();
    // Key 15 does not exist on an MK.2, and keys cannot rotate.
    mk2["pages"][0]["bindings"] = json!([
        { "control": { "kind": "key", "index": 15 }, "trigger": { "type": "press" }, "target": { "type": "back" } },
        { "control": { "kind": "key", "index": 1 }, "trigger": { "type": "rotateClockwise" }, "target": { "type": "back" } }
    ]);
    let error = h
        .call(
            "save_layout",
            json!({ "profileId": profile_id, "layout": mk2 }),
        )
        .unwrap_err();
    let message = error.as_str().unwrap();
    assert!(
        message.contains("key 15") && message.contains("RotateClockwise"),
        "{message}"
    );

    // The rejected edit did not change the stored layout.
    let stored = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(
        stored["profile"]["layouts"][0]["pages"][0]["bindings"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let copy = h.ok(
        "duplicate_layout",
        json!({ "profileId": profile_id, "layoutId": mk2["id"], "name": "Copy" }),
    );
    h.ok(
        "activate_layout",
        json!({ "profileId": profile_id, "layoutId": copy }),
    );
    h.ok(
        "delete_layout",
        json!({ "profileId": profile_id, "layoutId": copy }),
    );
    let after = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(after["profile"]["layouts"].as_array().unwrap().len(), 3);
}

#[test]
fn updates_report_their_configuration_and_store_preferences() {
    let h = Harness::new();
    let state = h.ok("update_state", json!({}));
    assert_eq!(state["currentVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(state["preferences"]["mode"], "notifyOnly");
    assert_eq!(state["phase"], "idle");
    if option_env!("DECKPILOT_UPDATER_PUBKEY").is_none() {
        assert_eq!(state["configured"], false);
        let refused = h.call("check_for_updates", json!({})).unwrap_err();
        assert!(refused.as_str().unwrap().contains("not configured"));
    }
    let saved = h.ok(
        "set_update_preferences",
        json!({ "preferences": { "mode": "downloadAndAsk", "automaticChecks": true, "checkIntervalHours": 0, "lastCheck": null } }),
    );
    assert_eq!(saved["preferences"]["mode"], "downloadAndAsk");
    assert_eq!(
        saved["preferences"]["checkIntervalHours"], 1,
        "intervals are clamped"
    );
    assert!(
        h.call("download_update", json!({})).is_err(),
        "nothing to download"
    );

    let launch = h.ok("launch_info", json!({}));
    assert_eq!(launch["launch"]["firstAfterUpdate"], false);
    assert_eq!(launch["encryption"]["enabled"], true);
    assert_eq!(launch["encryption"]["passwordRequired"], true);
}

#[test]
fn gesture_defaults_are_a_validated_machine_setting() {
    let h = Harness::new();
    assert_eq!(
        h.ok("get_gesture_defaults", json!({})),
        json!({ "doubleClickMs": 300, "longPressMs": 700 })
    );
    let saved = h.ok(
        "set_gesture_defaults",
        json!({ "timings": { "doubleClickMs": 450, "longPressMs": 1200 } }),
    );
    assert_eq!(saved, json!({ "doubleClickMs": 450, "longPressMs": 1200 }));
    let refused = h
        .call(
            "set_gesture_defaults",
            json!({ "timings": { "doubleClickMs": 50, "longPressMs": 1200 } }),
        )
        .unwrap_err();
    assert!(
        refused
            .as_str()
            .unwrap()
            .contains("between 150 and 1000 ms")
    );
    assert_eq!(h.ok("get_gesture_defaults", json!({})), saved);
}

/// Starts a real agent with a simulated MK.2 on its own runtime, without a
/// credential store.
fn start_agent(paths: &AgentPaths) -> (tokio::runtime::Runtime, MockBackend) {
    start_agent_with(paths, None)
}

/// As `start_agent`, with an in-memory credential store standing in for
/// the Keychain (no real credentials are touched).
fn start_agent_with(
    paths: &AgentPaths,
    keys: Option<MemoryKeyStore>,
) -> (tokio::runtime::Runtime, MockBackend) {
    let (runtime, mock, _) = launch_agent(paths, keys);
    (runtime, mock)
}

/// As `start_agent_with`, also giving in-process access to the agent (e.g.
/// to press a work session key).
fn launch_agent(
    paths: &AgentPaths,
    keys: Option<MemoryKeyStore>,
) -> (
    tokio::runtime::Runtime,
    MockBackend,
    deckpilot_agent::AgentHandle,
) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mock = MockBackend::new();
    mock.plug(&models::stream_deck_mk2(), "TEST-0001");
    let options = AgentOptions {
        paths: paths.clone(),
        backend: Box::new(mock.clone()),
        mock: Some(mock.clone()),
        rescan_interval: std::time::Duration::from_millis(50),
        autostart: None,
        open_desktop: None,
        open_window: None,
        key_store: keys.map(|keys| -> Arc<dyn deckpilot_keystore::KeyStore> { Arc::new(keys) }),
        auto_lock_check: std::time::Duration::from_millis(50),
        cancel_grace: std::time::Duration::from_secs(10),
        clock: deckpilot_agent::system_clock(),
        screen_lock: None,
        notifier: None,
    };
    paths.create_dirs().unwrap();
    let lock = InstanceLock::acquire(&paths.lock_file).unwrap();
    let handle = runtime.block_on(async {
        let agent = Agent::start(options, lock).unwrap();
        let handle = agent.handle();
        tokio::spawn(agent.run(std::future::pending()));
        handle
    });
    (runtime, mock, handle)
}

fn wait_for(h: &Harness, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let status = h.ok("agent_status", json!({}));
        if predicate(&status) {
            return status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "agent state not reached: {status}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn runtime_state_and_actions_go_through_the_agent() {
    let h = Harness::new();
    let profile = h.ok(
        "create_profile",
        json!({ "name": "Work", "description": "" }),
    );
    let profile_id = profile["id"].as_str().unwrap().to_owned();
    for key in ["SHOP", "CMR"] {
        h.ok(
            "create_project",
            json!({ "profileId": profile_id, "project": { "key": key, "name": "" } }),
        );
    }
    let action = h.ok(
        "create_action",
        json!({
            "profileId": profile_id,
            "action": {
                "name": "Announce",
                "actionType": "general.log",
                "parameters": { "message": { "type": "text", "value": "on {project.key}" } }
            }
        }),
    );

    let (_runtime, mock) = start_agent(&h.paths);
    h.unlock();
    let status = wait_for(&h, |s| {
        s["running"] == true && s["status"]["devices"][0]["state"] == "connected"
    });
    assert_eq!(status["status"]["backend"], "mock");
    assert_eq!(status["status"]["activeProfile"]["name"], "Work");
    assert_eq!(status["status"]["devices"][0]["layout"]["type"], "missing");

    // Generating a layout is picked up by the agent without a restart.
    h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "", "generate": true }),
    );
    wait_for(&h, |s| {
        s["status"]["devices"][0]["layout"]["type"] == "compatible"
    });

    // Switching projects belongs to the Projects plugin, which this agent
    // (a build without plugins) does not run: the agent refuses it.
    let refused = h.call(
        "cycle_project",
        json!({ "profileId": profile_id, "direction": "next" }),
    );
    assert!(
        refused
            .unwrap_err()
            .as_str()
            .unwrap()
            .contains("the Projects plugin is not active"),
    );
    let result = h.ok(
        "run_action",
        json!({ "profileId": profile_id, "actionId": action["id"] }),
    );
    assert_eq!(result["status"], "succeeded");
    assert!(result["message"].as_str().unwrap().starts_with("on "));

    h.ok("set_brightness", json!({ "percent": 40 }));
    let device = deckpilot_device::DeviceId {
        model: deckpilot_device::DeviceModelId::new(models::STREAM_DECK_MK2_ID),
        serial: "TEST-0001".into(),
    };
    wait_for(&h, |_| mock.brightness(&device) == Some(40));
    assert!(h.call("set_brightness", json!({ "percent": 200 })).is_err());

    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);
}

#[test]
fn fresh_installation_has_an_empty_action_library() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(view["profile"]["actions"], json!([]));
    assert_eq!(view["profile"]["workflows"], json!([]));
    assert_eq!(view["profile"]["projects"], json!([]));
    assert_eq!(view["profile"]["layouts"], json!([]));
    // Modules provide types, not instances.
    let modules = h.ok("list_modules", json!({}));
    let ids: Vec<_> = modules
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        ids,
        [
            "deck",
            "general",
            "http",
            "key-effects",
            "notifications",
            "system",
            "terminal",
            "work-session"
        ]
    );
    let module = |id: &str| {
        modules
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(module("work-session")["pages"][0]["id"], "work-session");
    // Modules with risky actions start with them switched off.
    assert_eq!(
        module("system")["configValues"]["allowCommands"]["value"],
        false
    );
    // The deprecated built-in types are Wait, replaced by Delay, and Open
    // folder, replaced by Open (docs/system-actions.md; the deprecated
    // `projects.*` types moved to the Projects plugin with the module,
    // WP-C6): the flag is left out of every other type.
    assert!(modules.as_array().unwrap().iter().all(|m| {
        m["actionTypes"].as_array().unwrap().iter().all(|t| {
            if t["id"] == "general.wait" || t["id"] == "system.open-directory" {
                t["deprecated"] == true
            } else {
                t.get("deprecated").is_none()
            }
        })
    }));
    assert_eq!(h.ok("migration_notes", json!({})), json!([]));
}

#[test]
fn disabled_modules_hide_types_but_keep_saved_actions() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let cpu = h.ok(
        "create_action",
        json!({
            "profileId": profile_id,
            "action": { "name": "CPU", "actionType": "system.cpu", "parameters": {} }
        }),
    );

    let modules = h.ok(
        "set_module_enabled",
        json!({ "moduleId": "system", "enabled": false }),
    );
    let system = modules
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "system")
        .unwrap();
    assert_eq!(system["enabled"], false);
    let types = h.ok("list_action_types", json!({}));
    assert!(
        types
            .as_array()
            .unwrap()
            .iter()
            .all(|t| !t["id"].as_str().unwrap().starts_with("system."))
    );
    // New actions of the module are refused ...
    assert!(
        h.call(
            "create_action",
            json!({
                "profileId": profile_id,
                "action": { "name": "Again", "actionType": "system.cpu", "parameters": {} }
            }),
        )
        .unwrap_err()
        .as_str()
        .unwrap()
        .contains("disabled")
    );
    // ... but the saved action is still there and the state survives restarts.
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(view["profile"]["actions"][0]["id"], cpu["id"]);
    let reopened = AppState::open(h.paths.clone()).unwrap();
    let key = h.window.state::<AppState>().key().unwrap();
    reopened.attach(key, false).unwrap();
    assert!(
        !reopened
            .modules()
            .is_enabled(&deckpilot_modules::system::module_id())
    );

    h.ok(
        "set_module_enabled",
        json!({ "moduleId": "system", "enabled": true }),
    );
    let invalid = h.call(
        "set_module_config",
        json!({ "moduleId": "system", "config": { "allowCommands": { "type": "text", "value": "x" } } }),
    );
    assert!(invalid.is_err());
    let configured = h.ok(
        "set_module_config",
        json!({ "moduleId": "system", "config": { "allowCommands": { "type": "boolean", "value": true } } }),
    );
    let system = configured
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "system")
        .unwrap();
    assert_eq!(system["configValues"]["allowCommands"]["value"], true);
}

#[test]
fn projects_stay_in_their_profile() {
    let h = Harness::new();
    let work = new_profile(&h, "Work");
    let home = new_profile(&h, "Home");
    let shop = h.ok(
        "create_project",
        json!({ "profileId": work, "project": { "key": "SHOP", "name": "Shop", "resources": { "repository": "shop.repository" } } }),
    );
    let shop_id = shop["id"].as_str().unwrap();

    // Another profile cannot edit, delete, select or reference it.
    let edit = h.call(
        "update_project",
        json!({ "profileId": home, "projectId": shop_id, "project": { "key": "SHOP", "name": "Mine" } }),
    );
    assert!(edit.is_err());
    assert!(
        h.call(
            "delete_project",
            json!({ "profileId": home, "projectId": shop_id })
        )
        .is_err()
    );
    assert!(
        h.call(
            "set_default_project",
            json!({ "profileId": home, "projectId": shop_id })
        )
        .is_err()
    );
    let select = h.call(
        "create_action",
        json!({
            "profileId": home,
            "action": {
                "name": "Shop",
                "actionType": "projects.select",
                "parameters": { "project_id": { "type": "project", "value": shop_id } }
            }
        }),
    );
    // `projects.select` is the Projects plugin's now (WP-C6): without its
    // definition here the action is refused either way.
    assert!(select.is_err());

    // Copying is explicit and creates an independent project.
    let copy = h.ok(
        "copy_project",
        json!({ "profileId": work, "projectId": shop_id, "targetProfileId": home }),
    );
    assert_ne!(copy["id"], shop["id"]);
    assert_eq!(copy["resources"], shop["resources"]);
    assert!(
        h.call(
            "copy_project",
            json!({ "profileId": work, "projectId": shop_id, "targetProfileId": home }),
        )
        .is_err(),
        "the key is taken now"
    );
    h.ok(
        "update_project",
        json!({ "profileId": home, "projectId": copy["id"], "project": { "key": "SHOP", "name": "Home shop" } }),
    );
    let work_view = h.ok("get_profile", json!({ "profileId": work }));
    assert_eq!(work_view["profile"]["projects"][0]["name"], "Shop");
    let home_view = h.ok("get_profile", json!({ "profileId": home }));
    assert_eq!(
        home_view["profile"]["projects"].as_array().unwrap().len(),
        1
    );
}

/// The real commands against a running agent without plugins (a build
/// without the `plugins` feature): projects and their explicit copies are
/// core data; switching belongs to the Projects plugin and the agent
/// refuses it on every path, without touching the configuration.
#[test]
fn project_copies_work_with_the_running_agent_and_switching_needs_the_plugin() {
    let h = Harness::new();
    let work = new_profile(&h, "Work");
    let home = new_profile(&h, "Home");
    let mut projects = Vec::new();
    for key in ["SHOP", "CMR"] {
        let project = h.ok(
            "create_project",
            json!({
                "profileId": work,
                "project": { "key": key, "name": "", "resources": { "repository": format!("{}.repository", key.to_lowercase()) } }
            }),
        );
        projects.push(project["id"].as_str().unwrap().to_owned());
    }
    h.ok(
        "set_resource_binding",
        json!({ "key": "shop.repository", "kind": "directory", "value": "/src/shop" }),
    );

    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| s["running"] == true);

    // An explicit copy is an independent project of the other profile.
    let copy = h.ok(
        "copy_project",
        json!({ "profileId": work, "projectId": projects[0], "targetProfileId": home }),
    );
    let home_view = h.ok("get_profile", json!({ "profileId": home }));
    assert_eq!(home_view["profile"]["projects"][0]["id"], copy["id"]);
    // No project is shown without a provider; switching is refused.
    wait_for(&h, |s| {
        s["status"]["activeProfile"]["name"] == "Work" && s["status"]["activeProject"].is_null()
    });
    for (cmd, args) in [
        (
            "cycle_project",
            json!({ "profileId": work, "direction": "next" }),
        ),
        (
            "select_project",
            json!({ "profileId": work, "projectId": projects[1] }),
        ),
    ] {
        let refused = h.call(cmd, args).unwrap_err();
        assert!(
            refused
                .as_str()
                .unwrap()
                .contains("the Projects plugin is not active"),
            "{cmd}: {refused}"
        );
    }
    // The resource bindings are core (Settings › Resources): still checked.
    h.ok("check_resources", json!({ "profileId": work }));
    let view = h.ok("get_profile", json!({ "profileId": work }));
    assert_eq!(view["profile"]["projects"].as_array().unwrap().len(), 2);

    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);
}

#[test]
fn the_configuration_is_locked_without_the_password() {
    let h = Harness::new();
    let status = h.ok("security_status", json!({}));
    assert_eq!(status["database"], "encrypted");
    assert_eq!(status["unlocked"], true);
    let profile = new_profile(&h, "Work");

    h.ok("lock", json!({}));
    assert_eq!(h.ok("security_status", json!({}))["unlocked"], false);
    assert_eq!(
        h.error("list_profiles", json!({})),
        "the configuration is locked"
    );
    assert_eq!(
        h.error("unlock", json!({ "password": "not the password" })),
        "the password is not correct"
    );
    // The frontend gets stable codes it translates, with the English text.
    assert_eq!(
        h.call_raw("list_profiles", json!({})).unwrap_err(),
        json!({ "code": "locked", "message": "the configuration is locked" })
    );
    assert_eq!(
        h.call_raw("unlock", json!({ "password": "not the password" }))
            .unwrap_err(),
        json!({
            "code": "invalid.passwordIncorrect",
            "message": "the password is not correct"
        })
    );
    h.unlock();
    assert_eq!(
        h.call_raw("create_profile", json!({ "name": " ", "description": "" }))
            .unwrap_err(),
        json!({
            "code": "invalid.profileNameEmpty",
            "message": "profile name must not be empty"
        })
    );
    assert_eq!(
        h.ok("list_profiles", json!({}))["profiles"][0]["id"],
        json!(profile)
    );
    // The database file holds no readable configuration.
    let bytes = std::fs::read(&h.paths.database).unwrap();
    assert!(!bytes.windows(15).any(|w| w == b"SQLite format 3"));
    // Short passwords and mismatched confirmations are refused.
    let other = Harness::without_setup(Harness::temp_paths());
    assert!(
        other
            .error(
                "setup_password",
                json!({ "input": { "password": "short", "confirmation": "short" } })
            )
            .contains("at least 8")
    );
    assert!(
        other
            .error(
                "setup_password",
                json!({ "input": { "password": "long enough", "confirmation": "long enougH" } })
            )
            .contains("do not match")
    );
}

#[test]
fn changing_the_password_keeps_the_agent_and_data() {
    let h = Harness::new();
    let profile = new_profile(&h, "Work");
    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| s["status"]["security"] == "unlocked");

    assert_eq!(
        h.error(
            "change_password",
            json!({ "input": { "current": "wrong", "password": "brand new pw", "confirmation": "brand new pw" } }),
        ),
        "the password is not correct"
    );
    h.ok(
        "change_password",
        json!({ "input": { "current": PASSWORD, "password": "brand new pw", "confirmation": "brand new pw" } }),
    );
    // The agent was locked during the swap and is unlocked again.
    let status = wait_for(&h, |s| s["status"]["security"] == "unlocked");
    assert_eq!(status["status"]["activeProfile"]["id"], json!(profile));
    h.ok("lock", json!({}));
    wait_for(&h, |s| s["status"]["security"] == "locked");
    assert!(h.call("unlock", json!({ "password": PASSWORD })).is_err());
    h.ok("unlock", json!({ "password": "brand new pw" }));
    wait_for(&h, |s| s["status"]["security"] == "unlocked");
    assert_eq!(
        h.ok("list_profiles", json!({}))["profiles"][0]["id"],
        json!(profile)
    );
    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);
}

#[test]
fn a_restarted_app_reuses_the_unlocked_agent_without_asking() {
    let h = Harness::new();
    new_profile(&h, "Work");
    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| s["status"]["security"] == "unlocked");

    // The window is closed and opened again: a new app process.
    let restarted = Harness::without_setup(h.paths.clone());
    let status = restarted.ok("security_status", json!({}));
    assert_eq!(status["unlocked"], true, "{status}");
    assert_eq!(
        restarted.ok("list_profiles", json!({}))["profiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);

    // With the agent stopped, a new app process must ask.
    let cold = Harness::without_setup(h.paths.clone());
    assert_eq!(cold.ok("security_status", json!({}))["unlocked"], false);
}

#[test]
fn the_password_is_confirmed_once_after_an_update() {
    let h = Harness::new();
    new_profile(&h, "Work");
    // The previous version confirmed the password; this is the first start
    // of the new version, unlocked with the key of the running agent.
    {
        use deckpilot_storage::ConfigStore as _;
        let state = h.window.state::<AppState>();
        let store = state.store().unwrap();
        store
            .set_setting("security.confirmedVersion", "0.0.1")
            .unwrap();
        // The default asks only for sensitive operations.
        store
            .set_setting("security.reauthentication", "afterUpdate")
            .unwrap();
    }
    let state = h.window.state::<AppState>();
    let key = state.key().unwrap();
    state.detach();
    state.attach(key.clone(), false).unwrap();

    let status = h.ok("security_status", json!({}));
    assert_eq!(status["confirmationRequired"], true);
    assert_eq!(status["unlocked"], false);
    assert!(h.error("list_profiles", json!({})).contains("confirm"));
    assert!(
        h.call("confirm_identity", json!({ "password": "wrong" }))
            .is_err()
    );
    h.ok("confirm_identity", json!({ "password": PASSWORD }));
    assert_eq!(
        h.ok("list_profiles", json!({}))["profiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Later starts of the same version do not ask again.
    state.detach();
    state.attach(key, false).unwrap();
    assert_eq!(
        h.ok("security_status", json!({}))["confirmationRequired"],
        false
    );
}

#[test]
fn legacy_databases_are_encrypted_on_request() {
    let paths = Harness::temp_paths();
    paths.create_dirs().unwrap();
    let profile = {
        use deckpilot_storage::{ConfigStore, Encryption, SqliteStore};
        let store = SqliteStore::open(&paths.database, &Encryption::None).unwrap();
        let profile = deckpilot_core::Profile::new("From 0.3");
        store.save_profile(&profile).unwrap();
        profile
    };
    let h = Harness::without_setup(paths);
    let status = h.ok("security_status", json!({}));
    assert_eq!(status["database"], "plaintext");
    assert_eq!(
        h.error("list_profiles", json!({})),
        "the configuration is locked"
    );

    let status = h.ok(
        "encrypt_legacy_database",
        json!({ "input": { "password": PASSWORD, "confirmation": PASSWORD } }),
    );
    assert_eq!(status["database"], "encrypted");
    assert_eq!(status["unlocked"], true);
    assert_eq!(status["legacyCopies"].as_array().unwrap().len(), 1);
    assert_eq!(
        h.ok("list_profiles", json!({}))["profiles"][0]["id"],
        json!(profile.id)
    );
    // Sensitive: needs a fresh authentication.
    assert_eq!(
        h.error("remove_unencrypted_copies", json!({})),
        "authentication required"
    );
    h.ok("authenticate", json!({ "password": PASSWORD }));
    let status = h.ok("remove_unencrypted_copies", json!({}));
    assert_eq!(status["legacyCopies"], json!([]));
}

/// The export file reveals nothing of its content: neither the plaintext
/// header nor the (base64-decoded) ciphertext contains any of `hidden`,
/// which the decrypted payload must contain, and none of `machine` (values
/// of this computer) is even in the decrypted payload.
///
/// Pass structured strings of the payload (with quotes, dots or slashes,
/// which base64 never produces), so a random match is practically
/// impossible: a short word such as "Work" matches base64 text by chance
/// now and then.
fn assert_export_hides(bytes: &[u8], password: &str, hidden: &[&str], machine: &[&str]) {
    use base64::Engine as _;
    let contains = |haystack: &[u8], needle: &str| {
        haystack
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
    };

    let envelope: Value = serde_json::from_slice(bytes).unwrap();
    let mut fields: Vec<&str> = envelope
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["ciphertext", "header"]);
    let header = envelope["header"].as_str().unwrap();
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(envelope["ciphertext"].as_str().unwrap())
        .unwrap();

    let payload = deckpilot_portability::payload::open(
        bytes,
        &deckpilot_storage::crypto::Password::new(password),
    )
    .unwrap();
    let plaintext = serde_json::to_string(&payload).unwrap();
    for needle in hidden {
        // Meaningful: the payload holds exactly this text.
        assert!(plaintext.contains(needle), "{needle} is not in the payload");
        assert!(!header.contains(needle), "the header shows {needle}");
        assert!(
            !contains(&ciphertext, needle),
            "the ciphertext shows {needle}"
        );
        assert!(!contains(bytes, needle), "the file shows {needle}");
    }
    // Machine values are never exported at all.
    for value in machine {
        assert!(!plaintext.contains(value), "the payload holds {value}");
        assert!(!contains(bytes, value), "the file shows {value}");
    }
}

/// A fresh export password for one test, generated so that it is never a
/// constant that could pass for (or be reused as) a real credential.
fn generated_export_password() -> String {
    let mut bytes = [0u8; 16];
    deckpilot_storage::crypto::random_bytes(&mut bytes).unwrap();
    format!("test-export-{:032x}", u128::from_le_bytes(bytes))
}

#[test]
fn configuration_round_trips_through_an_encrypted_export() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    h.ok(
        "create_project",
        json!({ "profileId": profile_id, "project": { "key": "SHOP", "name": "", "resources": { "repository": "shop.repository" } } }),
    );
    h.ok(
        "set_resource_binding",
        json!({ "key": "shop.repository", "kind": "directory", "value": "/private/machine/path" }),
    );
    let file = h.paths.data_dir.join("work.deckpilot");
    let path = file.display().to_string();
    let export_password = generated_export_password();
    h.ok("authenticate", json!({ "password": PASSWORD }));
    let result = h.ok(
        "export_configuration",
        json!({ "request": { "path": path, "password": export_password, "confirmation": export_password, "profiles": null, "includeModuleSettings": true } }),
    );
    assert_eq!(result["profiles"], 1);
    let bytes = std::fs::read(&file).unwrap();
    assert_export_hides(
        &bytes,
        &export_password,
        &[r#""name":"Work""#, r#""key":"SHOP""#, "shop.repository"],
        &["/private/machine/path"],
    );

    assert!(
        h.error(
            "preview_import",
            json!({ "path": path, "password": "wrong" })
        )
        .contains("password is wrong")
    );
    // A modified file is rejected the same way.
    let mut tampered = bytes.clone();
    let middle = tampered.len() - 10;
    tampered[middle] = if tampered[middle] == b'A' { b'B' } else { b'A' };
    let tampered_path = h.paths.data_dir.join("tampered.deckpilot");
    std::fs::write(&tampered_path, &tampered).unwrap();
    assert!(
        h.call(
            "preview_import",
            json!({ "path": tampered_path.display().to_string(), "password": export_password })
        )
        .is_err()
    );

    // Importing into the same installation: a conflict, kept as a copy.
    let preview = h.ok(
        "preview_import",
        json!({ "path": path, "password": export_password }),
    );
    assert_eq!(
        preview["preview"]["profiles"][0]["conflict"]["type"],
        "sameId"
    );
    assert_eq!(preview["preview"]["missingResources"], json!([]));
    let summary = h.ok(
        "apply_import",
        json!({ "token": preview["token"], "options": { "profiles": [profile_id], "conflicts": { profile_id.clone(): "keepBoth" } } }),
    );
    assert_eq!(summary["renamed"][0], "Work (imported)");
    let profiles = h.ok("list_profiles", json!({}));
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 2);
    // The token is used up.
    assert!(
        h.call(
            "apply_import",
            json!({ "token": preview["token"], "options": { "profiles": [profile_id] } })
        )
        .is_err()
    );
}

#[test]
fn native_windows_are_opened_by_identifier_and_reused() {
    use crate::windows::{self, WindowRegistry};
    use tauri::Listener;
    let h = Harness::new();
    let app = h.window.app_handle().clone();
    let count = || app.webview_windows().len();
    let before = count();

    h.ok("open_window", json!({ "id": "security.unlock" }));
    let label = windows::label_for("security.unlock");
    let prompt = app.get_webview_window(&label).expect("window created");
    assert_eq!(count(), before + 1);
    // A second request focuses the same window instead of opening another.
    h.ok("open_window", json!({ "id": "security.unlock" }));
    assert_eq!(count(), before + 1);

    // Unknown windows and windows that need the configuration while it is
    // locked are refused; nothing but an identifier can be requested.
    assert!(
        h.error("open_window", json!({ "id": "logs.viewer" }))
            .contains("no window")
    );
    assert!(
        h.error("open_window", json!({ "id": "../index.html" }))
            .contains("no window")
    );
    h.ok("lock", json!({}));
    assert!(
        h.error(
            "open_window",
            json!({ "id": "workflows.execution-summary" })
        )
        .contains("locked")
    );
    h.unlock();
    h.ok(
        "open_window",
        json!({ "id": "workflows.execution-summary" }),
    );

    // Sizing: within the compact limits, shown after the first fit.
    let size = windows::fit(&prompt, (390.0, 280.0), (390.0, 280.0)).unwrap();
    assert_eq!(size, (390.0, 280.0));
    let size = windows::fit(&prompt, (100.0, 2000.0), (390.0, 280.0)).unwrap();
    assert_eq!(size.0, 360.0);
    assert!(size.1 <= 760.0, "clamped: {size:?}");
    // The main window is not a sized prompt.
    assert!(
        h.error(
            "fit_window",
            json!({ "width": 300.0, "height": 200.0, "viewportWidth": 300.0, "viewportHeight": 200.0 })
        )
            .contains("no window")
    );
    assert!(
        h.call(
            "fit_window",
            json!({ "width": -1.0, "height": 200.0, "viewportWidth": 300.0, "viewportHeight": 200.0 })
        )
            .is_err()
    );
    assert_eq!(
        h.ok("current_window", json!({})),
        Value::Null,
        "the main window has no window spec"
    );

    // Closing removes the window from the registry (cleanup).
    let registry = app.state::<WindowRegistry>();
    assert_eq!(registry.open_labels().len(), 2);
    windows::closed(&app, &label, true);
    assert!(registry.spec(&label).is_none());
    assert_eq!(registry.open_labels().len(), 1);

    // The settings are a view of the main window. A request for them, at
    // any page, shows the main window there and never creates a window.
    let pages = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = pages.clone();
    let listener = app.listen_any(windows::NAVIGATE_EVENT, move |event| {
        let page: String = serde_json::from_str(event.payload()).unwrap();
        seen.lock().unwrap().push(page);
    });
    let windows_open = count();
    for page in [
        json!("security"),
        json!("module:projects"),
        json!("../index.html"),
        Value::Null,
    ] {
        h.ok("open_window", json!({ "id": "app.settings", "page": page }));
    }
    assert_eq!(count(), windows_open, "no settings window");
    assert!(
        app.get_webview_window(&windows::label_for("app.settings"))
            .is_none()
    );
    app.unlisten(listener);
    assert_eq!(
        *pages.lock().unwrap(),
        [
            "settings:security",
            "settings:module:projects",
            "settings",
            "settings"
        ],
        "a page that is no page reference opens the settings as they were"
    );
    // Like before, the settings need the open configuration.
    h.ok("lock", json!({}));
    assert!(
        h.error("open_window", json!({ "id": "app.settings" }))
            .contains("locked")
    );
    h.unlock();
    assert_eq!(count(), windows_open);
}

// System-managed keys and sensitive operations. The agent's credential store
// is in memory and Touch ID is scripted; nothing real is touched.

fn status(h: &Harness) -> Value {
    h.ok("security_status", json!({}))
}

/// Waits until the agent opened the configuration with the system key and
/// the app attached to it.
fn wait_unlocked(h: &Harness) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let view = status(h);
        if view["unlocked"] == true {
            return view;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "not unlocked: {view}, agent: {}",
            h.ok("agent_status", json!({}))
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn agent_security(h: &Harness) -> Value {
    h.ok("agent_status", json!({}))["status"].clone()
}

#[test]
fn a_fresh_install_opens_without_a_password() {
    let paths = Harness::temp_paths();
    let keys = MemoryKeyStore::new();
    let (_runtime, _mock) = start_agent_with(&paths, Some(keys.clone()));
    let h = Harness::without_setup(paths);
    // The agent created the database with a key in the credential store;
    // the app opens it with the key from the agent.
    let view = wait_unlocked(&h);
    assert_eq!(view["protection"], "systemManaged");
    assert_eq!(view["database"], "encrypted");
    assert_eq!(view["verification"], "confirmationOnly");
    assert_eq!(view["policy"]["autoLock"], "never");
    assert_eq!(keys.ids().len(), 1);
    new_profile(&h, "Work");
    let launch = h.ok("launch_info", json!({}));
    assert_eq!(launch["encryption"]["passwordRequired"], false);

    // A second start of the app (the agent keeps running): no prompt.
    let again = Harness::without_setup(h.paths.clone());
    let view = status(&again);
    assert_eq!(view["unlocked"], true);
    assert_eq!(view["confirmationRequired"], false);
    assert_eq!(
        again.ok("list_profiles", json!({}))["profiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn sensitive_operations_need_a_fresh_authentication() {
    let export_password = generated_export_password();
    let paths = Harness::temp_paths();
    let keys = MemoryKeyStore::new();
    let (_runtime, _mock) = start_agent_with(&paths, Some(keys));
    let touch_id = Arc::new(Scripted::new(Some(Method::TouchId), false));
    let h = Harness::with_presence(paths, touch_id.clone());
    wait_unlocked(&h);
    assert_eq!(status(&h)["verification"], "touchId");
    let export = || {
        let path = h.paths.data_dir.join("all.deckpilot").display().to_string();
        h.call(
            "export_configuration",
            json!({ "request": { "path": path, "password": export_password, "confirmation": export_password, "profiles": null, "includeModuleSettings": true } }),
        )
    };
    assert_eq!(export().unwrap_err(), "authentication required");
    // A failed system check grants nothing.
    assert!(h.call("authenticate", json!({})).is_err());
    assert_eq!(export().unwrap_err(), "authentication required");
    touch_id
        .succeed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    h.ok("authenticate", json!({}));
    export().unwrap();
    // One authentication allows one operation.
    assert_eq!(export().unwrap_err(), "authentication required");
    assert_eq!(
        touch_id.prompts.load(std::sync::atomic::Ordering::SeqCst),
        2
    );

    // Ordinary work never asks.
    let profile = new_profile(&h, "Work");
    h.ok("set_active_profile", json!({ "profileId": profile }));
    assert_eq!(
        touch_id.prompts.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
}

#[test]
fn switching_between_password_and_system_key() {
    let paths = Harness::temp_paths();
    let keys = MemoryKeyStore::new();
    let h = Harness::new_on(paths);
    let (_runtime, _mock) = start_agent_with(&h.paths, Some(keys.clone()));
    h.unlock();
    let profile = new_profile(&h, "Work");
    assert_eq!(status(&h)["protection"], "password");
    assert_eq!(status(&h)["verification"], "password");

    // Sensitive: the current password is required first.
    assert_eq!(
        h.error("use_system_key", json!({})),
        "authentication required"
    );
    assert!(
        h.call("authenticate", json!({ "password": "wrong password" }))
            .is_err()
    );
    h.ok("authenticate", json!({ "password": PASSWORD }));
    let view = h.ok("use_system_key", json!({}));
    assert_eq!(view["protection"], "systemManaged");
    assert_eq!(view["unlocked"], true);
    assert_eq!(keys.ids().len(), 1);
    assert_eq!(agent_security(&h)["protection"], "systemManaged");
    assert!(
        h.error("unlock", json!({ "password": PASSWORD }))
            .contains("system key")
    );
    assert_eq!(
        h.ok("list_profiles", json!({}))["profiles"][0]["id"],
        json!(profile)
    );

    // Back to a password. Without system authentication on this computer,
    // the explicit confirmation is the authentication.
    assert_eq!(
        h.error(
            "use_password",
            json!({ "input": { "password": "another password", "confirmation": "another password" } })
        ),
        "authentication required"
    );
    h.ok("authenticate", json!({}));
    let view = h.ok(
        "use_password",
        json!({ "input": { "password": "another password", "confirmation": "another password" } }),
    );
    assert_eq!(view["protection"], "password");
    h.ok("lock", json!({}));
    assert!(h.call("unlock", json!({ "password": PASSWORD })).is_err());
    h.ok("unlock", json!({ "password": "another password" }));
    assert_eq!(
        h.ok("list_profiles", json!({}))["profiles"][0]["id"],
        json!(profile)
    );
    // The earlier system key is kept, not deleted.
    assert_eq!(keys.ids().len(), 1);
}

#[test]
fn a_locked_system_key_configuration_unlocks_with_the_system_check() {
    let paths = Harness::temp_paths();
    let keys = MemoryKeyStore::new();
    let (_runtime, _mock) = start_agent_with(&paths, Some(keys));
    let touch_id = Arc::new(Scripted::new(Some(Method::TouchId), true));
    let h = Harness::with_presence(paths, touch_id.clone());
    wait_unlocked(&h);
    let view = h.ok("lock", json!({}));
    assert_eq!(view["unlocked"], false);
    assert_eq!(view["lockReason"], "requested");
    // The app restarting meanwhile does not get the key.
    assert_eq!(status(&h)["unlocked"], false);

    touch_id
        .succeed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(h.call("system_unlock", json!({})).is_err());
    assert_eq!(agent_security(&h)["security"], "locked");
    touch_id
        .succeed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let view = h.ok("system_unlock", json!({}));
    assert_eq!(view["unlocked"], true);
    assert_eq!(
        touch_id.prompts.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
}

#[test]
fn policies_need_a_way_to_verify_the_user() {
    let paths = Harness::temp_paths();
    let (_runtime, _mock) = start_agent_with(&paths, Some(MemoryKeyStore::new()));
    let h = Harness::without_setup(paths);
    wait_unlocked(&h);
    // System key, no system authentication: locking would be pointless.
    let idle =
        json!({ "policy": { "autoLock": "idle15Minutes", "reauthentication": "sensitiveOnly" } });
    assert!(
        h.error("set_security_policy", idle.clone())
            .contains("does not offer")
    );

    // With a password, the user can be verified.
    let h = Harness::new();
    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    assert_eq!(
        h.error("set_security_policy", idle.clone()),
        "authentication required"
    );
    h.ok("authenticate", json!({ "password": PASSWORD }));
    let view = h.ok("set_security_policy", idle);
    assert_eq!(view["policy"]["autoLock"], "idle15Minutes");

    // Every launch: the next start asks again.
    h.ok("authenticate", json!({ "password": PASSWORD }));
    h.ok(
        "set_security_policy",
        json!({ "policy": { "autoLock": "idle15Minutes", "reauthentication": "everyLaunch" } }),
    );
    let state = h.window.state::<AppState>();
    let key = state.key().unwrap();
    state.detach();
    state.attach(key, false).unwrap();
    assert_eq!(status(&h)["confirmationRequired"], true);
    h.ok("confirm_identity", json!({ "password": PASSWORD }));
    assert_eq!(status(&h)["unlocked"], true);
}

#[test]
fn key_store_names_match_the_credential_store() {
    assert_eq!(
        crate::commands::security::key_store_name(),
        deckpilot_keystore::platform_store_name()
    );
}

#[test]
fn an_update_does_not_ask_for_anything_with_a_system_key() {
    let paths = Harness::temp_paths();
    let (_runtime, _mock) = start_agent_with(&paths, Some(MemoryKeyStore::new()));
    let h = Harness::without_setup(paths);
    wait_unlocked(&h);
    new_profile(&h, "Work");
    // The previous version was confirmed and recorded its launch.
    {
        use deckpilot_storage::ConfigStore as _;
        let state = h.window.state::<AppState>();
        let store = state.store().unwrap();
        store
            .set_setting("security.confirmedVersion", "0.3.0")
            .unwrap();
        store.record_launch("desktop", "0.3.0").unwrap();
    }
    // First start of the new version: the app gets the key from the agent.
    let again = Harness::without_setup(h.paths.clone());
    let view = status(&again);
    assert_eq!(view["unlocked"], true, "{view}");
    assert_eq!(view["confirmationRequired"], false);
    let launch = again.ok("launch_info", json!({}));
    assert_eq!(launch["launch"]["firstAfterUpdate"], true);
    assert_eq!(launch["encryption"]["passwordRequired"], false);
}

#[test]
fn a_missing_database_needs_an_explicit_decision() {
    let h = Harness::new();
    new_profile(&h, "Work");
    let state = h.window.state::<AppState>();
    state.detach();
    for suffix in ["", "-wal", "-shm"] {
        let mut path = h.paths.database.clone().into_os_string();
        path.push(suffix);
        let _ = std::fs::remove_file(path);
    }
    let view = status(&h);
    assert_eq!(view["database"], "missing");
    assert_eq!(view["databaseMissing"], true);
    // Neither a password setup nor an old key creates a new database.
    assert!(
        h.error(
            "setup_password",
            json!({ "input": { "password": PASSWORD, "confirmation": PASSWORD } })
        )
        .contains("missing")
    );
    assert!(!h.paths.database.exists());

    // Starting over moves the key file aside; then setup works again.
    h.ok("start_new_configuration", json!({}));
    let view = status(&h);
    assert_eq!(view["databaseMissing"], false);
    let aside = std::fs::read_dir(&h.paths.data_dir)
        .unwrap()
        .filter_map(Result::ok)
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("deckpilot.vault.orphaned-")
        });
    assert!(aside, "the old key file is kept");
    h.ok(
        "setup_password",
        json!({ "input": { "password": PASSWORD, "confirmation": PASSWORD } }),
    );
    assert_eq!(h.ok("list_profiles", json!({}))["profiles"], json!([]));
}

#[test]
fn the_screen_lock_option_needs_detection() {
    let h = Harness::new();
    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    assert_eq!(status(&h)["screenLockDetection"], false);
    h.ok("authenticate", json!({ "password": PASSWORD }));
    assert!(
        h.error(
            "set_security_policy",
            json!({ "policy": { "autoLock": "screenLock", "reauthentication": "sensitiveOnly" } })
        )
        .contains("cannot detect the screen lock")
    );
}

#[test]
fn every_deliberate_lock_needs_authentication_to_undo() {
    use crate::commands::security::lock_needs_authentication;
    use deckpilot_ipc::LockReason;
    for reason in [
        LockReason::Requested,
        LockReason::Idle,
        LockReason::Sleep,
        LockReason::ScreenLocked,
    ] {
        assert!(lock_needs_authentication(Some(reason)), "{reason:?}");
    }
    for reason in [LockReason::Startup, LockReason::KeyUnavailable] {
        assert!(!lock_needs_authentication(Some(reason)), "{reason:?}");
    }
    assert!(!lock_needs_authentication(None));
}

// Export and import through the real commands, between two installations.

/// A profile with projects, an action, a workflow and a layout with
/// bindings, written as the configuration studio would.
fn rich_profile(h: &Harness, name: &str) -> deckpilot_core::Profile {
    use deckpilot_core::{DeviceLayout, Profile};
    use deckpilot_storage::ConfigStore as _;
    let id = new_profile(h, name);
    h.ok(
        "create_project",
        json!({ "profileId": id, "project": { "key": "SHOP", "name": "Shop", "resources": { "repository": "shop.repository" } } }),
    );
    log_action(h, &id, "Announce", "{project.key}");
    let state = h.window.state::<AppState>();
    let store = state.store().unwrap();
    let mut profile: Profile = store.load_profile(id.parse().unwrap()).unwrap().unwrap();
    let action = profile.actions[0].id;
    profile
        .workflows
        .push(deckpilot_core::Workflow::new("Start").step(action, deckpilot_core::OnFailure::Stop));
    let layout = DeviceLayout::generate("Main", &models::stream_deck_mk2(), &profile);
    let layout_id = layout.id;
    assert!(
        !layout.pages[0].bindings.is_empty(),
        "the layout has bindings"
    );
    profile.layouts.push(layout);
    profile.activate_layout(layout_id).unwrap();
    store.save_profile(&profile).unwrap();
    profile
}

/// Exports everything to `file`, protected by `export_password`.
fn export_to(
    h: &Harness,
    file: &std::path::Path,
    password: Option<&str>,
    export_password: &str,
) -> Value {
    h.ok("authenticate", json!({ "password": password }));
    h.ok(
        "export_configuration",
        json!({ "request": { "path": file.display().to_string(), "password": export_password, "confirmation": export_password, "profiles": null, "includeModuleSettings": true, "includeAppSettings": true } }),
    )
}

fn database_is_encrypted(paths: &AgentPaths) -> bool {
    let header = std::fs::read(&paths.database).unwrap();
    !header.starts_with(b"SQLite format 3")
}

#[test]
fn a_system_key_installation_moves_to_a_password_installation() {
    use deckpilot_storage::ConfigStore as _;
    let export_password = generated_export_password();

    // Source: system-managed key, Touch ID.
    let source_paths = Harness::temp_paths();
    let source_keys = MemoryKeyStore::new();
    let (_source_runtime, _mock) = start_agent_with(&source_paths, Some(source_keys.clone()));
    let source = Harness::with_presence(
        source_paths,
        Arc::new(Scripted::new(Some(Method::TouchId), true)),
    );
    wait_unlocked(&source);
    let profile = rich_profile(&source, "Work");
    source.ok(
        "set_resource_binding",
        json!({ "key": "shop.repository", "kind": "directory", "value": "/source/machine/shop" }),
    );
    source.ok(
        "set_update_preferences",
        json!({ "preferences": { "mode": "downloadAndAsk", "automaticChecks": false, "checkIntervalHours": 48, "lastCheck": null } }),
    );
    let file = source.paths.data_dir.join("work.deckpilot");
    let result = export_to(&source, &file, None, &export_password);
    assert_eq!(result["profiles"], 1);
    let bytes = std::fs::read(&file).unwrap();
    assert_export_hides(
        &bytes,
        &export_password,
        &[
            r#""name":"Work""#,
            r#""key":"SHOP""#,
            "shop.repository",
            r#""mode":"downloadAndAsk""#,
        ],
        &["/source/machine/shop"],
    );
    assert_eq!(source_keys.ids().len(), 1);

    // Target: password protection, its own binding for the same resource.
    let target = Harness::new();
    target.ok(
        "set_resource_binding",
        json!({ "key": "shop.repository", "kind": "directory", "value": "/target/machine/shop" }),
    );
    assert!(
        target
            .error(
                "preview_import",
                json!({ "path": file.display().to_string(), "password": "wrong" })
            )
            .contains("password is wrong")
    );
    let preview = target.ok(
        "preview_import",
        json!({ "path": file.display().to_string(), "password": export_password }),
    );
    assert_eq!(
        preview["preview"]["settings"]["updates"]["mode"],
        "downloadAndAsk"
    );
    assert_eq!(preview["preview"]["missingResources"], json!([]));
    let summary = target.ok(
        "apply_import",
        json!({ "token": preview["token"], "options": { "profiles": [profile.id.to_string()], "moduleSettings": true, "appSettings": true } }),
    );
    assert_eq!(summary["settings"], json!(["updates"]));

    // Everything arrived as it was: projects, actions, workflows, layouts
    // and their bindings, with the same identifiers.
    let state = target.window.state::<AppState>();
    let imported = state
        .store()
        .unwrap()
        .load_profile(profile.id)
        .unwrap()
        .unwrap();
    assert_eq!(imported.projects, profile.projects);
    assert_eq!(imported.actions, profile.actions);
    assert_eq!(imported.workflows, profile.workflows);
    assert_eq!(imported.layouts, profile.layouts);
    assert_eq!(imported.active_layouts, profile.active_layouts);
    // This computer's binding is kept; the import is not activated.
    let machine = target.ok("get_machine_config", json!({}));
    assert_eq!(machine["bindings"][0]["value"], "/target/machine/shop");
    assert_eq!(
        target.ok("list_profiles", json!({}))["activeProfileId"],
        Value::Null
    );
    let updates = target.ok("update_state", json!({}));
    assert_eq!(updates["preferences"]["mode"], "downloadAndAsk");
    assert_eq!(updates["preferences"]["checkIntervalHours"], 48);
    // Still encrypted with the target's own protection; no plaintext or
    // temporary files were left.
    assert!(database_is_encrypted(&target.paths));
    assert_eq!(status(&target)["protection"], "password");
    let leftovers: Vec<_> = std::fs::read_dir(&target.paths.data_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp") || name.contains("unencrypted"))
        .collect();
    assert_eq!(leftovers, Vec::<String>::new());

    // And back: a password installation exports as well.
    let back = target.paths.data_dir.join("back.deckpilot");
    export_to(&target, &back, Some(PASSWORD), &export_password);
    assert!(back.exists());
    assert_eq!(source_keys.ids().len(), 1, "no credential was touched");
}

#[test]
fn replacing_with_selected_profiles() {
    let export_password = generated_export_password();
    let source = Harness::new();
    let home = rich_profile(&source, "Home");
    let work = rich_profile(&source, "Work 2");
    let file = source.paths.data_dir.join("both.deckpilot");
    export_to(&source, &file, Some(PASSWORD), &export_password);

    let target = Harness::new();
    let local = new_profile(&target, "Local");
    target.ok(
        "set_resource_binding",
        json!({ "key": "shop.repository", "kind": "directory", "value": "/target/shop" }),
    );
    let preview = target.ok(
        "preview_import",
        json!({ "path": file.display().to_string(), "password": export_password }),
    );
    assert_eq!(preview["preview"]["localProfiles"][0][0], json!(local));
    let summary = target.ok(
        "apply_import",
        json!({ "token": preview["token"], "options": { "mode": "replace", "profiles": [work.id.to_string()] } }),
    );
    assert_eq!(summary["removed"][0][1], "Local");
    let names: Vec<String> = target.ok("list_profiles", json!({}))["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["Work 2"]);
    assert!(!names.contains(&home.name));
    assert_eq!(
        target.ok("get_machine_config", json!({}))["bindings"][0]["value"],
        "/target/shop"
    );
}

#[test]
fn hostile_archives_are_rejected_without_changes() {
    let h = Harness::new();
    new_profile(&h, "Mine");
    let dir = &h.paths.data_dir;
    let oversized = dir.join("huge.deckpilot");
    std::fs::write(&oversized, vec![b' '; 33 * 1024 * 1024]).unwrap();
    assert!(
        h.error(
            "preview_import",
            json!({ "path": oversized.display().to_string(), "password": "x" })
        )
        .contains("too large")
    );
    let garbage = dir.join("garbage.deckpilot");
    std::fs::write(
        &garbage,
        br#"{"header":"{\"format\":\"deckpilot-configuration\"}","ciphertext":"AAAA"}"#,
    )
    .unwrap();
    assert!(
        h.call(
            "preview_import",
            json!({ "path": garbage.display().to_string(), "password": "x" })
        )
        .is_err()
    );
    // Applying without a preview, or with a made-up token, does nothing.
    assert!(
        h.call(
            "apply_import",
            json!({ "token": 12345, "options": { "profiles": [] } })
        )
        .is_err()
    );
    assert_eq!(
        h.ok("list_profiles", json!({}))["profiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_failed_import_changes_nothing_and_can_be_retried() {
    let export_password = generated_export_password();
    let source = Harness::new();
    rich_profile(&source, "Imported");
    let file = source.paths.data_dir.join("one.deckpilot");
    export_to(&source, &file, Some(PASSWORD), &export_password);

    let target = Harness::new();
    new_profile(&target, "Existing");
    let preview = |h: &Harness| {
        h.ok(
            "preview_import",
            json!({ "path": file.display().to_string(), "password": export_password }),
        )
    };
    let first = preview(&target);
    // Another connection holds the write lock: the import transaction cannot
    // be written and is rolled back as a whole.
    let key = target.window.state::<AppState>().key().unwrap();
    let blocker = deckpilot_storage::SqliteStore::open(
        &target.paths.database,
        &deckpilot_storage::Encryption::Key(key),
    )
    .unwrap();
    blocker
        .connection_for_tests()
        .execute_batch("BEGIN EXCLUSIVE;")
        .unwrap();
    assert!(
        target
            .call(
                "apply_import",
                json!({ "token": first["token"], "options": { "profiles": [first["preview"]["profiles"][0]["id"]], "moduleSettings": true } }),
            )
            .is_err()
    );
    blocker
        .connection_for_tests()
        .execute_batch("ROLLBACK;")
        .unwrap();
    drop(blocker);
    let names = |h: &Harness| -> Vec<String> {
        h.ok("list_profiles", json!({}))["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&target), ["Existing"]);
    // The file is unchanged and the import can simply be repeated.
    let second = preview(&target);
    target.ok(
        "apply_import",
        json!({ "token": second["token"], "options": { "profiles": [second["preview"]["profiles"][0]["id"]] } }),
    );
    assert_eq!(names(&target), ["Existing", "Imported"]);
}

#[test]
fn credentials_are_never_read_back_or_exported() {
    let export_password = generated_export_password();
    let source = Harness::new();
    new_profile(&source, "Work");
    let listed = source.ok(
        "set_credential",
        json!({ "id": "api.token", "description": "Staging API", "secret": "s3cret-value" }),
    );
    assert_eq!(listed[0]["id"], "api.token");
    assert_eq!(listed[0]["description"], "Staging API");
    assert!(!listed.to_string().contains("s3cret-value"));
    // A new description keeps the secret; an invalid id is refused.
    source.ok(
        "set_credential",
        json!({ "id": "api.token", "description": "Renamed", "secret": null }),
    );
    assert!(
        source
            .call(
                "set_credential",
                json!({ "id": "Bad Id", "description": "", "secret": "x" })
            )
            .is_err()
    );
    assert!(
        !source
            .ok("list_credentials", json!({}))
            .to_string()
            .contains("s3cret-value")
    );

    let file = source.paths.data_dir.join("credentials.deckpilot");
    export_to(&source, &file, Some(PASSWORD), &export_password);
    let target = Harness::new();
    let preview = target.ok(
        "preview_import",
        json!({ "path": file.display().to_string(), "password": export_password }),
    );
    let profile = preview["preview"]["profiles"][0]["id"].clone();
    target.ok(
        "apply_import",
        json!({ "token": preview["token"], "options": { "profiles": [profile], "moduleSettings": true, "appSettings": true } }),
    );
    assert_eq!(target.ok("list_credentials", json!({})), json!([]));

    source.ok("delete_credential", json!({ "id": "api.token" }));
    assert_eq!(source.ok("list_credentials", json!({})), json!([]));
}

fn png_base64(width: u32, height: u32, color: [u8; 3]) -> String {
    use base64::Engine as _;
    let png = deckpilot_render::frame_png(&deckpilot_device::Frame::filled(width, height, color))
        .unwrap();
    base64::engine::general_purpose::STANDARD.encode(png)
}

/// Text appearances are saved with the binding, checked, and previewed
/// with how the title comes out on the device; a scrolling title has its
/// frames (`docs/key-text.md`).
#[test]
#[allow(clippy::too_many_lines)] // One flow from saving to the frames.
fn text_appearances_are_saved_reported_and_scrolled() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let action = log_action(&h, &profile_id, "Hello", "hi");
    let mut layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Main", "generate": false }),
    );
    let page = layout["homePage"].clone();
    let binding = |label: &str, text: Value| {
        json!([{
            "control": { "kind": "key", "index": 0 },
            "trigger": { "type": "press" },
            "target": { "type": "action", "action": action["id"] },
            "label": label,
            "appearance": { "text": text },
        }])
    };
    // Out-of-range values are refused when saving.
    for bad in [
        json!({ "mode": "autoFit", "minSize": 2 }),
        json!({ "mode": "wrap", "maxLines": 0 }),
        json!({ "mode": "marquee", "speed": 9999 }),
    ] {
        layout["pages"][0]["bindings"] = binding("Deploy", bad.clone());
        let error = h
            .call(
                "save_layout",
                json!({ "profileId": profile_id, "layout": layout }),
            )
            .unwrap_err();
        assert!(error.as_str().is_some(), "{bad}: {error}");
    }
    // A text appearance that sets nothing is not stored.
    layout["pages"][0]["bindings"] = binding("Deploy", json!({}));
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    assert!(saved["pages"][0]["bindings"][0].get("appearance").is_none());

    let preview = |layout: &Value, key_pixels: Value| {
        h.ok(
            "preview_layout",
            json!({ "profileId": profile_id, "layout": layout, "pageId": page, "projectId": null,
                "render": true, "keyPixels": key_pixels }),
        )
    };
    // The default: wrapped, reported at the device's size.
    let plain = preview(&saved, Value::Null);
    assert_eq!(plain[0]["text"]["mode"], "wrap");
    assert_eq!(plain[0]["text"]["fits"], true);
    assert_eq!(plain[0]["text"]["lines"], 1);
    // Keys without a title have no report; without `render` none either.
    assert!(plain[1].get("text").is_none());
    let unrendered = h.ok(
        "preview_layout",
        json!({ "profileId": profile_id, "layout": saved, "pageId": page, "projectId": null }),
    );
    assert!(unrendered[0].get("text").is_none());

    // Auto fit that cannot fit at its minimum says so, at any preview size.
    layout["pages"][0]["bindings"] = binding(
        "Supercalifragilisticexpialidoc",
        json!({ "mode": "autoFit", "size": 14, "minSize": 10 }),
    );
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    assert_eq!(
        saved["pages"][0]["bindings"][0]["appearance"]["text"],
        json!({ "mode": "autoFit", "size": 14, "minSize": 10 })
    );
    for key_pixels in [Value::Null, json!(144)] {
        let failed = preview(&saved, key_pixels);
        assert_eq!(failed[0]["text"]["fits"], false);
        assert_eq!(failed[0]["text"]["truncated"], true);
        assert_eq!(failed[0]["text"]["fontSize"], 10.0);
    }
    // No frames for a title that does not scroll.
    let frames = |layout: &Value| {
        h.ok(
            "preview_marquee",
            json!({ "profileId": profile_id, "layout": layout, "pageId": page,
                "control": { "kind": "key", "index": 0 }, "projectId": null, "keyPixels": 144 }),
        )
    };
    assert_eq!(frames(&saved), Value::Null);

    // A marquee title wider than the key scrolls: reported, and one cycle
    // of frames at most 15 a second, pauses as single frames.
    layout["pages"][0]["bindings"] = binding(
        "Deploy the staging environment",
        json!({ "mode": "marquee", "speed": 30, "pause": 800 }),
    );
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    let report = &preview(&saved, Value::Null)[0]["text"];
    assert_eq!(report["needsScroll"], true);
    assert_eq!(report["fits"], true);
    let scrolling = frames(&saved);
    let list = scrolling["frames"].as_array().unwrap();
    assert!(list.len() > 10, "{}", list.len());
    let durations: Vec<u64> = list
        .iter()
        .map(|frame| frame["durationMs"].as_u64().unwrap())
        .collect();
    assert!(durations[0] >= 800, "the start pause: {durations:?}");
    assert!(
        *durations.last().unwrap() >= 700,
        "the end pause: {durations:?}"
    );
    assert!(
        durations[1..durations.len() - 1].iter().all(|ms| *ms >= 66),
        "{durations:?}"
    );
    let total: u64 = durations.iter().sum();
    let cycle = scrolling["cycleMs"].as_u64().unwrap();
    assert!(
        total.abs_diff(cycle) <= u64::try_from(list.len()).unwrap(),
        "{total} {cycle}"
    );
    // Each frame differs from the one before (unchanged ones are merged).
    for pair in list.windows(2) {
        assert_ne!(pair[0]["image"], pair[1]["image"]);
    }
    assert!(
        list[0]["image"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
}

#[test]
#[allow(clippy::too_many_lines)] // One flow from import to deletion.
fn icons_are_imported_shown_previewed_and_deleted() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let action = log_action(&h, &profile_id, "Hello", "hi");

    let icon = h.ok(
        "import_icon",
        json!({ "profileId": profile_id, "name": "Logo", "data": png_base64(600, 300, [200, 30, 30]) }),
    );
    assert_eq!(
        (icon["width"].clone(), icon["height"].clone()),
        (json!(256), json!(128))
    );
    assert!(
        icon["dataUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    // The same image again is the same icon.
    let again = h.ok(
        "import_icon",
        json!({ "profileId": profile_id, "name": "Logo 2", "data": png_base64(600, 300, [200, 30, 30]) }),
    );
    assert_eq!(again["id"], icon["id"]);
    // Wrong types, damaged and oversized files are refused.
    for data in [
        "R0lGODlhAQABAAAAACw=".to_owned(),
        "not base64!".to_owned(),
        "A".repeat(3 * 1024 * 1024),
    ] {
        assert!(
            h.call(
                "import_icon",
                json!({ "profileId": profile_id, "name": "x", "data": data }),
            )
            .is_err()
        );
    }
    let icons = h.ok("list_icons", json!({ "profileId": profile_id }));
    assert_eq!(icons.as_array().unwrap().len(), 1);

    let mut layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Main", "generate": false }),
    );
    let page = layout["homePage"].clone();
    let binding = |appearance: Value| {
        json!([{
            "control": { "kind": "key", "index": 0 },
            "trigger": { "type": "press" },
            "target": { "type": "action", "action": action["id"] },
            "appearance": appearance,
        }])
    };
    // Invalid colours and unknown icons are refused.
    layout["pages"][0]["bindings"] = binding(json!({ "background": "red" }));
    assert!(
        h.call(
            "save_layout",
            json!({ "profileId": profile_id, "layout": layout })
        )
        .is_err()
    );
    layout["pages"][0]["bindings"] =
        binding(json!({ "icon": { "id": "00000000-0000-4000-8000-000000000000" } }));
    let error = h
        .call(
            "save_layout",
            json!({ "profileId": profile_id, "layout": layout }),
        )
        .unwrap_err();
    assert!(error.as_str().unwrap().contains("icon"), "{error}");

    layout["pages"][0]["bindings"] = binding(json!({
        "background": "#102030",
        "fontSize": "large",
        "titleAlign": "top",
        "icon": { "id": icon["id"], "fit": "crop" }
    }));
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    assert_eq!(
        saved["pages"][0]["bindings"][0]["appearance"]["fontSize"],
        "large"
    );

    // Title typography: only the renderer's fonts; kept as written.
    let fonts = h.ok("title_fonts", json!({}));
    assert_eq!(fonts, json!([{ "id": "inter", "name": "Inter" }]));
    let mut typed = saved.clone();
    typed["pages"][0]["bindings"] = binding(json!({ "fontFamily": "comic-sans" }));
    let error = h
        .call(
            "save_layout",
            json!({ "profileId": profile_id, "layout": typed }),
        )
        .unwrap_err();
    assert!(error.as_str().unwrap().contains("comic-sans"), "{error}");
    typed["pages"][0]["bindings"] = binding(json!({
        "fontFamily": "inter", "bold": true, "italic": false, "underline": true
    }));
    let styled = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": typed }),
    );
    assert_eq!(
        styled["pages"][0]["bindings"][0]["appearance"],
        json!({ "fontFamily": "inter", "bold": true, "italic": false, "underline": true })
    );
    // Back to the key with the icon, for the rest of the test.
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": saved }),
    );

    // The preview carries the appearance, and on request the key image.
    let args = |render: Value| json!({ "profileId": profile_id, "layout": saved, "pageId": page, "projectId": null, "render": render });
    let faces = h.ok("preview_layout", args(json!(true)));
    assert_eq!(faces[0]["face"]["appearance"]["background"], "#102030");
    let image = faces[0]["image"].as_str().unwrap();
    assert!(image.starts_with("data:image/png;base64,"));
    // Empty keys are images too; without `render` there are none.
    assert!(faces[1]["image"].is_string());
    let plain = h.ok("preview_layout", args(Value::Null));
    assert!(plain[0].get("image").is_none());

    // Key labels (docs/key-text.md, "Labels"): the preview's faces carry
    // the resolved labels and, with `render`, the renderer's boxes in
    // canvas units, the same at the preview's size; keys without labels
    // carry neither.
    assert!(faces[0].get("labelBoxes").is_none());
    assert!(faces[0]["face"].get("labels").is_none());
    let mut labelled = saved.clone();
    labelled["pages"][0]["bindings"] = binding(json!({
        "background": "#102030",
        "labels": [
            { "id": "ribbon", "text": "{profile}", "position": { "mode": "anchored", "to": "bottom" } },
            { "id": "tag", "text": "v2", "position": { "mode": "preset", "at": "topLeft" } },
            { "id": "off", "text": "off", "enabled": false }
        ]
    }));
    let draft = |pixels: Value| json!({ "profileId": profile_id, "layout": labelled, "pageId": page, "projectId": null, "render": true, "keyPixels": pixels });
    let native = h.ok("preview_layout", draft(Value::Null));
    let face_labels = native[0]["face"]["labels"].as_array().unwrap();
    assert_eq!(face_labels.len(), 2, "the disabled label is not shown");
    assert_eq!(face_labels[1]["text"], "v2");
    let boxes = native[0]["labelBoxes"].as_array().unwrap();
    assert_eq!(boxes.len(), 2);
    assert_eq!(boxes[0]["id"], "ribbon");
    assert_eq!(boxes[0]["canvas"], json!({ "width": 72.0, "height": 72.0 }));
    assert_eq!(boxes[0]["width"], 72.0);
    let large = h.ok("preview_layout", draft(json!(144)));
    assert_eq!(large[0]["labelBoxes"], native[0]["labelBoxes"]);
    // A template that shows a run's value is refused when saving.
    labelled["pages"][0]["bindings"] = binding(json!({
        "labels": [{ "id": "bad", "text": "{{ steps.fetch.output.token }}" }]
    }));
    let error = h
        .call(
            "save_layout",
            json!({ "profileId": profile_id, "layout": labelled }),
        )
        .unwrap_err();
    assert!(error.to_string().contains("never shows"), "{error}");

    // Without `keyPixels` the image has the device's own size (72 x 72 on
    // an MK.2); with it, the size the app shows the key at (CSS pixels
    // times the display's pixel ratio), drawn at that size rather than
    // scaled up. The imported icon is kept at every size.
    let png_size = |url: &Value| {
        use base64::Engine as _;
        let data = url
            .as_str()
            .unwrap()
            .strip_prefix("data:image/png;base64,")
            .unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        deckpilot_core::appearance::png_dimensions(&bytes).unwrap()
    };
    let pixels = |key_pixels: Value| {
        h.ok(
            "preview_layout",
            json!({ "profileId": profile_id, "layout": saved, "pageId": page, "projectId": null,
                "render": true, "keyPixels": key_pixels }),
        )
    };
    assert_eq!(png_size(&faces[0]["image"]), (72, 72));
    assert_eq!(png_size(&pixels(Value::Null)[0]["image"]), (72, 72));
    let sharp = pixels(json!(204));
    assert_eq!(png_size(&sharp[0]["image"]), (204, 204));
    assert_eq!(png_size(&sharp[1]["image"]), (204, 204), "empty keys too");
    assert_eq!(
        sharp[0]["face"], faces[0]["face"],
        "the same face at every size"
    );
    // Out-of-range requests are clamped.
    assert_eq!(png_size(&pixels(json!(4))[0]["image"]), (16, 16));
    assert_eq!(png_size(&pixels(json!(100_000))[0]["image"]), (512, 512));

    // With the live states the agent reported, the key shows its state as
    // the device does; stale states are marked; other keys are unchanged.
    let live = |connected: bool, snapshot: Value| {
        json!({ "profileId": profile_id, "layout": saved, "pageId": page, "projectId": null,
            "render": true, "live": { "connected": connected, "states": [
                { "action": action["id"], "snapshot": snapshot }
            ] } })
    };
    let ready = json!({ "type": "ready", "state": { "detail": "23%", "indicator": "warning" } });
    let current = h.ok("preview_layout", live(true, ready.clone()));
    assert_eq!(current[0]["face"]["detail"], "23%");
    assert_eq!(current[0]["face"]["indicator"], "warning");
    assert_ne!(current[0]["image"], faces[0]["image"]);
    assert_eq!(current[1]["image"], faces[1]["image"]);
    let stale = h.ok("preview_layout", live(false, ready));
    assert_eq!(stale[0]["face"]["detail"], "23%");
    assert_eq!(stale[0]["face"]["indicator"], "unknown");
    let unknown = h.ok("preview_layout", live(false, json!({ "type": "loading" })));
    assert_eq!(unknown[0]["face"]["detail"], "\u{2014}");
    let loading = h.ok("preview_layout", live(true, json!({ "type": "loading" })));
    assert_eq!(loading[0]["face"]["indicator"], "loading");
    assert!(loading[0]["face"].get("detail").is_none());

    // An icon in use stays.
    assert!(
        h.call(
            "delete_icon",
            json!({ "profileId": profile_id, "iconId": icon["id"] })
        )
        .is_err()
    );
    let mut cleared = saved.clone();
    cleared["pages"][0]["bindings"] = binding(json!({}));
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": cleared }),
    );
    // A default appearance is not stored.
    assert!(saved["pages"][0]["bindings"][0].get("appearance").is_none());
    h.ok(
        "delete_icon",
        json!({ "profileId": profile_id, "iconId": icon["id"] }),
    );
    let icons = h.ok("list_icons", json!({ "profileId": profile_id }));
    assert_eq!(icons, json!([]));
}

#[test]
#[allow(clippy::too_many_lines)] // One flow through the page commands.
fn pages_are_ordered_moved_and_copied() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let create = |name: &str| {
        h.ok(
            "create_layout",
            json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": name, "generate": false }),
        )
    };
    let mut main = create("Main");
    let second = create("Second");
    let home = main["homePage"].clone();
    let (tools, git) = (
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
    );
    // An old-style layout: folders only through openPage bindings, and Git
    // has no Back key.
    main["pages"][0]["bindings"] = json!([
        { "control": { "kind": "key", "index": 1 }, "trigger": { "type": "press" }, "target": { "type": "openPage", "page": tools } }
    ]);
    main["pages"].as_array_mut().unwrap().extend([
        json!({ "id": tools, "name": "Tools", "bindings": [
            { "control": { "kind": "key", "index": 0 }, "trigger": { "type": "press" }, "target": { "type": "back" } },
            { "control": { "kind": "key", "index": 1 }, "trigger": { "type": "press" }, "target": { "type": "openPage", "page": git } }
        ]}),
        json!({ "id": git, "name": "Git", "bindings": [] }),
    ]);
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": main }),
    );
    // Saved without edits: no parents are added.
    assert!(!saved.to_string().contains("parent"));
    assert!(saved.get("explicitTree").is_none());

    let tree = h.ok("page_tree", json!({ "layout": saved }));
    let node = |id: &str| {
        tree["pages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(node(tools)["parent"], home);
    assert_eq!(node(git)["parent"], tools);
    assert_eq!(node(git)["depth"], 2);
    assert_eq!(node(git)["stored"], false);
    // Saving gave the folders without a Back setting the reserved Back
    // (their first key is free): the protected key, no automatic one, no
    // warning.
    assert_eq!(saved["pages"][2]["back"], json!({ "position": "reserved" }));
    assert_eq!(node(git)["automaticBack"], Value::Null);
    assert_eq!(node(git)["systemBack"]["index"], 0);
    assert_eq!(tree["pages"][0]["systemBack"], Value::Null);
    assert_eq!(tree["warnings"].as_array().unwrap().len(), 0);

    let layout_id = saved["id"].clone();
    // Reordering needs every page once and stores the tree.
    assert!(
        h.call(
            "reorder_pages",
            json!({ "profileId": profile_id, "layoutId": layout_id, "order": [home, git] }),
        )
        .is_err()
    );
    let reordered = h.ok(
        "reorder_pages",
        json!({ "profileId": profile_id, "layoutId": layout_id, "order": [git, home, tools] }),
    );
    assert_eq!(reordered["pages"][0]["id"], git);
    assert_eq!(reordered["explicitTree"], true);
    assert_eq!(reordered["pages"][0]["parent"], tools);

    // A cycle is refused, also through save_layout.
    assert!(
        h.call(
            "move_page",
            json!({ "profileId": profile_id, "layoutId": layout_id, "pageId": tools, "parentId": git }),
        )
        .is_err()
    );
    let mut cyclic = reordered.clone();
    cyclic["pages"][2]["parent"] = json!(git);
    assert!(
        h.call(
            "save_layout",
            json!({ "profileId": profile_id, "layout": cyclic })
        )
        .is_err()
    );

    // Copy Tools (with Git) to the other layout.
    let copied = h.ok(
        "copy_page",
        json!({ "profileId": profile_id, "layoutId": layout_id, "pageId": tools, "targetLayoutId": second["id"] }),
    );
    assert_ne!(copied["page"], tools);
    let target = copied["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == second["id"])
        .unwrap()
        .clone();
    assert_eq!(target["pages"].as_array().unwrap().len(), 3);

    // Move Tools within its layout to the top level, then to the other
    // layout: the key that opened it goes with it.
    let moved = h.ok(
        "move_page",
        json!({ "profileId": profile_id, "layoutId": layout_id, "pageId": tools }),
    );
    assert_eq!(moved["removedKeys"], 0);
    let moved = h.ok(
        "move_page",
        json!({ "profileId": profile_id, "layoutId": layout_id, "pageId": tools, "targetLayoutId": second["id"] }),
    );
    assert_eq!(moved["page"], tools);
    assert_eq!(moved["removedKeys"], 1);
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    let layouts = view["profile"]["layouts"].as_array().unwrap();
    assert_eq!(layouts[0]["pages"].as_array().unwrap().len(), 1);
    assert_eq!(layouts[1]["pages"].as_array().unwrap().len(), 5);
    // The home page stays.
    assert!(
        h.call(
            "move_page",
            json!({ "profileId": profile_id, "layoutId": layout_id, "pageId": home, "targetLayoutId": second["id"] }),
        )
        .is_err()
    );
}

#[test]
fn restarting_the_agent_never_ends_running_workflows_silently() {
    let h = Harness::new();
    let profile = h.ok(
        "create_profile",
        json!({ "name": "Work", "description": "" }),
    );
    let profile_id = profile["id"].as_str().unwrap().to_owned();
    let wait = h.ok(
        "create_action",
        json!({
            "profileId": profile_id,
            "action": {
                "name": "Wait",
                "actionType": "general.wait",
                "parameters": { "seconds": { "type": "integer", "value": 60 } }
            }
        }),
    );
    let workflow = h.ok(
        "save_workflow",
        json!({ "profileId": profile_id, "workflow": {
            "id": deckpilot_core::WorkflowId::new(), "name": "Long", "steps": [],
            "graph": { "version": 1,
                "nodes": [
                    {"id": "start", "type": "trigger"},
                    {"id": "wait", "type": "action", "action": wait["id"]}
                ],
                "edges": [{"from": "start", "to": "wait"}] }
        } }),
    );
    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| {
        s["running"] == true && s["status"]["activeProfile"]["name"] == "Work"
    });
    let execution = h.ok(
        "start_workflow",
        json!({ "profileId": profile_id, "workflowId": workflow["id"] }),
    );
    let status = wait_for(&h, |s| s["status"]["runningExecutions"] == 1);
    assert_eq!(status["protocol"], deckpilot_ipc::PROTOCOL_VERSION);
    assert!(
        status["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("backgroundExecutions"))
    );

    // Without confirmation the restart is refused and the run goes on.
    let refused = h.error("restart_agent", json!({}));
    assert!(refused.contains("1 workflow is running"), "{refused}");
    wait_for(&h, |s| {
        s["running"] == true && s["status"]["runningExecutions"] == 1
    });

    h.ok(
        "cancel_execution",
        json!({ "executionId": execution["id"] }),
    );
    wait_for(&h, |s| s["status"]["runningExecutions"] == 0);
}

/// Contexts are advisory (`docs/action-contexts.md`): saving a Multi
/// Action with a deck step, or a layout with Log on a key, reports the use
/// (new, then stored) and saves; nothing is refused.
#[test]
fn saving_reports_uses_outside_their_contexts_and_refuses_none() {
    let h = Harness::new();
    let profile = h.ok(
        "create_profile",
        json!({ "name": "Work", "description": "" }),
    );
    let profile_id = profile["id"].as_str().unwrap().to_owned();
    let action = |name: &str, action_type: &str, parameters: Value| {
        h.ok(
            "create_action",
            json!({ "profileId": profile_id, "action": {
                "name": name, "actionType": action_type, "parameters": parameters
            } }),
        )["id"]
            .clone()
    };
    let next = action("Next", "deck.next-page", json!({}));
    let log = action(
        "Log",
        "general.log",
        json!({ "message": { "type": "text", "value": "hi" } }),
    );
    let workflow = json!({
        "id": deckpilot_core::WorkflowId::new(), "name": "Steps",
        "steps": [{ "action": next }, { "action": log }]
    });
    let saved = h.ok(
        "save_workflow",
        json!({ "profileId": profile_id, "workflow": workflow }),
    );
    assert_eq!(saved["name"], "Steps");
    assert_eq!(
        saved["contextIssues"],
        json!([{
            "site": { "kind": "step", "index": 0 },
            "action": next,
            "reason": { "type": "contextUnsupported", "context": "sequence", "supported": ["key", "gesture"] },
            "stored": false
        }])
    );
    // Saved again: the step is stored now.
    let again = h.ok(
        "save_workflow",
        json!({ "profileId": profile_id, "workflow": workflow }),
    );
    assert_eq!(again["contextIssues"][0]["stored"], true);

    let mut layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": models::STREAM_DECK_MK2_ID, "name": "Keys", "generate": false }),
    );
    layout["pages"][0]["bindings"] = json!([{
        "control": { "kind": "key", "index": 0 },
        "trigger": { "type": "press" },
        "target": { "type": "action", "action": log }
    }]);
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    assert!(saved.get("incompatible").is_none(), "{saved}");
    assert_eq!(saved["contextIssues"][0]["site"]["kind"], "binding");
    assert_eq!(saved["contextIssues"][0]["reason"]["context"], "key");
    assert_eq!(saved["contextIssues"][0]["stored"], false);
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(
        view["profile"]["layouts"][0]["pages"][0]["bindings"][0]["target"]["action"],
        log
    );
    // The built-ins say where they make sense; Wait is deprecated.
    let types = h.ok("list_action_types", json!({}));
    let of = |id: &str| {
        types
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        of("general.log")["contexts"],
        json!(["sequence", "workflow"])
    );
    assert_eq!(of("deck.page-indicator")["contexts"], json!(["display"]));
    assert_eq!(of("general.wait")["deprecated"], true);
}

/// The Calls commands (protocol 19) with the same argument shapes as
/// `api.ts`: without an agent the page is told to start it; a running agent
/// has the capability, and while Calls is not installed (no build installs
/// it yet) it says so and refuses the changes.
#[test]
fn calls_commands_reach_the_agent_and_say_when_calls_is_not_installed() {
    let h = Harness::new();
    new_profile(&h, "Work");
    let error = h.error("get_calls_status", json!({}));
    assert!(
        error.contains("start the DeckPilot agent to see Calls"),
        "{error}"
    );

    let (_runtime, _mock, _agent) = launch_agent(&h.paths, None);
    h.unlock();
    wait_for(&h, |s| s["running"] == true);
    let status = h.ok("agent_status", json!({}));
    assert!(
        status["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("calls"))
    );
    let calls = h.ok("get_calls_status", json!({}));
    assert_eq!(calls["installed"], false);
    let device = json!({ "model": "elgato.streamdeck.mk2", "serial": "A" });
    let refused = h.error(
        "set_calls_overlay",
        json!({ "device": device, "on": false }),
    );
    assert!(refused.contains("Calls is not installed"), "{refused}");
    let refused = h.error(
        "restore_calls_layout",
        json!({ "model": "elgato.streamdeck.mk2", "copyName": "Calls (my version)" }),
    );
    assert!(
        refused.contains("Calls is not installed") || refused.contains("locked"),
        "{refused}"
    );
    let back = json!({
        "mode": { "kind": "timer", "seconds": 20 },
        "onFailure": "resume",
        "onCancel": "stay",
        "allDevices": false,
    });
    let refused = h.error(
        "set_calls_back_to_work",
        json!({ "model": "elgato.streamdeck.mk2", "back": back }),
    );
    assert!(refused.contains("Calls is not installed"), "{refused}");
    let out_of_range = json!({
        "mode": { "kind": "timer", "seconds": 3 },
        "onFailure": "resume",
        "onCancel": "stay",
        "allDevices": false,
    });
    let refused = h.error(
        "set_calls_back_to_work",
        json!({ "model": "elgato.streamdeck.mk2", "back": out_of_range }),
    );
    assert!(
        refused.contains("the timer is 5 to 600 seconds"),
        "{refused}"
    );
    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);
}

/// The work session commands (protocol 8) against a real agent: state,
/// settings, history, notices and the `agent-work-session` event. The
/// session is operated from the "key" (the agent's test entry point):
/// there is no command for it (D11).
#[allow(clippy::too_many_lines)] // One session, followed through.
#[test]
fn the_work_session_is_read_and_configured_through_the_agent() {
    use deckpilot_agent::{WorkSessionOperation, WorkSessionOutcome};
    use deckpilot_core::gesture::Gesture;
    use tauri::Listener;

    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    h.ok("set_active_profile", json!({ "profileId": profile_id }));
    let start = h.ok(
        "save_workflow",
        json!({ "profileId": profile_id, "workflow": {
            "id": deckpilot_core::WorkflowId::new(), "name": "Prepare", "steps": [],
            "graph": { "version": 1, "nodes": [{"id": "start", "type": "trigger"}], "edges": [] }
        } }),
    );

    // Without an agent the page is told to start it.
    let error = h.error("get_work_session", json!({}));
    assert!(error.contains("start the DeckPilot agent"), "{error}");

    let (runtime, _mock, agent) = launch_agent(&h.paths, None);
    h.unlock();
    wait_for(&h, |s| {
        s["running"] == true && s["status"]["activeProfile"]["name"] == "Work"
    });
    let status = h.ok("agent_status", json!({}));
    assert!(
        status["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("workSession"))
    );
    // The page appears: the backend reports the module and its page.
    let modules = h.ok("list_modules", json!({}));
    let module = modules
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "work-session")
        .unwrap()
        .clone();
    assert_eq!(module["enabled"], true);
    assert_eq!(module["actionTypes"], json!([]));
    assert_eq!(module["pages"][0]["id"], "work-session");

    let idle = h.ok("get_work_session", json!({}));
    assert_eq!(idle["state"], "idle");
    assert!(idle["asOfMs"].as_i64().unwrap() > 0);

    // Settings: defaults, then saved; a field the agent does not store is
    // refused rather than dropped.
    let defaults = h.ok(
        "get_work_session_settings",
        json!({ "profileId": profile_id }),
    );
    assert_eq!(
        defaults,
        json!({
            "profile": profile_id,
            "startWorkflow": null,
            "verificationWorkflow": null,
            "approvalTtlSeconds": 600,
            "reviewGapSeconds": 900,
            "elapsedFormat": "minutes",
            "confirmWindowMs": 5000,
            "countFrom": "press",
            "verifyGesture": "longPress",
        })
    );
    let settings = json!({
        "startWorkflow": start["id"],
        "verificationWorkflow": null,
        "approvalTtlSeconds": 300,
        "reviewGapSeconds": 600,
        "elapsedFormat": "seconds",
        "confirmWindowMs": 8000,
        "countFrom": "started",
        "verifyGesture": "doubleClick",
    });
    let mut with_timings = settings.clone();
    with_timings["doubleClickMs"] = json!(250);
    assert!(
        h.call(
            "save_work_session_settings",
            json!({ "profileId": profile_id, "settings": with_timings }),
        )
        .is_err()
    );
    let invalid = h.error(
        "save_work_session_settings",
        json!({ "profileId": profile_id, "settings": {
            "startWorkflow": null, "verificationWorkflow": start["id"],
            "approvalTtlSeconds": 300, "reviewGapSeconds": 600, "elapsedFormat": "minutes",
        } }),
    );
    assert!(invalid.contains("canFinish"), "{invalid}");
    let saved = h.ok(
        "save_work_session_settings",
        json!({ "profileId": profile_id, "settings": settings }),
    );
    assert_eq!(saved["startWorkflow"], start["id"]);
    assert_eq!(saved["elapsedFormat"], "seconds");
    assert_eq!(
        (
            &saved["confirmWindowMs"],
            &saved["countFrom"],
            &saved["verifyGesture"]
        ),
        (&json!(8000), &json!("started"), &json!("doubleClick"))
    );
    assert!(saved["updatedAtMs"].as_i64().is_some());
    let mut too_short = settings.clone();
    too_short["confirmWindowMs"] = json!(1000);
    let refused = h.error(
        "save_work_session_settings",
        json!({ "profileId": profile_id, "settings": too_short }),
    );
    assert!(refused.contains("confirmation window"), "{refused}");
    // What the page got back can be sent again as it is.
    h.ok(
        "save_work_session_settings",
        json!({ "profileId": profile_id, "settings": saved }),
    );
    assert_eq!(
        h.ok(
            "get_work_session_settings",
            json!({ "profileId": profile_id }),
        )["approvalTtlSeconds"],
        300
    );

    // The key starts a session; the app hears of it.
    let (sender, received) = std::sync::mpsc::channel::<Value>();
    let app = h.window.app_handle().clone();
    app.listen(crate::agent::WORK_SESSION_EVENT, move |event| {
        let _ = sender.send(serde_json::from_str(event.payload()).unwrap());
    });
    crate::agent::spawn_bridge(app, h.paths.clone());
    std::thread::sleep(std::time::Duration::from_millis(300));
    let started = runtime.block_on(agent.work_session_operation(
        WorkSessionOperation::Start,
        Gesture::Click,
        None,
    ));
    assert_eq!(started, Some(WorkSessionOutcome::Applied));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let working = loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let snapshot = received.recv_timeout(left).expect("agent-work-session");
        if snapshot["state"] == "working" {
            break snapshot;
        }
    };
    let session = working["session"].as_str().unwrap().to_owned();
    let current = h.ok("get_work_session", json!({}));
    assert_eq!(current["state"], "working");
    assert_eq!(current["session"], session.as_str());

    let history = h.ok("list_work_sessions", json!({ "limit": 10 }));
    assert_eq!(history.as_array().unwrap().len(), 1);
    assert_eq!(history[0]["session"], session.as_str());
    assert_eq!(history[0]["state"], "working");
    assert_eq!(history[0]["intervals"].as_array().unwrap().len(), 1);
    assert_eq!(
        h.ok(
            "list_work_sessions",
            json!({ "limit": 10, "before": history[0]["requestedAtMs"] }),
        ),
        json!([])
    );
    assert!(h.call("list_work_sessions", json!({ "limit": 0 })).is_err());
    let missing = h.error(
        "resolve_work_session_review",
        json!({ "session": session, "review": 1, "count": false }),
    );
    assert!(missing.contains("no such review"), "{missing}");
    let cleared = h.ok("clear_work_session_notices", json!({ "session": session }));
    assert_eq!(cleared["state"], "working");
    let cleared = h.ok("clear_work_session_notices", json!({ "session": null }));
    assert_eq!(cleared["state"], "working");

    // Work sessions cannot be turned off while one is active.
    let refused = h.error(
        "set_module_enabled",
        json!({ "moduleId": "work-session", "enabled": false }),
    );
    assert!(refused.contains("a work session is active"), "{refused}");

    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);
}

// One scenario through every step of the safe deletion.
#[allow(clippy::too_many_lines)]
#[test]
fn referenced_actions_are_replaced_or_unbound_before_they_are_deleted() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let hello = log_action(&h, &profile_id, "Hello", "hi");
    let other = log_action(&h, &profile_id, "Other", "ho");
    let ids = json!({ "profileId": profile_id, "actionId": hello["id"] });

    // Used on a key, in a step workflow and in a graph node of a workflow
    // with a trigger.
    let mut layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Main", "generate": false }),
    );
    layout["pages"][0]["bindings"] = json!([{
        "control": { "kind": "key", "index": 0 },
        "trigger": { "type": "press" },
        "target": { "type": "action", "action": hello["id"] }
    }]);
    let layout = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    h.ok(
        "save_workflow",
        json!({
            "profileId": profile_id,
            "workflow": {
                "id": "00000000-0000-4000-8000-000000000001",
                "name": "Steps",
                "steps": [{ "action": hello["id"], "onFailure": "stop" }]
            }
        }),
    );
    let policy = json!({ "onError": "stop", "retry": { "attempts": 0, "backoffMs": 0 } });
    h.ok(
        "save_workflow",
        json!({
            "profileId": profile_id,
            "workflow": {
                "id": "00000000-0000-4000-8000-000000000002",
                "name": "Morning",
                "steps": [],
                "triggers": [{ "type": "schedule", "schedule": { "every": "daily", "at": "09:00" } }],
                "graph": {
                    "version": 1,
                    "nodes": [
                        { "id": "start", "type": "trigger", "position": { "x": 0, "y": 0 } },
                        { "id": "say", "label": "Say hello", "type": "action", "action": hello["id"],
                          "policy": policy, "position": { "x": 200, "y": 0 } }
                    ],
                    "edges": [{ "from": "start", "port": "out", "to": "say" }]
                }
            }
        }),
    );

    let references = h.ok("action_references", ids.clone());
    let sites: Vec<&Value> = references
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["site"])
        .collect();
    let kinds: Vec<&str> = sites.iter().map(|s| s["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["binding", "step", "node", "trigger"]);
    assert_eq!(references[0]["ownerName"], "Main");
    assert_eq!(references[2]["detail"], "Say hello");
    let (binding, step, node, trigger) = (sites[0], sites[1], sites[2], sites[3]);

    // Deleting is refused while anything uses it, and changes nothing.
    let refused = h.error("delete_action", ids.clone());
    assert!(refused.contains("still used in 4 place(s)"), "{refused}");
    assert_eq!(h.ok("action_references", ids.clone()), references);

    // A graph node cannot be unbound; a trigger is never changed itself.
    let sites_of = |list: &[&Value]| json!({ "type": "sites", "sites": list });
    let error = h.error(
        "unbind_action_references",
        json!({ "profileId": profile_id, "actionId": hello["id"], "selection": sites_of(&[node]) }),
    );
    assert!(error.contains("cannot be unbound"), "{error}");
    let error = h.error(
        "replace_action_references",
        json!({ "profileId": profile_id, "actionId": hello["id"], "replacement": other["id"],
                "selection": sites_of(&[trigger]) }),
    );
    assert!(error.contains("trigger"), "{error}");
    assert_eq!(h.ok("action_references", ids.clone()), references);

    // Replace the step and the node, unbind the key.
    let change = h.ok(
        "replace_action_references",
        json!({ "profileId": profile_id, "actionId": hello["id"], "replacement": other["id"],
                "selection": sites_of(&[step, node]) }),
    );
    assert_eq!(change["changed"], json!([step, node]));
    // Same action type: nothing was cleared.
    assert_eq!(change["clearedSettings"], json!([]));
    let change = h.ok(
        "unbind_action_references",
        json!({ "profileId": profile_id, "actionId": hello["id"], "selection": sites_of(&[binding]) }),
    );
    assert_eq!(change["changed"], json!([binding]));

    assert_eq!(h.ok("action_references", ids.clone()), json!([]));
    h.ok("delete_action", ids);

    // The other action now has the step, the node and with it the trigger;
    // the key is empty.
    let moved = h.ok(
        "action_references",
        json!({ "profileId": profile_id, "actionId": other["id"] }),
    );
    let kinds: Vec<&str> = moved
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["site"]["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["step", "node", "trigger"]);
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    let page = view["profile"]["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == layout["id"])
        .unwrap()["pages"][0]
        .clone();
    assert_eq!(page["bindings"], json!([]));
}

#[test]
fn the_variable_picker_reads_catalog_and_previews_from_the_agent() {
    let h = Harness::new();
    let profile = h.ok(
        "create_profile",
        json!({ "name": "Work", "description": "" }),
    );
    let context = json!({ "profile": profile["id"] });
    let items = json!([
        { "reference": "system.profile.current.name" },
        { "reference": "shared.nothing.here" },
        { "reference": "not a reference" },
    ]);

    // Without an agent there are no values; the picker shows metadata only.
    for (cmd, args) in [
        (
            "list_variables",
            json!({ "context": context, "filter": {} }),
        ),
        (
            "preview_references",
            json!({ "context": context, "items": items }),
        ),
    ] {
        let error = h.error(cmd, args);
        assert!(error.starts_with("not supported"), "{cmd}: {error}");
    }

    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| s["running"] == true);

    let entries = h.ok(
        "list_variables",
        json!({ "context": context, "filter": { "groups": ["system"] } }),
    );
    let entries = entries.as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["reference"] == "system.platform" && e.get("value").is_none()),
        "{entries:?}"
    );
    assert!(entries.iter().all(|e| e["group"] == "system"));
    // The filter is optional.
    assert!(
        h.ok("list_variables", json!({ "context": context }))
            .as_array()
            .is_some()
    );

    let previews = h.ok(
        "preview_references",
        json!({ "context": context, "items": items }),
    );
    let previews = previews.as_array().unwrap();
    assert_eq!(previews.len(), 3);
    assert_eq!(previews[0]["reference"], "system.profile.current.name");
    assert_eq!(previews[0]["status"]["status"], "resolved");
    assert_eq!(previews[0]["status"]["value"]["value"], "Work");
    assert_eq!(previews[1]["status"]["status"], "missing");
    assert_eq!(previews[2]["status"]["status"], "invalid");

    assert_eq!(
        h.ok(
            "preview_references",
            json!({ "context": context, "items": [] })
        ),
        json!([])
    );
    let many: Vec<Value> = (0..=deckpilot_ipc::MAX_PREVIEW_ITEMS)
        .map(|_| json!({ "reference": "system.platform" }))
        .collect();
    let error = h.error(
        "preview_references",
        json!({ "context": context, "items": many }),
    );
    assert!(error.contains("at most"), "{error}");

    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);
}

// One scenario through the Shared Variables page's commands.
#[allow(clippy::too_many_lines)]
#[test]
fn shared_variables_are_managed_without_revealing_secrets() {
    let h = Harness::new();
    let work = new_profile(&h, "Work");
    let home = new_profile(&h, "Home");
    let shop = h.ok(
        "create_project",
        json!({ "profileId": work, "project": { "key": "SHOP", "name": "Shop" } }),
    );
    let other = h.ok(
        "create_project",
        json!({ "profileId": home, "project": { "key": "GARDEN", "name": "Garden" } }),
    );

    let root = json!({
        "key": "paths.root",
        "label": "Code root",
        "valueType": { "type": "string" },
        "scopes": ["global", "project"],
        "default": { "type": "string", "value": "~" }
    });
    h.ok("save_shared_variable", json!({ "definition": root }));
    h.ok(
        "save_shared_variable",
        json!({ "definition": {
            "key": "deploy.token",
            "valueType": { "type": "string" },
            "scopes": ["profile"],
            "sensitive": true,
            "default": { "type": "string", "value": "default-secret" }
        } }),
    );
    h.ok(
        "save_shared_variable",
        json!({ "definition": {
            "key": "github.token",
            "valueType": { "type": "secretRef" },
            "scopes": ["global"]
        } }),
    );

    // Invalid definitions and values are refused.
    let reserved = h.call(
        "save_shared_variable",
        json!({ "definition": { "key": "system.x", "valueType": { "type": "string" }, "scopes": ["global"] } }),
    );
    assert!(reserved.is_err());
    let no_scope = h.error(
        "save_shared_variable",
        json!({ "definition": { "key": "a.b", "valueType": { "type": "string" }, "scopes": [] } }),
    );
    assert!(no_scope.contains("no scope"), "{no_scope}");

    let set = |key: &str, scope: Value, value: Value| {
        h.call(
            "set_shared_variable_value",
            json!({ "key": key, "scope": scope, "value": value }),
        )
    };
    let text = |value: &str| json!({ "type": "string", "value": value });
    let project_scope = json!({ "kind": "project", "profile": work, "project": shop["id"] });
    set("paths.root", json!({ "kind": "global" }), text("~/code")).unwrap();
    set("paths.root", project_scope.clone(), text("~/code/shop")).unwrap();
    set(
        "deploy.token",
        json!({ "kind": "profile", "profile": work }),
        text("hunter2-secret"),
    )
    .unwrap();
    set(
        "github.token",
        json!({ "kind": "global" }),
        json!({ "type": "secretRef", "value": "github" }),
    )
    .unwrap();
    // Wrong type, a scope the definition does not allow, another profile's
    // project, an execution value.
    assert!(
        set(
            "paths.root",
            json!({ "kind": "global" }),
            json!({ "type": "integer", "value": 1 })
        )
        .is_err()
    );
    assert!(
        set(
            "paths.root",
            json!({ "kind": "profile", "profile": work }),
            text("x")
        )
        .is_err()
    );
    assert!(
        set(
            "paths.root",
            json!({ "kind": "project", "profile": work, "project": other["id"] }),
            text("x")
        )
        .is_err()
    );
    let execution = h.error(
        "set_shared_variable_value",
        json!({ "key": "paths.root", "scope": { "kind": "execution", "execution": "00000000-0000-4000-8000-000000000009" }, "value": text("x") }),
    );
    assert!(execution.contains("only during a run"), "{execution}");

    let listed = h.ok("list_shared_variables", json!({ "profileId": work }));
    // Neither the sensitive value nor its default reaches the app.
    let raw = listed.to_string();
    assert!(!raw.contains("hunter2-secret"), "{raw}");
    assert!(!raw.contains("default-secret"), "{raw}");
    let find = |list: &Value, key: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|v| v["definition"]["key"] == key)
            .unwrap()
            .clone()
    };
    let token = find(&listed, "deploy.token");
    assert_eq!(token["values"][0]["scope"]["kind"], "profile");
    assert!(token["values"][0].get("value").is_none());
    assert!(token["definition"].get("default").is_none());
    let paths = find(&listed, "paths.root");
    assert_eq!(paths["definition"]["default"]["value"], "~");
    let values: Vec<&Value> = paths["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| &v["value"]["value"])
        .collect();
    assert_eq!(values, ["~/code", "~/code/shop"]);
    assert_eq!(
        find(&listed, "github.token")["values"][0]["value"],
        json!({ "type": "secretRef", "value": "github" })
    );
    // Another profile sees the global values only.
    let home_view = h.ok("list_shared_variables", json!({ "profileId": home }));
    assert_eq!(
        find(&home_view, "paths.root")["values"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(find(&home_view, "deploy.token")["values"], json!([]));
    let no_profile = h.ok("list_shared_variables", json!({ "profileId": null }));
    assert_eq!(
        find(&no_profile, "paths.root")["values"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // An action uses the variable: it cannot be deleted, and the use is listed.
    let action = h.ok(
        "create_action",
        json!({
            "profileId": work,
            "action": {
                "name": "Where",
                "actionType": "general.log",
                "parameters": { "message": { "type": "template", "value": "in {{ shared.paths.root }}" } }
            }
        }),
    );
    let paths = find(
        &h.ok("list_shared_variables", json!({ "profileId": work })),
        "paths.root",
    );
    assert_eq!(paths["references"][0]["use"]["type"], "action");
    assert_eq!(paths["references"][0]["ownerName"], "Where");
    assert_eq!(paths["references"][0]["profileName"], "Work");
    let refused = h.error("delete_shared_variable", json!({ "key": "paths.root" }));
    assert!(refused.contains("still used"), "{refused}");

    h.ok(
        "delete_action",
        json!({ "profileId": work, "actionId": action["id"] }),
    );
    h.ok(
        "clear_shared_variable_value",
        json!({ "key": "paths.root", "scope": project_scope }),
    );
    // Clearing twice is fine.
    h.ok(
        "clear_shared_variable_value",
        json!({ "key": "paths.root", "scope": project_scope }),
    );
    h.ok("delete_shared_variable", json!({ "key": "paths.root" }));
    let missing = h.error("delete_shared_variable", json!({ "key": "paths.root" }));
    assert!(missing.contains("not found"), "{missing}");
    let left = h.ok("list_shared_variables", json!({ "profileId": work }));
    assert_eq!(left.as_array().unwrap().len(), 2);
}

/// The plugin commands' refusal as the frontend receives it.
/// The arguments of `answer_plugin_dialog` as the plugin dialog host sends
/// them.
fn plugin_dialog_answer() -> Value {
    json!({
        "dialog": "0123456789abcdef",
        "plugin": "example.hello",
        "answer": { "outcome": "confirmed", "values": { "name": "Ada", "count": 3 } },
    })
}

fn plugin_refusal(h: &Harness, cmd: &str, args: Value) -> (String, String) {
    let error = h.call(cmd, args).expect_err(cmd);
    (
        error["reason"].as_str().unwrap_or_default().to_owned(),
        error["message"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Every plugin command, with the arguments the frontend sends.
fn plugin_commands() -> Vec<(&'static str, Value)> {
    let mut commands = plugin_lifecycle_commands();
    commands.extend(plugin_connection_commands());
    commands.extend(plugin_dependency_commands());
    commands
}

/// The dependency commands (agents with the `dependencies` feature).
fn plugin_dependency_commands() -> Vec<(&'static str, Value)> {
    vec![
        (
            "plan_plugin_install",
            json!({ "plugin": "example.hello", "version": null, "optional": ["example.extra"] }),
        ),
        (
            "install_plugin_plan",
            json!({ "plugin": "example.hello", "version": null, "optional": [],
                "fingerprint": "0f", "consent": { "example.hello": ["notifications"] },
                "activate": true }),
        ),
        (
            "plan_plugin_removal",
            json!({ "plugin": "example.hello", "uninstall": true }),
        ),
        (
            "remove_plugin",
            json!({ "plugin": "example.hello", "uninstall": true, "keep": null,
                "withDependents": true, "orphans": ["example.base"] }),
        ),
    ]
}

/// The connection commands (plugin API 1.14); test tokens are synthetic.
fn plugin_connection_commands() -> Vec<(&'static str, Value)> {
    vec![
        (
            "list_plugin_connections",
            json!({ "plugin": "deckpilot.git-providers" }),
        ),
        (
            "create_plugin_connection",
            json!({ "plugin": "deckpilot.git-providers", "connectionType": "gitlab",
                "deployment": "selfHosted", "url": "https://code.example.com",
                "displayName": "Work", "allowChanges": false, "privateNetwork": false,
                "secret": "dp-test-secret" }),
        ),
        (
            "set_plugin_connection_secret",
            json!({ "plugin": "deckpilot.git-providers",
                "connection": "cn_01JD7Q0000000000000000000A", "secret": "dp-test-secret" }),
        ),
        (
            "update_plugin_connection",
            json!({ "plugin": "deckpilot.git-providers",
                "connection": "cn_01JD7Q0000000000000000000A", "enabled": false }),
        ),
        (
            "test_plugin_connection",
            json!({ "plugin": "deckpilot.git-providers",
                "connection": "cn_01JD7Q0000000000000000000A" }),
        ),
        (
            "remove_plugin_connection",
            json!({ "plugin": "deckpilot.git-providers",
                "connection": "cn_01JD7Q0000000000000000000A" }),
        ),
        (
            "import_plugin_connection",
            json!({ "from": "deckpilot.github", "token": true }),
        ),
    ]
}

fn plugin_lifecycle_commands() -> Vec<(&'static str, Value)> {
    vec![
        ("list_plugins", json!({})),
        ("list_plugin_navigation", json!({})),
        ("get_plugin", json!({ "plugin": "example.hello" })),
        ("list_available_plugins", json!({ "refresh": true })),
        (
            "install_plugin",
            json!({
                "source": { "type": "registry", "plugin": "example.hello", "version": "1.0.0" },
                "consent": ["notifications"]
            }),
        ),
        (
            "install_plugin",
            json!({ "source": { "type": "file", "path": "/tmp/x.dpplugin" }, "consent": [] }),
        ),
        (
            "enable_plugin",
            json!({ "plugin": "example.hello", "consent": [] }),
        ),
        ("disable_plugin", json!({ "plugin": "example.hello" })),
        (
            "grant_plugin_permissions",
            json!({ "plugin": "example.hello", "permissions": ["notifications"] }),
        ),
        (
            "revoke_plugin_permission",
            json!({ "plugin": "example.hello", "permission": "notifications" }),
        ),
        (
            "update_plugin",
            json!({ "plugin": "example.hello", "version": null, "consent": [] }),
        ),
        (
            "approve_plugin_update",
            json!({ "plugin": "example.hello", "consent": ["network:api.example.com"] }),
        ),
        (
            "decline_plugin_update",
            json!({ "plugin": "example.hello" }),
        ),
        ("rollback_plugin", json!({ "plugin": "example.hello" })),
        ("uninstall_plugin", json!({ "plugin": "example.hello" })),
        (
            "uninstall_plugin",
            json!({ "plugin": "example.hello", "keep": { "credentials": true } }),
        ),
        ("list_known_plugins", json!({})),
        ("list_bundled_plugins", json!({})),
        (
            "install_bundled_plugin",
            json!({ "plugin": "deckpilot.projects" }),
        ),
        (
            "restore_bundled_plugin",
            json!({ "plugin": "deckpilot.notifications" }),
        ),
        ("get_plugin_settings", json!({ "plugin": "example.hello" })),
        (
            "set_plugin_settings",
            json!({ "plugin": "example.hello", "values": { "city": "berlin" } }),
        ),
        (
            "grant_plugin_user_origin",
            json!({ "plugin": "example.hello", "setting": "apiUrl",
                "origin": "https://ghe.example.com", "privateNetwork": false }),
        ),
        (
            "revoke_plugin_user_origin",
            json!({ "plugin": "example.hello", "setting": "apiUrl" }),
        ),
        (
            "list_plugin_credentials",
            json!({ "plugin": "example.hello" }),
        ),
        (
            "set_plugin_credential",
            json!({ "plugin": "example.hello", "key": "token", "secret": "s3cret" }),
        ),
        (
            "delete_plugin_credential",
            json!({ "plugin": "example.hello", "key": "token" }),
        ),
        (
            "invoke_plugin_action",
            json!({ "plugin": "example.hello", "action": "greet", "params": { "name": "x" } }),
        ),
        ("list_module_migrations", json!({})),
        (
            "decide_module_migration",
            json!({ "module": "github", "approve": ["credentials:token"], "decline": [] }),
        ),
        ("retry_module_migration", json!({ "module": "github" })),
    ]
}

#[test]
fn plugin_commands_refuse_unless_the_agent_answers_plugin_requests() {
    let h = Harness::new();
    let commands = plugin_commands();

    // A navigation icon is never refused: no icon, and the app shows its
    // fallback.
    let icon = json!({ "plugin": "example.hello", "entry": "dashboard", "theme": "dark" });
    assert_eq!(
        h.ok("get_plugin_navigation_icon", icon.clone()),
        Value::Null
    );

    // No agent: typed, and nothing is sent anywhere.
    let (reason, _) = plugin_refusal(&h, "get_plugin_runtime", json!({}));
    assert_eq!(reason, "agentNotRunning");
    let (reason, _) = plugin_refusal(&h, "answer_plugin_dialog", plugin_dialog_answer());
    assert_eq!(reason, "agentNotRunning");
    // A malformed answer never reaches the agent: the agent's own reasons
    // (`timeout`, `pluginStopped`) are not the app's to give.
    let mut forged = plugin_dialog_answer();
    forged["answer"] = json!({ "outcome": "cancelled", "reason": "timeout" });
    assert!(h.call("answer_plugin_dialog", forged).is_err());
    for (cmd, args) in &commands {
        assert_eq!(
            plugin_refusal(&h, cmd, args.clone()).0,
            "agentNotRunning",
            "{cmd}"
        );
    }

    // An agent of this release without plugins (the test agent is built
    // without the `plugins` feature).
    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| s["running"] == true);
    let runtime = h.ok("get_plugin_runtime", json!({}));
    assert_eq!(runtime["available"], false, "{runtime}");
    assert_eq!(runtime["enabled"], false, "{runtime}");
    assert!(runtime["platform"].is_string(), "{runtime}");
    assert!(runtime["reason"].is_string(), "{runtime}");
    for (cmd, args) in &commands {
        let (reason, message) = plugin_refusal(&h, cmd, args.clone());
        assert_eq!(reason, "pluginsUnavailable", "{cmd}: {message}");
        assert!(!message.is_empty(), "{cmd}");
    }
    assert_eq!(h.ok("get_plugin_navigation_icon", icon), Value::Null);
    // Watching events against such an agent subscribes to nothing and
    // fails nothing.
    h.ok("watch_plugin_events", json!({}));
    h.ok("watch_plugin_events", json!({}));
    // So does the main window's plugin dialog host, mounted or not.
    h.ok("plugin_dialogs_ready", json!({ "ready": true }));
    h.ok("plugin_dialogs_ready", json!({ "ready": false }));
    // An answer to a dialog the agent does not show: it is gone, and the
    // app takes it down.
    let (reason, message) = plugin_refusal(&h, "answer_plugin_dialog", plugin_dialog_answer());
    assert_eq!(reason, "dialogClosed", "{message}");

    // A locked app refuses before it asks the agent.
    h.ok("lock", json!({}));
    assert_eq!(plugin_refusal(&h, "list_plugins", json!({})).0, "locked");

    h.ok("stop_agent", json!({}));
    wait_for(&h, |s| s["running"] == false);
}

/// A `listPlugins` answer with the sample plugin, its `greet` action
/// available or not, with the definition the agent's engine registers.
fn hello_weather(available: bool) -> deckpilot_ipc::plugins::PluginSummary {
    serde_json::from_value(json!({
        "id": "acme.hello-weather",
        "name": "Hello Weather",
        "publisher": "acme",
        "version": "1.0.0",
        "state": if available { "enabled" } else { "disabled" },
        "origin": { "type": "sideload" },
        "actions": [{
            "action": "greet",
            "actionType": "acme.hello-weather.greet",
            "name": "Greet",
            "available": available,
            "unavailableReason": if available { Value::Null } else { json!("the plugin is disabled") },
            "definition": {
                "id": "acme.hello-weather.greet",
                "name": "Greet",
                "description": "Says hello.",
                "category": "Fun",
                "parameters": [
                    { "key": "name", "label": "Name", "kind": { "type": "text" }, "required": true }
                ],
                "requiresProject": false,
                "node": { "cancellable": true }
            }
        }]
    }))
    .unwrap()
}

/// Plugin actions in the editors: what the agent reported is validated as
/// the agent will run it; instances of a disabled or uninstalled plugin
/// stay in the profile and are reported as unavailable.
#[allow(clippy::too_many_lines)] // One plugin's life, followed through.
#[test]
fn plugin_actions_are_validated_against_what_the_agent_reported() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let greet = |name: &str| {
        h.call(
            "create_action",
            json!({
                "profileId": profile_id,
                "action": {
                    "name": name,
                    "actionType": "acme.hello-weather.greet",
                    "parameters": { "name": { "type": "text", "value": "Ada" } }
                }
            }),
        )
    };
    let types = |h: &Harness| -> Vec<String> {
        h.ok("list_action_types", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect()
    };

    // Nothing reported (plugins off): an unknown type, as before.
    let before = types(&h);
    assert!(!before.iter().any(|t| t.starts_with("acme.")));
    let refused = greet("Greet").unwrap_err();
    assert!(
        refused
            .as_str()
            .unwrap()
            .contains("acme.hello-weather.greet"),
        "{refused}"
    );

    // Enabled: offered, validated (required parameters included) and saved.
    let state = h.window.state::<AppState>();
    // With the Workflows plugin, whose screens the graph edits below need.
    state.plugin_actions().replace(&[
        hello_weather(true),
        first_party("deckpilot.workflows", "enabled"),
    ]);
    let after = types(&h);
    assert_eq!(after.len(), before.len() + 1);
    assert!(after.contains(&"acme.hello-weather.greet".to_owned()));
    // Without its required name: saved as a draft that needs configuration.
    let draft = h
        .call(
            "create_action",
            json!({
                "profileId": profile_id,
                "action": { "name": "Greet", "actionType": "acme.hello-weather.greet", "parameters": {} }
            }),
        )
        .unwrap();
    assert_eq!(draft["incomplete"], json!(["name"]));
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(
        view["incompleteActions"][draft["id"].as_str().unwrap()],
        json!(["name"])
    );
    h.ok(
        "delete_action",
        json!({ "profileId": profile_id, "actionId": draft["id"] }),
    );
    let action = greet("Greet").unwrap();
    let workflow = json!({
        "id": deckpilot_core::WorkflowId::new(), "name": "Hello", "steps": [],
        "graph": { "version": 1,
            "nodes": [
                {"id": "start", "type": "trigger"},
                {"id": "greet", "type": "action", "action": action["id"]}
            ],
            "edges": [{"from": "start", "to": "greet"}] }
    });
    h.ok(
        "save_workflow",
        json!({ "profileId": profile_id, "workflow": workflow }),
    );
    let issues = h.ok(
        "validate_workflow_graph",
        json!({ "profileId": profile_id, "workflow": workflow }),
    );
    assert!(
        issues
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["severity"] != "error"),
        "{issues}"
    );

    // Disabled: no new actions, the reason everywhere, the saved ones kept.
    state.plugin_actions().upsert(&hello_weather(false));
    assert_eq!(types(&h), before);
    let refused = greet("Again").unwrap_err();
    assert!(
        refused
            .as_str()
            .unwrap()
            .contains("Hello Weather (acme.hello-weather): the plugin is disabled"),
        "{refused}"
    );
    let issues = h.ok(
        "validate_workflow_graph",
        json!({ "profileId": profile_id, "workflow": workflow }),
    );
    assert!(
        issues
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["severity"] == "error"
                && i["message"]
                    .as_str()
                    .unwrap()
                    .contains("the plugin is disabled")),
        "{issues}"
    );
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(view["profile"]["actions"][0]["id"], action["id"]);
    assert_eq!(
        view["profile"]["workflows"][0]["graph"]["nodes"][1]["action"],
        action["id"]
    );

    // Uninstalled, or plugins cannot be asked for (no agent here): the
    // types are unknown again, the instances stay.
    state.plugin_actions().upsert(&hello_weather(true));
    assert_eq!(
        plugin_refusal(&h, "list_plugins", json!({})).0,
        "agentNotRunning"
    );
    assert!(state.plugin_actions().is_empty());
    assert_eq!(types(&h), before);
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(view["profile"]["actions"].as_array().unwrap().len(), 1);
    assert_eq!(view["profile"]["workflows"].as_array().unwrap().len(), 1);
}

/// A save returns once the agent has read it: a workflow can be started
/// and a layout is in use right after the save, with no wait in between.
/// (Before, the app only notified the agent, and `start_workflow` straight
/// after `save_workflow` could fail with "workflow does not exist in this
/// profile".)
#[test]
fn a_save_is_in_the_agent_when_it_returns() {
    let h = Harness::new();
    let profile = h.ok(
        "create_profile",
        json!({ "name": "Work", "description": "" }),
    );
    let profile_id = profile["id"].as_str().unwrap().to_owned();
    let log = h.ok(
        "create_action",
        json!({
            "profileId": profile_id,
            "action": {
                "name": "Log",
                "actionType": "general.log",
                "parameters": { "message": { "type": "text", "value": "hello" } }
            }
        }),
    );
    let layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Desk", "generate": false }),
    );

    // Without an agent the save succeeds, and says that nothing read it.
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    assert_eq!(saved["agentReload"], json!({ "state": "notRunning" }));
    assert_eq!(saved["id"], layout["id"]);

    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| {
        s["running"] == true
            && s["status"]["activeProfile"]["name"] == "Work"
            && s["status"]["devices"][0]["layout"]["name"] == "Desk"
    });

    for round in 0..20 {
        let workflow = h.ok(
            "save_workflow",
            json!({ "profileId": profile_id, "workflow": {
                "id": deckpilot_core::WorkflowId::new(), "name": format!("Flow {round}"),
                "steps": [],
                "graph": { "version": 1,
                    "nodes": [
                        {"id": "start", "type": "trigger"},
                        {"id": "log", "type": "action", "action": log["id"]}
                    ],
                    "edges": [{"from": "start", "to": "log"}] }
            } }),
        );
        assert_eq!(workflow["agentReload"], json!({ "state": "applied" }));
        assert_eq!(workflow["name"], format!("Flow {round}"));
        h.ok(
            "start_workflow",
            json!({ "profileId": profile_id, "workflowId": workflow["id"] }),
        );

        let mut renamed = layout.clone();
        renamed["name"] = json!(format!("Desk {round}"));
        let saved = h.ok(
            "save_layout",
            json!({ "profileId": profile_id, "layout": renamed }),
        );
        assert_eq!(saved["agentReload"], json!({ "state": "applied" }));
        let status = h.ok("agent_status", json!({}));
        assert_eq!(
            status["status"]["devices"][0]["layout"]["name"],
            format!("Desk {round}")
        );
    }
}

/// A plugin action with every kind of constraint its manifest can declare,
/// as the agent reports it: the definition `engine::action_type` builds
/// from the manifest (constraints in the core's own form).
fn constrained_plugin() -> deckpilot_ipc::plugins::PluginSummary {
    serde_json::from_value(json!({
        "id": "acme.checks",
        "name": "Checks",
        "publisher": "acme",
        "version": "1.0.0",
        "state": "enabled",
        "origin": { "type": "sideload" },
        "actions": [{
            "action": "run",
            "actionType": "acme.checks.run",
            "name": "Run",
            "available": true,
            "definition": {
                "id": "acme.checks.run",
                "name": "Run",
                "description": "Checks its parameters.",
                "category": "Test",
                "parameters": [
                    { "key": "name", "label": "Name", "required": true,
                      "kind": { "type": "text", "multiline": false, "max_length": 8 } },
                    { "key": "count", "label": "Count", "required": false,
                      "kind": { "type": "integer", "min": 1, "max": 10 } },
                    { "key": "style", "label": "Style", "required": false,
                      "kind": { "type": "choice", "options": ["plain", "fancy"] } },
                    { "key": "tags", "label": "Tags", "required": false,
                      "kind": { "type": "lines", "max_items": 2, "max_length": 4 } },
                    { "key": "on", "label": "On", "required": false,
                      "kind": { "type": "boolean" } }
                ],
                "requiresProject": false,
                "node": { "cancellable": true }
            }
        }]
    }))
    .unwrap()
}

/// Saving a plugin action checks its parameters against the manifest's
/// schema when it is saved, in the Action Library (create, edit) and in
/// the workflow editor (a node's overrides), and refuses it with the same
/// error as a built-in action's invalid parameter.
#[allow(clippy::too_many_lines)] // Every constraint, every editor.
#[test]
fn invalid_plugin_actions_are_refused_when_saved_like_built_in_ones() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    h.window.state::<AppState>().plugin_actions().replace(&[
        constrained_plugin(),
        first_party("deckpilot.workflows", "enabled"),
    ]);
    let create = |action_type: &str, parameters: Value| {
        h.call(
            "create_action",
            json!({
                "profileId": profile_id,
                "action": { "name": "Checked", "actionType": action_type, "parameters": parameters }
            }),
        )
    };
    let refusal = |result: Result<Value, Value>| -> String {
        result.unwrap_err().as_str().unwrap().to_owned()
    };

    // The built-in's refusal, for comparison.
    assert_eq!(
        refusal(create(
            "general.wait",
            json!({ "seconds": { "type": "integer", "value": 999 } })
        )),
        "invalid parameters: parameter `seconds`: 999 is out of range"
    );
    assert_eq!(
        refusal(create(
            "general.wait",
            json!({ "nope": { "type": "boolean", "value": true } })
        )),
        "invalid parameters: unknown parameter `nope`"
    );

    let name = json!({ "type": "text", "value": "Ada" });
    for (parameters, expected) in [
        (
            json!({ "name": { "type": "text", "value": "Augusta Ada" } }),
            "invalid parameters: parameter `name`: must be at most 8 characters",
        ),
        (
            json!({ "name": { "type": "integer", "value": 3 } }),
            "invalid parameters: parameter `name` expects a text value",
        ),
        (
            json!({ "name": name, "count": { "type": "integer", "value": 11 } }),
            "invalid parameters: parameter `count`: 11 is out of range",
        ),
        (
            json!({ "name": name, "count": { "type": "integer", "value": 0 } }),
            "invalid parameters: parameter `count`: 0 is out of range",
        ),
        (
            json!({ "name": name, "style": { "type": "choice", "value": "loud" } }),
            "invalid parameters: parameter `style`: the value is not one of plain, fancy",
        ),
        (
            json!({ "name": name, "tags": { "type": "text", "value": "a\nb\nc" } }),
            "invalid parameters: parameter `tags`: at most 2 items are allowed",
        ),
        (
            json!({ "name": name, "on": { "type": "text", "value": "yes" } }),
            "invalid parameters: parameter `on` expects a boolean value",
        ),
        (
            json!({ "name": name, "extra": { "type": "text", "value": "x" } }),
            "invalid parameters: unknown parameter `extra`",
        ),
    ] {
        let refused = refusal(create("acme.checks.run", parameters.clone()));
        assert_eq!(refused, expected, "{parameters}");
    }
    // Several problems at once, as for a built-in.
    let several = refusal(create(
        "acme.checks.run",
        json!({ "count": { "type": "integer", "value": 99 }, "style": { "type": "choice", "value": "x" } }),
    ));
    assert!(several.starts_with("invalid parameters: "), "{several}");
    // The missing name is no problem when saving (a draft), the other two
    // are.
    assert_eq!(several.matches("; ").count(), 1, "{several}");
    assert!(!several.contains("`name`"), "{several}");

    // Without the required name, or with a blank one, it is saved as a
    // draft that needs configuration; a blank name is kept as typed.
    for parameters in [
        json!({}),
        json!({ "name": { "type": "text", "value": "   " } }),
    ] {
        let draft = create("acme.checks.run", parameters.clone()).unwrap();
        assert_eq!(draft["incomplete"], json!(["name"]), "{parameters}");
        assert_eq!(draft["parameters"], parameters, "{parameters}");
        h.call(
            "delete_action",
            json!({ "profileId": profile_id, "actionId": draft["id"] }),
        )
        .unwrap();
    }

    // A valid one is saved, with the declared defaults filled in.
    let saved = create(
        "acme.checks.run",
        json!({ "name": name, "count": { "type": "integer", "value": 10 },
                "tags": { "type": "text", "value": "a\nbcd" } }),
    )
    .unwrap();
    assert_eq!(saved["parameters"]["count"]["value"], 10);

    // Editing it is checked the same way.
    let mut edited = saved.clone();
    edited["parameters"]["name"] = json!({ "type": "text", "value": "much too long" });
    assert_eq!(
        refusal(h.call(
            "update_action",
            json!({ "profileId": profile_id, "action": edited })
        )),
        "invalid parameters: parameter `name`: must be at most 8 characters"
    );
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(
        view["profile"]["actions"][0]["parameters"]["name"]["value"],
        "Ada"
    );

    // In the workflow editor: a node overriding a parameter with a value
    // the schema refuses is not saved, as for a built-in action.
    let workflow = |overrides: Value| {
        json!({
            "id": deckpilot_core::WorkflowId::new(), "name": "Checks", "steps": [],
            "graph": { "version": 1,
                "nodes": [
                    {"id": "start", "type": "trigger"},
                    {"id": "run", "type": "action", "action": saved["id"], "overrides": overrides}
                ],
                "edges": [{"from": "start", "to": "run"}] }
        })
    };
    let refused = refusal(h.call(
        "save_workflow",
        json!({ "profileId": profile_id,
                "workflow": workflow(json!({ "count": { "type": "integer", "value": 42 } })) }),
    ));
    assert!(
        refused.contains("parameter `count`: 42 is out of range"),
        "{refused}"
    );
    h.ok(
        "save_workflow",
        json!({ "profileId": profile_id,
                "workflow": workflow(json!({ "count": { "type": "integer", "value": 2 } })) }),
    );
}

/// The editor's interactive preview (`docs/editor-navigation-and-simulation.md`):
/// the catalog says which action types navigate and how, and each preview
/// face says what pressing it does to the view, the automatic Back key
/// included, without running anything.
#[test]
fn previews_and_the_catalog_carry_editor_navigation() {
    let h = Harness::new();
    let types = h.ok("list_action_types", json!({}));
    let navigation = |id: &str| {
        types
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()
            .get("editorNavigation")
            .cloned()
    };
    assert_eq!(
        navigation("deck.next-page"),
        Some(json!({ "operation": "page.next" }))
    );
    assert_eq!(
        navigation("deck.previous-page"),
        Some(json!({ "operation": "page.previous" }))
    );
    assert_eq!(
        navigation("deck.switch-layout"),
        Some(
            json!({ "operation": "layout.switch", "targetParameter": "layout", "pageParameter": "page" })
        )
    );
    assert_eq!(
        navigation("deck.previous-layout"),
        Some(json!({ "operation": "layout.back" }))
    );
    assert_eq!(navigation("general.log"), None);

    let profile_id = new_profile(&h, "Work");
    let next = h.ok(
        "create_action",
        json!({ "profileId": profile_id, "action": {
            "name": "Next", "actionType": "deck.next-page", "parameters": {} } }),
    );
    let mut main = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Main", "generate": false }),
    );
    let home = main["homePage"].clone();
    let tools = "11111111-1111-4111-8111-111111111111";
    main["pages"][0]["bindings"] = json!([
        { "control": { "kind": "key", "index": 1 }, "trigger": { "type": "press" },
          "target": { "type": "openPage", "page": tools } },
        { "control": { "kind": "key", "index": 2 }, "trigger": { "type": "press" },
          "target": { "type": "action", "action": next["id"] } }
    ]);
    // Tools is a folder page without a Back key: saving gives it the
    // reserved, protected Back on its first key, which is no binding of
    // the layout.
    main["pages"].as_array_mut().unwrap().push(json!({
        "id": tools, "name": "Tools", "parent": home, "bindings": [] }));
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": main }),
    );
    let faces = |page: &Value| {
        h.ok(
            "preview_layout",
            json!({ "profileId": profile_id, "layout": saved, "pageId": page, "projectId": null }),
        )
    };
    let on_home = faces(&home);
    assert_eq!(
        on_home[1]["navigation"],
        json!({ "operation": "folder.open", "page": tools })
    );
    assert_eq!(
        on_home[2]["navigation"],
        json!({ "operation": "page.next" })
    );
    assert!(on_home[0].get("navigation").is_none());
    let in_tools = faces(&json!(tools));
    assert_eq!(in_tools[0]["face"]["style"], "back");
    assert_eq!(in_tools[0]["face"]["symbol"], "folder-back");
    assert_eq!(
        in_tools[0]["navigation"],
        json!({ "operation": "folder.back", "automatic": true, "system": true })
    );
    assert!(in_tools[1].get("navigation").is_none());
}

/// The storefront commands never fail: without an agent, or with one that
/// does not serve the storefront (the test agent has no plugins), Discover
/// gets `null` and shows the catalog only.
#[test]
fn storefront_commands_answer_null_without_a_storefront() {
    let h = Harness::new();
    let sha = "ab".repeat(32);
    let calls = [
        ("get_storefront", json!({})),
        ("get_registry_listing", json!({ "plugin": "acme.clock" })),
        ("get_registry_media", json!({ "sha256": sha })),
        (
            "get_registry_media",
            json!({ "sha256": "../../etc/passwd" }),
        ),
    ];
    for (cmd, args) in &calls {
        assert_eq!(
            h.ok(cmd, args.clone()),
            Value::Null,
            "{cmd} without an agent"
        );
    }
    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| s["running"] == true);
    for (cmd, args) in &calls {
        assert_eq!(
            h.ok(cmd, args.clone()),
            Value::Null,
            "{cmd} without plugins"
        );
    }
}

/// Exports `h`'s configuration to `path` (authenticating first, as the
/// export window does).
fn try_export(h: &Harness, path: &std::path::Path, password: &str) -> Result<Value, String> {
    h.ok("authenticate", json!({ "password": PASSWORD }));
    h.call(
        "export_configuration",
        json!({ "request": { "path": path.display().to_string(), "password": password, "confirmation": password, "profiles": null, "includeModuleSettings": false } }),
    )
    .map_err(|error| error.as_str().unwrap_or_default().to_owned())
}

/// The names of the files in `dir`, sorted.
fn file_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Issue #402: the export stages its bytes in a file of its own, never in
/// one that happens to have the name the old staging scheme derived from
/// the destination (`<name>.deckpilot.tmp`).
#[test]
fn an_export_never_touches_an_unrelated_sibling_file() {
    let h = Harness::new();
    new_profile(&h, "Synthetic");
    let dir = h.paths.data_dir.join("exports");
    std::fs::create_dir_all(&dir).unwrap();
    let sibling = dir.join("backup.deckpilot.tmp");
    std::fs::write(&sibling, b"unrelated sibling marker").unwrap();
    let destination = dir.join("backup.deckpilot");
    let password = generated_export_password();

    try_export(&h, &destination, &password).unwrap();
    assert_eq!(
        std::fs::read(&sibling).unwrap(),
        b"unrelated sibling marker"
    );
    let payload = deckpilot_portability::payload::open(
        &std::fs::read(&destination).unwrap(),
        &deckpilot_storage::crypto::Password::new(&password),
    )
    .unwrap();
    assert_eq!(payload.profiles.len(), 1);
    assert_eq!(
        file_names(&dir),
        ["backup.deckpilot", "backup.deckpilot.tmp"]
    );

    // A replacement that fails (the destination is a directory that holds
    // a file) keeps the sibling, and leaves no staging file behind.
    let blocked = dir.join("blocked.deckpilot");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("inside"), b"x").unwrap();
    let blocked_sibling = dir.join("blocked.deckpilot.tmp");
    std::fs::write(&blocked_sibling, b"another marker").unwrap();
    assert!(try_export(&h, &blocked, &password).is_err());
    assert_eq!(std::fs::read(&blocked_sibling).unwrap(), b"another marker");
    assert_eq!(
        std::fs::read(&sibling).unwrap(),
        b"unrelated sibling marker"
    );
    assert_eq!(
        file_names(&dir),
        [
            "backup.deckpilot",
            "backup.deckpilot.tmp",
            "blocked.deckpilot",
            "blocked.deckpilot.tmp"
        ]
    );
}

/// A synthetic export of `h` with one profile, previewed. Returns the
/// preview's answer and the profile's identifier.
fn previewed_import(h: &Harness) -> (Value, String) {
    let profile_id = new_profile(h, "Synthetic");
    let file = h.paths.data_dir.join("synthetic.deckpilot");
    let password = generated_export_password();
    export_to(h, &file, Some(PASSWORD), &password);
    let preview = h.ok(
        "preview_import",
        json!({ "path": file.display().to_string(), "password": password }),
    );
    (preview, profile_id)
}

fn profile_count(h: &Harness) -> usize {
    h.ok("list_profiles", json!({}))["profiles"]
        .as_array()
        .unwrap()
        .len()
}

/// Issue #403: a failure before the import's transaction commits keeps the
/// preview, so the same review screen can submit it again.
#[test]
fn an_import_can_be_retried_after_a_failure_before_the_commit() {
    let h = Harness::new();
    let (preview, profile_id) = previewed_import(&h);
    let apply = json!({ "token": preview["token"], "options": { "profiles": [profile_id], "conflicts": { profile_id.clone(): "keepBoth" } } });

    // The configuration is locked between preview and apply: nothing is
    // written.
    h.ok("lock", json!({}));
    assert!(h.error("apply_import", apply.clone()).contains("locked"));
    h.unlock();
    assert_eq!(profile_count(&h), 1);

    // The retry applies the preview the user saw.
    let summary = h.ok("apply_import", apply.clone());
    assert_eq!(summary["renamed"][0], "Synthetic (imported)");
    assert_eq!(profile_count(&h), 2);
}

/// Issue #403: an injected failure right before the transaction, after the
/// import was planned, keeps the preview too.
#[test]
fn an_import_can_be_retried_after_an_injected_failure_before_the_commit() {
    use crate::commands::portability::{ApplyStep, PendingImport};
    let h = Harness::new();
    let (preview, profile_id) = previewed_import(&h);
    let apply = json!({ "token": preview["token"], "options": { "profiles": [profile_id], "conflicts": { profile_id.clone(): "keepBoth" } } });
    let pending = h.window.state::<PendingImport>();

    pending.fail_at(Some(ApplyStep::BeforeCommit));
    assert!(h.error("apply_import", apply.clone()).contains("injected"));
    assert_eq!(profile_count(&h), 1);
    pending.fail_at(None);
    let summary = h.ok("apply_import", apply.clone());
    assert_eq!(summary["reloadFailed"], false);
    assert_eq!(profile_count(&h), 2);
}

/// Issue #403: rapid repeated submissions of one preview apply it once.
#[test]
fn repeated_submissions_apply_an_import_once() {
    let h = Harness::new();
    let (preview, profile_id) = previewed_import(&h);
    let apply = json!({ "token": preview["token"], "options": { "profiles": [profile_id], "conflicts": { profile_id.clone(): "keepBoth" } } });

    h.ok("apply_import", apply.clone());
    for _ in 0..3 {
        let error = h.call_raw("apply_import", apply.clone()).unwrap_err();
        assert_eq!(error["code"], "invalid.previewAgain");
    }
    assert_eq!(profile_count(&h), 2);
}

/// Issue #403: after the commit, a failing refresh is reported with the
/// summary, and the preview is used up all the same.
#[test]
fn a_refresh_failure_after_the_commit_never_applies_the_import_twice() {
    use crate::commands::portability::{ApplyStep, PendingImport};
    let h = Harness::new();
    let (preview, profile_id) = previewed_import(&h);
    let apply = json!({ "token": preview["token"], "options": { "profiles": [profile_id], "conflicts": { profile_id.clone(): "keepBoth" } } });
    let pending = h.window.state::<PendingImport>();

    pending.fail_at(Some(ApplyStep::AfterCommit));
    let summary = h.ok("apply_import", apply.clone());
    assert_eq!(summary["reloadFailed"], true);
    assert_eq!(summary["renamed"][0], "Synthetic (imported)");
    assert_eq!(profile_count(&h), 2);

    pending.fail_at(None);
    let error = h.call_raw("apply_import", apply.clone()).unwrap_err();
    assert_eq!(error["code"], "invalid.previewAgain");
    assert_eq!(profile_count(&h), 2);
}

/// Dropping a type that needs a value saves a draft at once
/// (`deckpilot_core::completeness`): every built-in type whose required
/// parameters have no default is accepted without them and reports what
/// it misses; its keys, gestures and Multi Action steps are saved and
/// reported; filling the values in clears it.
#[allow(clippy::too_many_lines)] // One draft through every editor.
#[test]
fn types_that_need_a_value_are_saved_as_drafts_until_configured() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let registry = h.window.state::<AppState>().actions();
    let needing: Vec<(String, Vec<String>)> = registry
        .action_types()
        .filter(|t| !t.deprecated)
        .map(|t| {
            let keys = t
                .parameters
                .iter()
                .filter(|p| p.required && p.default.is_none())
                .map(|p| p.key.clone())
                .collect::<Vec<_>>();
            (t.id.to_string(), keys)
        })
        .filter(|(_, keys)| !keys.is_empty())
        .collect();
    let ids: Vec<&str> = needing.iter().map(|(id, _)| id.as_str()).collect();
    for wanted in [
        "system.open-app",
        "system.open-url",
        "system.open-file",
        "system.close-app",
    ] {
        assert!(ids.contains(&wanted), "{wanted} needs a value: {ids:?}");
    }
    // Open folder is not offered for new actions (Open opens folders).
    assert!(!ids.contains(&"system.open-directory"), "{ids:?}");

    let mut drafts = std::collections::BTreeMap::new();
    for (id, keys) in &needing {
        let draft = h
            .call(
                "create_action",
                json!({ "profileId": profile_id,
                        "action": { "name": id, "actionType": id, "parameters": {} } }),
            )
            .unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(draft["incomplete"], json!(keys), "{id}");
        drafts.insert(id.clone(), draft);
    }
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(
        view["incompleteActions"].as_object().unwrap().len(),
        needing.len()
    );
    // Open's file inside a folder is optional (docs/system-actions.md).
    assert_eq!(
        drafts["system.open-file"]["incomplete"],
        json!(["location"])
    );
    assert_eq!(drafts["system.open-url"]["incomplete"], json!(["url"]));
    assert_eq!(
        drafts["system.open-app"]["incomplete"],
        json!(["application"])
    );
    // Close Application's force has a default (off): only the application.
    assert_eq!(
        drafts["system.close-app"]["incomplete"],
        json!(["application"])
    );
    // A saved Open folder (or one made by an older app) is still a draft
    // until its folder is chosen.
    let legacy = h
        .call(
            "create_action",
            json!({ "profileId": profile_id,
                    "action": { "name": "Open folder", "actionType": "system.open-directory",
                                "parameters": {} } }),
        )
        .unwrap();
    assert_eq!(legacy["incomplete"], json!(["location"]));

    // A wrong type for a value that is there is still refused.
    let refused = h
        .call(
            "create_action",
            json!({ "profileId": profile_id, "action": { "name": "Bad", "actionType": "system.open-url",
                    "parameters": { "url": { "type": "integer", "value": 1 } } } }),
        )
        .unwrap_err();
    assert!(refused.as_str().unwrap().contains("`url`"), "{refused}");

    // On a key's press and long press, and as a Multi Action step.
    let url = drafts["system.open-url"].clone();
    let mut layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Main", "generate": false }),
    );
    layout["pages"][0]["bindings"] = json!([
        { "control": { "kind": "key", "index": 0 }, "trigger": { "type": "press" },
          "target": { "type": "action", "action": url["id"] } },
        { "control": { "kind": "key", "index": 1 }, "trigger": { "type": "click" },
          "target": { "type": "action", "action": url["id"] } },
        { "control": { "kind": "key", "index": 1 }, "trigger": { "type": "longPress" },
          "target": { "type": "action", "action": url["id"],
                      "overrides": { "url": { "type": "text", "value": "https://example.com" } } } }
    ]);
    let saved = h.ok(
        "save_layout",
        json!({ "profileId": profile_id, "layout": layout }),
    );
    let incomplete = saved["incomplete"].as_array().unwrap();
    assert_eq!(incomplete.len(), 2, "{incomplete:?}");
    assert_eq!(incomplete[1]["site"]["trigger"], json!({ "type": "click" }));
    assert_eq!(incomplete[1]["missing"], json!(["url"]));
    let workflow = json!({
        "id": deckpilot_core::WorkflowId::new(), "name": "Morning",
        "steps": [{ "action": url["id"] }]
    });
    let saved = h.ok(
        "save_workflow",
        json!({ "profileId": profile_id, "workflow": workflow }),
    );
    assert_eq!(saved["incomplete"][0]["site"]["kind"], "step");
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert_eq!(view["incompleteUses"].as_array().unwrap().len(), 3);

    // Filling the value in clears the draft everywhere.
    let mut completed = url.clone();
    completed.as_object_mut().unwrap().remove("incomplete");
    completed["parameters"]["url"] = json!({ "type": "text", "value": "https://example.org" });
    let saved = h.ok(
        "update_action",
        json!({ "profileId": profile_id, "action": completed }),
    );
    assert!(saved.get("incomplete").is_none(), "{saved}");
    let view = h.ok("get_profile", json!({ "profileId": profile_id }));
    assert!(
        view["incompleteActions"]
            .get(url["id"].as_str().unwrap())
            .is_none()
    );
    assert!(view.get("incompleteUses").is_none(), "{view}");
}

/// Key labels (`docs/key-text.md`, "Labels") are judged by the agent's
/// variables on save and import: a reference the agent knows never shows on
/// a key (here a shared variable marked sensitive; a plugin's sensitive or
/// identifier declaration the same way, `commands/key_labels.rs`) is
/// refused, though the core alone cannot tell; without an agent the core's
/// check stands.
#[test]
fn labels_the_agent_knows_never_show_are_refused_on_save_and_import() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let action = log_action(&h, &profile_id, "Hello", "hi");
    h.ok(
        "save_shared_variable",
        json!({ "definition": {
            "key": "deploy.token",
            "valueType": { "type": "string" },
            "scopes": ["global"],
            "sensitive": true,
            "default": { "type": "string", "value": "hunter2-secret" }
        } }),
    );
    h.ok(
        "save_shared_variable",
        json!({ "definition": {
            "key": "team.name",
            "valueType": { "type": "string" },
            "scopes": ["global"],
            "default": { "type": "string", "value": "Shop team" }
        } }),
    );
    let mut layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Main", "generate": false }),
    );
    let labelled = |text: &str| {
        json!([{
            "control": { "kind": "key", "index": 0 },
            "trigger": { "type": "press" },
            "target": { "type": "action", "action": action["id"] },
            "appearance": { "labels": [{ "id": "tag", "text": text }] },
        }])
    };
    let save = |layout: &Value| {
        h.call(
            "save_layout",
            json!({ "profileId": profile_id, "layout": layout }),
        )
    };
    // No agent: the core cannot tell a shared variable is sensitive.
    layout["pages"][0]["bindings"] = labelled("{{ shared.deploy.token }}");
    let saved = save(&layout).unwrap();
    // An export with that label, for the import below.
    let file = h.paths.data_dir.join("labels.deckpilot");
    let export_password = generated_export_password();
    h.ok("authenticate", json!({ "password": PASSWORD }));
    h.ok(
        "export_configuration",
        json!({ "request": { "path": file.display().to_string(), "password": export_password, "confirmation": export_password, "profiles": null, "includeModuleSettings": false } }),
    );

    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| s["running"] == true);
    let refused = h.error(
        "save_layout",
        json!({ "profileId": profile_id, "layout": saved }),
    );
    assert!(refused.contains("shared.deploy.token"), "{refused}");
    assert!(refused.contains("never shows"), "{refused}");
    assert!(
        !refused.contains("hunter2"),
        "a secret in an error: {refused}"
    );
    // A display-safe variable saves.
    layout["pages"][0]["bindings"] = labelled("{{ shared.team.name }}");
    save(&layout).unwrap();
    // The import is refused before anything is shown or written.
    let refused = h.error(
        "preview_import",
        json!({ "path": file.display().to_string(), "password": export_password }),
    );
    assert!(refused.contains("never shows"), "{refused}");
    assert!(
        !refused.contains("hunter2"),
        "a secret in an error: {refused}"
    );
}

/// Open keys preview the icon of what they open, as the device draws them
/// (`docs/system-actions.md`, "The key's icon"): the document for a file,
/// the open folder for a folder, the document when nothing is chosen or it
/// is gone; the key's own icon over either. The automatic icon is never
/// saved, and a target is looked at again only after something was saved.
#[test]
#[allow(clippy::too_many_lines)] // One key through every target.
fn open_keys_preview_the_icon_of_what_they_open() {
    let h = Harness::new();
    let profile_id = new_profile(&h, "Work");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("report.pdf");
    std::fs::write(&file, b"%PDF").unwrap();
    let folder = dir.path().join("Reports");
    std::fs::create_dir_all(&folder).unwrap();
    // As the pickers bind them: a file as `other`, a folder as `directory`.
    h.ok(
        "set_resource_binding",
        json!({ "key": "file.report-pdf-abc123", "kind": "other", "value": file.display().to_string() }),
    );
    h.ok(
        "set_resource_binding",
        json!({ "key": "folder.reports-abc123", "kind": "directory", "value": folder.display().to_string() }),
    );
    let location =
        |key: &str| json!({ "type": "resource", "value": { "type": "fixed", "key": key } });
    // A new Open action, as the library makes it: no icon of its own.
    let action = h.ok(
        "create_action",
        json!({ "profileId": profile_id, "action": {
            "name": "Open", "actionType": "system.open-file", "icon": null,
            "parameters": { "location": location("file.report-pdf-abc123") } } }),
    );
    let mut layout = h.ok(
        "create_layout",
        json!({ "profileId": profile_id, "modelId": "elgato.streamdeck.mk2", "name": "Main", "generate": false }),
    );
    let page = layout["homePage"].clone();
    layout["pages"][0]["bindings"] = json!([{
        "control": { "kind": "key", "index": 0 },
        "trigger": { "type": "press" },
        "target": { "type": "action", "action": action["id"] },
    }]);
    let preview = |layout: &Value| {
        h.ok(
            "preview_layout",
            json!({ "profileId": profile_id, "layout": layout, "pageId": page, "projectId": null,
                "render": true }),
        )[0]
        .clone()
    };
    let symbol = |layout: &Value| preview(layout)["face"]["symbol"].clone();
    let retarget = |parameters: Value| {
        let mut edited =
            h.ok("get_profile", json!({ "profileId": profile_id }))["profile"]["actions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == action["id"])
                .unwrap()
                .clone();
        edited["parameters"] = parameters;
        let saved = h.ok(
            "update_action",
            json!({ "profileId": profile_id, "action": edited }),
        );
        // Never written as the action's icon.
        assert_eq!(
            saved.get("icon").cloned().unwrap_or(Value::Null),
            Value::Null
        );
    };

    // A file, then a folder, then the file again.
    assert_eq!(symbol(&layout), "file");
    retarget(json!({ "location": location("folder.reports-abc123") }));
    assert_eq!(symbol(&layout), "folder-open");
    retarget(json!({ "location": location("file.report-pdf-abc123") }));
    assert_eq!(symbol(&layout), "file");
    // Cleared: nothing chosen is the document.
    retarget(
        json!({ "location": { "type": "resource", "value": { "type": "projectRole", "role": "" } } }),
    );
    assert_eq!(symbol(&layout), "file");

    // The folder is replaced by a file underneath: nothing was saved, so
    // the preview keeps what it found (no polling) until something is.
    retarget(json!({ "location": location("folder.reports-abc123") }));
    assert_eq!(symbol(&layout), "folder-open");
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::write(&folder, b"now a file").unwrap();
    assert_eq!(symbol(&layout), "folder-open");
    h.ok(
        "set_resource_binding",
        json!({ "key": "file.other-abc123", "kind": "other", "value": file.display().to_string() }),
    );
    // The binding says directory, the path is a file: Open would refuse
    // it, the preview shows what is there.
    assert_eq!(symbol(&layout), "file");
    // Gone: the document, never a guess.
    std::fs::remove_file(&folder).unwrap();
    retarget(json!({ "location": location("folder.reports-abc123") }));
    assert_eq!(symbol(&layout), "file");

    // The key's own icon wins over either, and stays when the target
    // changes; removing it brings the automatic icon back.
    std::fs::create_dir_all(&folder).unwrap();
    retarget(json!({ "location": location("folder.reports-abc123") }));
    let automatic = preview(&layout);
    assert_eq!(automatic["face"]["symbol"], "folder-open");
    layout["pages"][0]["bindings"][0]["appearance"] =
        json!({ "icon": { "id": "deckpilot.house", "fit": "fit" } });
    let on_folder = preview(&layout);
    retarget(json!({ "location": location("file.report-pdf-abc123") }));
    let on_file = preview(&layout);
    assert_eq!(
        on_file["face"]["appearance"]["icon"]["id"],
        "deckpilot.house"
    );
    assert_eq!(
        on_file["image"], on_folder["image"],
        "the key's icon, not the target's"
    );
    assert_ne!(on_folder["image"], automatic["image"]);
    layout["pages"][0]["bindings"][0]
        .as_object_mut()
        .unwrap()
        .remove("appearance");
    assert_eq!(symbol(&layout), "file");
}

/// A stand-in agent on `paths`' endpoint for one scenario: it answers the
/// handshake, reports the plugin runtime available, lists `connections`
/// for `listPluginConnections`, acknowledges a reload, and records every
/// request it gets. Nothing else is answered (an error), so a test sees
/// any request the command should not have made.
struct StubAgent {
    /// Holds the listener's task; dropping it stops the stand-in.
    _runtime: tokio::runtime::Runtime,
    requests: Arc<std::sync::Mutex<Vec<deckpilot_ipc::Request>>>,
}

impl StubAgent {
    fn start(
        paths: &AgentPaths,
        connections: deckpilot_ipc::connections::PluginConnections,
    ) -> Self {
        use deckpilot_ipc::framing::{FrameReader, write_message};
        use deckpilot_ipc::plugins::PluginRuntimeStatus;
        use deckpilot_ipc::{ClientMessage, ErrorCode, IpcError, Request, Response, ServerMessage};
        use interprocess::local_socket::tokio::prelude::*;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        paths.create_dirs().unwrap();
        deckpilot_ipc::token::create(&paths.token_file).unwrap();
        let listener = runtime
            .block_on(async { paths.endpoint().listen() })
            .unwrap();
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        runtime.spawn(async move {
            while let Ok(stream) = listener.accept().await {
                let seen = seen.clone();
                let connections = connections.clone();
                tokio::spawn(async move {
                    let (read, mut write) = tokio::io::split(stream);
                    let mut reader = FrameReader::new(tokio::io::BufReader::new(read));
                    while let Ok(Some(message)) = reader.read_message::<ClientMessage>().await {
                        let answer = match message {
                            ClientMessage::Hello { protocol, .. } => ServerMessage::Welcome {
                                protocol,
                                agent_version: "stub".into(),
                                capabilities: Vec::new(),
                            },
                            ClientMessage::Request { id, request } => {
                                seen.lock().unwrap().push(request.clone());
                                let response = match request {
                                    Request::GetPluginRuntime => Some(Response::PluginRuntime {
                                        status: Box::new(PluginRuntimeStatus {
                                            available: true,
                                            built: true,
                                            enabled: true,
                                            execution_supported: true,
                                            platform: "macos".into(),
                                            reason: None,
                                            registry: None,
                                            features: vec![
                                                deckpilot_ipc::plugins::feature::REPOSITORY_REMOTES
                                                    .into(),
                                            ],
                                        }),
                                    }),
                                    Request::ListPluginConnections { .. } => {
                                        Some(Response::PluginConnections {
                                            connections: Box::new(connections.clone()),
                                        })
                                    }
                                    Request::ReloadConfiguration => Some(Response::Ok),
                                    Request::ListRepositoryRemotes { .. } => {
                                        Some(Response::RepositoryRemotes {
                                            remotes: vec![
                                                deckpilot_ipc::connections::DetectedRemote {
                                                    name: "origin".into(),
                                                    url: "git@code.example.com:group/app.git"
                                                        .into(),
                                                    push_url: Some(
                                                        "ssh://git@code.example.com/group/push.git"
                                                            .into(),
                                                    ),
                                                },
                                            ],
                                        })
                                    }
                                    _ => None,
                                };
                                match response {
                                    Some(response) => ServerMessage::Response { id, response },
                                    None => ServerMessage::Error {
                                        id: Some(id),
                                        error: IpcError {
                                            code: ErrorCode::InvalidRequest,
                                            message: "not answered by the stub agent".into(),
                                            reason: None,
                                        },
                                    },
                                }
                            }
                        };
                        if write_message(&mut write, &answer).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Self {
            _runtime: runtime,
            requests,
        }
    }

    /// The requests other than the handshake's runtime check and the
    /// reload a saved change announces (sent in the background, so it may
    /// arrive late and is not counted).
    fn requests(&self) -> Vec<deckpilot_ipc::Request> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| {
                !matches!(
                    r,
                    deckpilot_ipc::Request::GetPluginRuntime
                        | deckpilot_ipc::Request::ReloadConfiguration
                )
            })
            .cloned()
            .collect()
    }
}

/// `link_repository_remote` end to end, as the Link remote dialog calls it:
/// through the command layer, against an agent that lists the plugin's
/// connections. A link is stored only for a connection on this computer
/// that is turned on, has a token and is of the id's provider; every
/// refusal leaves the profile exactly as it was, and the command asks the
/// agent for nothing but the connections (besides the reload every saved
/// change announces).
// A single end-to-end scenario reads better than artificially split helpers.
#[allow(clippy::too_many_lines)]
#[test]
fn a_remote_is_linked_only_to_a_usable_connection_of_its_provider() {
    use deckpilot_ipc::connections::{
        ConnectionDeployment, ConnectionState, PluginConnection, PluginConnections,
    };

    const PLUGIN: &str = "deckpilot.git-providers";
    const GITLAB: &str = "cn_01JD7Q0000000000000000000A";
    const OFF: &str = "cn_01JD7Q0000000000000000000B";
    const NO_TOKEN: &str = "cn_01JD7Q0000000000000000000C";
    const GITHUB: &str = "cn_01JD7Q0000000000000000000D";
    const ELSEWHERE: &str = "cn_01JD7Q0000000000000000000E";
    let connection = |id: &str, type_id: &str, enabled: bool, has_secret: bool| PluginConnection {
        id: id.into(),
        type_id: type_id.into(),
        display_name: format!("{type_id} {id}"),
        deployment: ConnectionDeployment::SelfHosted,
        api_url: "https://code.example.com/api/v4".into(),
        web_url: "https://code.example.com".into(),
        allow_changes: false,
        private_network: false,
        enabled,
        state: ConnectionState::Ok,
        state_detail: None,
        account: None,
        capabilities: None,
        is_default: false,
        has_secret,
        secret_updated_at: None,
        created_at: 0,
    };

    let h = Harness::new();
    let agent = StubAgent::start(
        &h.paths,
        PluginConnections {
            plugin: PLUGIN.into(),
            granted: true,
            private_network_allowed: false,
            changes_allowed: false,
            types: Vec::new(),
            connections: vec![
                connection(GITLAB, "gitlab", true, true),
                connection(OFF, "gitlab", false, true),
                connection(NO_TOKEN, "gitlab", true, false),
                connection(GITHUB, "github", true, true),
            ],
        },
    );
    let work = new_profile(&h, "Work");
    let shop = h.ok(
        "create_project",
        json!({ "profileId": work, "project": { "key": "SHOP", "name": "Online Shop",
            "resources": { "repository": "shop.repository" } } }),
    );
    let shop_id = shop["id"].as_str().unwrap().to_owned();
    let derived = deckpilot_core::RepositoryId::derived(shop_id.parse().unwrap()).to_string();
    let profile = || h.ok("get_profile", json!({ "profileId": work }))["profile"].clone();
    let link = |remote: Value| {
        h.call(
            "link_repository_remote",
            json!({ "profileId": work, "projectId": shop_id, "repositoryId": derived,
                "plugin": PLUGIN, "remote": remote }),
        )
    };
    // As the app answers it: `primary` only when set.
    let remote = |name: &str, connection: &str, id: &str, primary: bool| {
        let mut remote = json!({ "name": name, "connectionId": connection,
            "remoteRepositoryId": id, "remoteUrl": "https://code.example.com/group/app.git",
            "defaultBranch": "main" });
        if primary {
            remote["primary"] = json!(true);
        }
        remote
    };

    // A confirmed link to a usable GitLab connection is stored with the
    // derived repository (R3), exactly as confirmed.
    let origin = remote("origin", GITLAB, "gl:4711", true);
    let saved = link(origin.clone()).unwrap();
    assert_eq!(saved["id"], json!(derived));
    assert_eq!(saved["remotes"], json!([origin]));
    let stored = profile();
    assert_eq!(
        stored["projects"][0]["repositories"][0]["remotes"],
        json!([origin])
    );
    // The command asked the agent for the plugin's connections, nothing else.
    assert_eq!(
        agent.requests(),
        vec![deckpilot_ipc::Request::ListPluginConnections {
            plugin: PLUGIN.into()
        }]
    );

    // A second link merges by name with what is stored now: a new primary
    // clears the old one; a link of the same name replaces it.
    let upstream = remote("upstream", GITHUB, "gh:123456789", true);
    let saved = link(upstream.clone()).unwrap();
    let mut demoted = origin.clone();
    demoted.as_object_mut().unwrap().remove("primary");
    assert_eq!(saved["remotes"], json!([demoted, upstream]));
    let replaced = remote("origin", GITLAB, "gl:9", false);
    let saved = link(replaced.clone()).unwrap();
    assert_eq!(saved["remotes"], json!([upstream, replaced]));

    // Refusals: each one leaves the profile exactly as it was.
    let before = profile();
    // Each case has a label, so no refusal prints its URL.
    let refusals = [
        (
            "not on this computer",
            remote("fork", ELSEWHERE, "gl:1", false),
            "not on this computer",
        ),
        (
            "turned off",
            remote("fork", OFF, "gl:1", false),
            "turned off or has no token",
        ),
        (
            "no token",
            remote("fork", NO_TOKEN, "gl:1", false),
            "turned off or has no token",
        ),
        (
            "a GitHub id on GitLab",
            remote("fork", GITLAB, "gh:1", false),
            "not of the connection's provider",
        ),
        (
            "a GitLab id on GitHub",
            remote("fork", GITHUB, "gl:1", false),
            "not of the connection's provider",
        ),
        // A path is never an id (K2), even with the right prefix on a
        // usable connection: the core refuses it.
        (
            "a path as the id",
            remote("fork", GITLAB, "gl:group/app", false),
            "not valid (remoteRepositoryId)",
        ),
        // A URL with a password (K2).
        (
            "a URL with a password",
            json!({ "name": "fork", "connectionId": GITLAB, "remoteRepositoryId": "gl:1",
                "remoteUrl": "https://user:pw@code.example.com/group/app.git" }),
            "not valid (remoteUrl)",
        ),
        // A URL of another server than the connection's.
        (
            "a URL of another server",
            json!({ "name": "fork", "connectionId": GITLAB, "remoteRepositoryId": "gl:1",
                "remoteUrl": "https://evil.example/group/app.git" }),
            "not on the connection's server",
        ),
        // A link names both its connection and the provider's id; without
        // both the agent is not asked.
        (
            "no provider id",
            json!({ "name": "fork", "connectionId": GITLAB }),
            "names a connection",
        ),
        (
            "no connection",
            json!({ "name": "fork", "remoteRepositoryId": "gl:1" }),
            "names a connection",
        ),
    ];
    for (label, remote, message) in refusals {
        let error = link(remote).expect_err(label);
        let error = error.as_str().unwrap_or_default().to_owned();
        assert!(error.contains(message), "{label}: {error}");
        assert_eq!(profile(), before, "{label}");
    }
    // An unknown project or repository changes nothing either.
    for (project, repository) in [
        (
            deckpilot_core::ProjectId::new().to_string(),
            derived.clone(),
        ),
        (
            shop_id.clone(),
            deckpilot_core::RepositoryId::new().to_string(),
        ),
    ] {
        h.call(
            "link_repository_remote",
            json!({ "profileId": work, "projectId": project, "repositoryId": repository,
                "plugin": PLUGIN, "remote": remote("fork", GITLAB, "gl:1", false) }),
        )
        .unwrap_err();
        assert_eq!(profile(), before);
    }
    // The folder's remotes are the agent's answer, asked for by ids only
    // (the agent resolves the folder; the app never sends a path).
    let detected = h.ok(
        "list_repository_remotes",
        json!({ "profileId": work, "projectId": shop_id, "repositoryId": derived }),
    );
    assert_eq!(
        detected,
        json!([{ "name": "origin", "url": "git@code.example.com:group/app.git",
            "pushUrl": "ssh://git@code.example.com/group/push.git" }])
    );
    let asked = agent.requests().pop();
    assert_eq!(
        asked,
        Some(deckpilot_ipc::Request::ListRepositoryRemotes {
            profile: work.parse().unwrap(),
            project: shop_id.parse().unwrap(),
            repository: derived.parse().unwrap(),
        })
    );
    assert_eq!(profile(), before, "reading the remotes writes nothing");
    agent.requests.lock().unwrap().pop();

    // Only connection lists were ever asked for, once per link that names
    // both a connection and an id: 3 links, 8 such refusals and the 2
    // unknown targets. No other request and no profile write through the
    // agent (K3: the app writes the link).
    let requests = agent.requests();
    assert_eq!(requests.len(), 3 + 8 + 2, "{requests:?}");
    assert!(
        requests.iter().all(|r| matches!(
            r,
            deckpilot_ipc::Request::ListPluginConnections { plugin } if plugin == PLUGIN
        )),
        "{requests:?}"
    );
}

/// The Pending tasks commands (protocol 24): empty without an agent; with
/// one, a paused run is listed, answered, ticked to completion and gone,
/// and a refused answer comes back as an error while the run keeps waiting.
#[test]
fn paused_workflow_runs_are_listed_answered_and_ticked() {
    let h = Harness::new();
    let profile = h.ok(
        "create_profile",
        json!({ "name": "Work", "description": "" }),
    );
    let profile_id = profile["id"].as_str().unwrap().to_owned();
    let workflow = h.ok(
        "save_workflow",
        json!({ "profileId": profile_id, "workflow": {
            "id": deckpilot_core::WorkflowId::new(), "name": "Scrum", "steps": [],
            "projectScope": "execution",
            "graph": { "version": 1,
                "nodes": [
                    {"id": "start", "type": "trigger"},
                    {"id": "attended", "type": "question", "prompt": "Attended?",
                     "answer": {"type": "yesNo"}},
                    {"id": "after", "type": "checklist",
                     "items": [{"key": "jira", "label": "Report in JIRA"}]}
                ],
                "edges": [
                    {"from": "start", "to": "attended"},
                    {"from": "attended", "port": "true", "to": "after"}
                ] }
        } }),
    );
    // No agent: nothing to show, no error.
    assert_eq!(h.ok("list_pending_interactions", json!({})), json!([]));

    let (_runtime, _mock) = start_agent(&h.paths);
    h.unlock();
    wait_for(&h, |s| {
        s["running"] == true && s["status"]["activeProfile"]["name"] == "Work"
    });
    let execution = h.ok(
        "start_workflow",
        json!({ "profileId": profile_id, "workflowId": workflow["id"] }),
    );
    let waiting_at = |node: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let runs = h.ok("list_pending_interactions", json!({}));
            if runs[0]["interactions"][0]["node"] == node {
                return runs;
            }
            assert!(std::time::Instant::now() < deadline, "{runs}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let runs = waiting_at("attended");
    assert_eq!(runs[0]["execution"], execution["id"]);

    let refused = h.error(
        "answer_interaction",
        json!({ "executionId": execution["id"], "node": "attended",
                "answer": { "type": "text", "value": "yes" } }),
    );
    assert!(refused.contains("does not fit"), "{refused}");
    h.ok(
        "answer_interaction",
        json!({ "executionId": execution["id"], "node": "attended",
                "answer": { "type": "yesNo", "value": true } }),
    );
    waiting_at("after");
    let done = h.ok(
        "set_checklist_item",
        json!({ "executionId": execution["id"], "node": "after",
                "item": "jira", "checked": true }),
    );
    // The tick completed it and it continued.
    assert_eq!(done, json!(null));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.ok("list_pending_interactions", json!({})) != json!([]) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
