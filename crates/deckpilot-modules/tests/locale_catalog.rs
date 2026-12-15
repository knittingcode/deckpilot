//! The English catalog of the built-in modules' texts in the app
//! (`apps/desktop/src/i18n/locales/en`: `actions:builtInTypes` and
//! `settings:builtInModules`, docs/i18n.md "Built-in modules") is the
//! manifests' own English, word for word, on every platform. A manifest
//! text that changes fails here until the catalog (and its translations)
//! follow; until then the app shows the manifest's text, never a stale one.

use std::collections::BTreeMap;

use deckpilot_core::Os;
use deckpilot_modules::builtin;
use serde_json::Value;

fn catalog(namespace: &str, section: &str) -> Value {
    let path = format!(
        "{}/../../apps/desktop/src/i18n/locales/en/{namespace}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let json: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    json[section].clone()
}

/// Every text of the built-in modules a catalog key stands for, by that key
/// (`deck_next-page.name`, `http.config.maxResponseKb.label`), on every platform.
fn manifest_texts() -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let mut types = BTreeMap::new();
    let mut modules = BTreeMap::new();
    for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Other] {
        for module in builtin(os).modules() {
            let module = serde_json::to_value(module).unwrap();
            let id = module["id"].as_str().unwrap().to_owned();
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            modules.insert(format!("{id}.name"), text(&module["name"]));
            modules.insert(format!("{id}.description"), text(&module["description"]));
            for page in module["pages"].as_array().unwrap() {
                modules.insert(
                    format!("{id}.pages.{}", text(&page["id"])),
                    text(&page["title"]),
                );
            }
            for spec in module["config"].as_array().unwrap() {
                let key = text(&spec["key"]);
                modules.insert(format!("{id}.config.{key}.label"), text(&spec["label"]));
                if let Some(description) = spec["description"].as_str() {
                    modules.insert(
                        format!("{id}.config.{key}.description"),
                        description.to_owned(),
                    );
                }
            }
            for action in module["actionTypes"].as_array().unwrap() {
                let key = text(&action["id"]).replace('.', "_");
                types.insert(format!("{key}.name"), text(&action["name"]));
                types.insert(format!("{key}.description"), text(&action["description"]));
            }
        }
    }
    (types, modules)
}

/// The catalog's entries, flattened to dotted keys.
fn flatten(value: &Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(value, &path, out);
            }
        }
        Value::String(text) => {
            out.insert(prefix.to_owned(), text.clone());
        }
        other => panic!("{prefix}: not a text: {other}"),
    }
}

/// The System actions the app names itself (`NAMES` in
/// `apps/desktop/src/lib/system-actions.ts`, `actions:system.*`): never in
/// this catalog.
const NAMED_BY_THE_APP: [&str; 5] = [
    "system_open-url",
    "system_open-file",
    "system_open-directory",
    "system_open-app",
    "system_close-app",
];

fn check(name: &str, catalog: &Value, manifests: &BTreeMap<String, String>) {
    let mut entries = BTreeMap::new();
    flatten(catalog, "", &mut entries);
    let mut problems = Vec::new();
    for (key, english) in &entries {
        match manifests.get(key) {
            None => problems.push(format!("{name}.{key}: no built-in manifest text")),
            Some(text) if text != english => problems.push(format!(
                "{name}.{key}: the catalog says {english:?}, the manifest {text:?}"
            )),
            Some(_) => {}
        }
    }
    for key in manifests.keys() {
        let named = NAMED_BY_THE_APP.iter().any(|id| {
            key.strip_prefix(id)
                .is_some_and(|rest| rest.starts_with('.'))
        });
        if !named && !entries.contains_key(key) {
            problems.push(format!("{name}.{key}: missing from the catalog"));
        }
    }
    assert!(
        problems.is_empty(),
        "update apps/desktop/src/i18n/locales/*/ (docs/i18n.md, \"Built-in modules\"):\n{}",
        problems.join("\n")
    );
}

#[test]
fn the_english_catalog_is_the_manifests_english() {
    let (types, modules) = manifest_texts();
    check(
        "actions:builtInTypes",
        &catalog("actions", "builtInTypes"),
        &types,
    );
    check(
        "settings:builtInModules",
        &catalog("settings", "builtInModules"),
        &modules,
    );
}
