//! Plugin API 1.15's `keyEffects` permission (`docs/key-effects.md`,
//! "Plugins"): accepted for every publisher with a manifest of
//! [`KEY_EFFECTS_API`] or later, refused below it, reported incompatible
//! by a host that provides less, and described the same way by the Rust
//! model and the bundled JSON Schema. The tests read the level from the
//! constant, so moving it is a one-line change.

use deckpilot_plugin_manifest::{
    ApiLevel, HostEnvironment, Incompatibility, IssueCode, KEY_EFFECTS_API, KeyEffectsScope,
    Manifest, Permission, PermissionKind, Platform, SCHEMA_JSON,
};
use serde_json::{Value, json};

fn schema_ok(value: &Value) -> bool {
    let schema: Value = serde_json::from_str(SCHEMA_JSON).unwrap();
    jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap()
        .is_valid(value)
}

fn level(api: ApiLevel) -> String {
    format!("^{api}")
}

/// The level just below `api` (same major).
fn below(api: ApiLevel) -> ApiLevel {
    ApiLevel::new(api.major, api.minor - 1)
}

/// A plain manifest (the bundling tests' default fixture) of plugin API
/// `api` with one `keyEffects` permission of `scope`.
fn manifest(api: &str, scope: &str) -> Value {
    let mut value: Value = serde_json::from_str(include_str!(
        "../../../plugins/first-party/test-fixtures/example-default/manifest.json"
    ))
    .unwrap();
    // A third-party publisher: every publisher may ask.
    value["id"] = json!("example.effects");
    value["publisher"]["id"] = json!("example");
    value["engines"]["pluginApi"] = json!(api);
    value["permissions"] = json!([
        { "kind": "keyEffects", "scope": scope,
          "justification": "Shows a run's state on the key that started it." }
    ]);
    value
}

fn parse(value: &Value) -> Manifest {
    Manifest::from_json(&value.to_string()).unwrap()
}

fn issues(value: &Value) -> Vec<(String, IssueCode, String)> {
    match parse(value).validate() {
        Ok(()) => Vec::new(),
        Err(errors) => errors
            .0
            .into_iter()
            .map(|i| (i.path, i.code, i.message))
            .collect(),
    }
}

fn host(plugin_api: ApiLevel) -> HostEnvironment {
    HostEnvironment {
        app_version: semver::Version::parse("0.22.0").unwrap(),
        plugin_api,
        platform: Platform::Macos,
    }
}

#[test]
fn a_manifest_of_the_level_with_key_effects_validates() {
    assert_eq!(PermissionKind::KeyEffects.as_str(), "keyEffects");
    assert!(
        !PermissionKind::KeyEffects.is_first_party_only(),
        "every publisher may ask"
    );
    for (scope, parsed) in [
        ("trigger", KeyEffectsScope::Trigger),
        ("layout", KeyEffectsScope::Layout),
        ("devices", KeyEffectsScope::Devices),
    ] {
        let value = manifest(&level(KEY_EFFECTS_API), scope);
        assert!(schema_ok(&value), "{scope}");
        let m = parse(&value);
        assert_eq!(issues(&value), [], "{scope}");
        assert!(matches!(
            &m.permissions[..],
            [Permission::KeyEffects { scope, .. }] if *scope == parsed
        ));
        // It round-trips.
        let back = parse(&serde_json::from_str(&m.to_json_pretty()).unwrap());
        assert_eq!(back, m);
    }
}

#[test]
fn below_the_level_the_permission_is_refused() {
    let value = manifest(&level(below(KEY_EFFECTS_API)), "trigger");
    let found = issues(&value);
    assert!(
        found
            .iter()
            .any(|(path, code, message)| path == "permissions[0]"
                && *code == IssueCode::Conflict
                && message.contains(&format!("`^{KEY_EFFECTS_API}`"))),
        "{found:?}"
    );
    // The schema cannot tell levels apart; the validator does.
    assert!(schema_ok(&value));
}

#[test]
fn a_host_below_the_level_reports_the_plugin_incompatible() {
    let m = parse(&manifest(&level(KEY_EFFECTS_API), "trigger"));
    let older = below(KEY_EFFECTS_API);
    let refused = m.check_compatibility(&host(older)).unwrap_err();
    assert!(
        refused.iter().any(
            |why| matches!(why, Incompatibility::PluginApi { actual, .. } if *actual == older)
        ),
        "{refused:?}"
    );
    let text = refused[0].to_string();
    assert!(text.contains(&KEY_EFFECTS_API.to_string()), "{text}");
    m.check_compatibility(&host(KEY_EFFECTS_API)).unwrap();
}

#[test]
fn malformed_declarations_do_not_parse() {
    let mut no_scope = manifest(&level(KEY_EFFECTS_API), "trigger");
    no_scope["permissions"][0]
        .as_object_mut()
        .unwrap()
        .remove("scope");
    assert!(!schema_ok(&no_scope));
    assert!(Manifest::from_json(&no_scope.to_string()).is_err());

    let other = manifest(&level(KEY_EFFECTS_API), "everything");
    assert!(!schema_ok(&other));
    assert!(Manifest::from_json(&other.to_string()).is_err());

    let mut pixels = manifest(&level(KEY_EFFECTS_API), "trigger");
    pixels["permissions"][0]["images"] = json!(true);
    assert!(!schema_ok(&pixels));
    assert!(Manifest::from_json(&pixels.to_string()).is_err());
}

#[test]
fn older_manifests_are_unaffected() {
    // A plugin that never asked validates as before, at any level.
    let mut value = manifest("^1.0", "trigger");
    value["permissions"] = json!([]);
    assert!(schema_ok(&value));
    assert_eq!(issues(&value), []);
    parse(&value)
        .check_compatibility(&host(ApiLevel::new(1, 0)))
        .unwrap();
}
