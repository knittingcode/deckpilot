//! `export-facts`: the facts about this commit that public documents state
//! (`docs/generated/facts.json`, docs/releasing.md "Public documents").
//!
//! Every value is read from the code or from a data file of this
//! repository, never typed in: the version from the root `Cargo.toml`, the
//! IPC protocol, database schema and plugin API from their crates, the
//! built-in modules from `deckpilot_modules::builtin`, the bundled plugins
//! from `plugins/first-party/bundled.json` and their locked contracts, the
//! device models from the device catalog, the installers from the packaging
//! matrix (`docs/distribution/targets.toml`) and the release switches from
//! their constants. The README, the documentation and the website render
//! their lists from the file (`tools/docs/public_docs.py`); the release
//! workflow copies it into the release's `release-meta.json`, so the website
//! shows the facts of the published release, not of `main`.
//!
//! The file is facts of a commit, not of a release: the latest published
//! version is never in it (it changes when a release is published, not
//! when the code changes). A test compares the file with a fresh export,
//! so it cannot fall behind the code.

use std::path::Path;

use deckpilot_core::Os;
use deckpilot_device::{ModelCatalog, Platform};
use serde_json::{Map, Value, json};

/// The generated file, relative to the repository root.
pub const FACTS_FILE: &str = "docs/generated/facts.json";
/// Raised when the meaning of a field changes; a reader refuses other
/// versions (the website and `tools/docs/public_docs.py`).
pub const FACTS_VERSION: u64 = 1;
const BUNDLED: &str = "plugins/first-party/bundled.json";
const CONTRACTS: &str = "plugins/first-party/contracts";
const TARGETS: &str = "docs/distribution/targets.toml";

/// The platforms, in the order every list of the file uses.
const PLATFORMS: [(Os, Platform, &str); 3] = [
    (Os::MacOs, Platform::Macos, "macos"),
    (Os::Windows, Platform::Windows, "windows"),
    (Os::Linux, Platform::Linux, "linux"),
];

fn read(root: &Path, path: &str) -> Result<String, String> {
    std::fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}"))
}

fn read_json(root: &Path, path: &str) -> Result<Value, String> {
    serde_json::from_str(&read(root, path)?).map_err(|e| format!("{path}: {e}"))
}

fn to_value(value: impl serde::Serialize) -> Value {
    serde_json::to_value(value).expect("serializable")
}

/// The built-in modules with their action types, and on which platforms
/// each module runs.
fn modules() -> Value {
    let registries: Vec<_> = PLATFORMS
        .iter()
        .map(|(os, _, name)| (*name, deckpilot_modules::builtin(*os).modules()))
        .collect();
    let (_, reference) = &registries[0];
    let list = reference
        .iter()
        .map(|info| {
            let manifest = &info.manifest;
            let platforms: Vec<&str> = registries
                .iter()
                .filter(|(_, infos)| {
                    infos
                        .iter()
                        .any(|other| other.manifest.id == manifest.id && other.supported)
                })
                .map(|(name, _)| *name)
                .collect();
            let actions: Vec<Value> = info
                .action_types
                .iter()
                .map(|action| {
                    json!({
                        "id": action.id.as_str(),
                        "name": action.name,
                        "deprecated": action.deprecated,
                    })
                })
                .collect();
            json!({
                "id": manifest.id.as_str(),
                "name": manifest.name,
                "description": manifest.description,
                "platforms": platforms,
                "enabledByDefault": manifest.enabled_by_default,
                "actionTypes": actions,
            })
        })
        .collect();
    Value::Array(list)
}

/// A manifest string, or the `t:` key it names in the plugin's locale
/// (`locales/<lang>.json`, nested objects); `None` when the locale lacks it.
fn localized(value: &str, locale: &Value) -> Option<String> {
    let Some(key) = value.strip_prefix("t:") else {
        return Some(value.to_owned());
    };
    let mut current = locale;
    for part in key.split('.') {
        current = current.get(part)?;
    }
    current.as_str().map(str::to_owned)
}

/// The plugins every installer bundles, with their names and descriptions
/// in English and Polish from the locked release's contract.
fn bundled_plugins(root: &Path) -> Result<Value, String> {
    let bundled = read_json(root, BUNDLED)?;
    let entries = bundled["plugins"]
        .as_array()
        .ok_or_else(|| format!("{BUNDLED}: no `plugins` list"))?;
    let mut list = Vec::new();
    for entry in entries {
        let id = entry["id"]
            .as_str()
            .ok_or_else(|| format!("{BUNDLED}: an entry without `id` (built from source?)"))?;
        let version = entry["version"]
            .as_str()
            .ok_or_else(|| format!("{BUNDLED}: {id} has no version"))?;
        let class = entry["class"]
            .as_str()
            .ok_or_else(|| format!("{BUNDLED}: {id} has no class"))?;
        let dir = format!("{CONTRACTS}/{id}");
        let manifest = read_json(root, &format!("{dir}/manifest.json"))?;
        if manifest["version"].as_str() != Some(version) {
            return Err(format!(
                "{dir}/manifest.json is version {}, {BUNDLED} locks {version}",
                manifest["version"]
            ));
        }
        let mut names = Map::new();
        let mut descriptions = Map::new();
        for lang in ["en", "pl"] {
            let path = format!("{dir}/locales/{lang}.json");
            let locale = if root.join(&path).exists() {
                read_json(root, &path)?
            } else {
                Value::Null
            };
            for (field, out) in [("name", &mut names), ("description", &mut descriptions)] {
                let raw = manifest[field]
                    .as_str()
                    .ok_or_else(|| format!("{dir}/manifest.json: no {field}"))?;
                // A plain manifest string is the plugin's text in every
                // language; a missing translation falls back to English.
                if let Some(text) = localized(raw, &locale) {
                    out.insert(lang.into(), text.into());
                } else if lang == "en" {
                    return Err(format!("{dir}: `{raw}` is not in locales/en.json"));
                } else {
                    let english = out_get(out, "en");
                    out.insert(lang.into(), english);
                }
            }
        }
        list.push(json!({
            "id": id,
            "version": version,
            "class": class,
            "name": names,
            "description": descriptions,
        }));
    }
    Ok(Value::Array(list))
}

fn out_get(map: &Map<String, Value>, key: &str) -> Value {
    map.get(key).cloned().unwrap_or(Value::Null)
}

/// The device models of the catalog: their controls, whether DeckPilot has
/// a driver, and the evidence per platform.
fn devices() -> Value {
    let catalog = ModelCatalog::builtin();
    let list = catalog
        .iter()
        .map(|model| {
            let caps = &model.capabilities;
            let verification: Map<String, Value> = PLATFORMS
                .iter()
                .map(|(_, platform, name)| {
                    ((*name).to_owned(), to_value(model.verification.level(*platform)))
                })
                .collect();
            json!({
                "id": model.id.as_str(),
                "vendor": model.vendor,
                "name": model.name,
                "keys": caps.keys.as_ref().map(|grid| json!({"rows": grid.rows, "columns": grid.columns})),
                "dials": caps.encoders.as_ref().map(|encoders| encoders.count),
                "touchZones": caps.touch.as_ref().map(|touch| touch.zones),
                "support": to_value(model.support),
                "verification": verification,
            })
        })
        .collect();
    Value::Array(list)
}

/// The installers GitHub releases ship (status `shipping`, and
/// `stable_only` for stable releases only), from the packaging matrix.
fn installers(root: &Path) -> Result<Value, String> {
    let matrix: toml::Table = read(root, TARGETS)?
        .parse()
        .map_err(|e| format!("{TARGETS}: {e}"))?;
    let targets = matrix
        .get("target")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| format!("{TARGETS}: no [[target]]"))?;
    let text = |target: &toml::Value, key: &str| -> Result<String, String> {
        target
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("{TARGETS}: a target without `{key}`"))
    };
    let mut list = Vec::new();
    for target in targets {
        let status = text(target, "status")?;
        if !matches!(status.as_str(), "shipping" | "stable_only") {
            continue;
        }
        let assets: Vec<String> = target
            .get("assets")
            .and_then(toml::Value::as_array)
            .map(|assets| {
                assets
                    .iter()
                    .filter_map(toml::Value::as_str)
                    // The installer, not its updater archive or signature.
                    .filter(|name| {
                        name.contains("{version}")
                            && !Path::new(name)
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("sig"))
                    })
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        list.push(json!({
            "id": text(target, "id")?,
            "os": text(target, "os")?,
            "arch": text(target, "arch")?,
            "format": text(target, "package_format")?,
            "stableOnly": status == "stable_only",
            "signing": text(target, "signing")?,
            "assets": assets,
        }));
    }
    Ok(Value::Array(list))
}

/// The facts of the checkout at `root`, as the committed file has them.
pub fn export(root: &Path) -> Result<String, String> {
    let version = crate::versions::workspace_version(root)?;
    let facts = json!({
        "$comment": "Generated by `cargo run -p deckpilot-dev -- export-facts`; do not edit. \
                     The facts of this commit (docs/releasing.md, \"Public documents\"); the \
                     latest published release is not one of them.",
        "factsVersion": FACTS_VERSION,
        "version": version,
        "ipcProtocol": deckpilot_ipc::PROTOCOL_VERSION,
        "databaseSchema": deckpilot_storage::SqliteStore::supported_schema_version(),
        "pluginApi": deckpilot_plugin_manifest::PROVIDED_API.to_string(),
        "features": {
            // Terminal sessions on Windows: the release switch, not the
            // test-only feature of the Windows CI.
            "windowsTerminalSessions": deckpilot_modules::terminal::WINDOWS_SESSIONS_RELEASED,
        },
        "modules": modules(),
        "bundledPlugins": bundled_plugins(root)?,
        "devices": devices(),
        "installers": installers(root)?,
    });
    Ok(pretty(facts))
}

/// The file's text: keys sorted at every level, whichever map `serde_json`
/// was built with (feature unification may give it insertion order in one
/// build and not in another), two-space indentation, a final newline.
fn pretty(facts: Value) -> String {
    let mut text = serde_json::to_string_pretty(&canonical(facts)).expect("serializable");
    text.push('\n');
    text
}

fn canonical(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, canonical(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

/// The version the committed file names (`check-versions`); `None` in a
/// checkout without the file.
pub fn file_version(root: &Path) -> Result<Option<String>, String> {
    let path = root.join(FACTS_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{FACTS_FILE}: {e}"))?;
    let facts: Value = serde_json::from_str(&text).map_err(|e| format!("{FACTS_FILE}: {e}"))?;
    facts["version"]
        .as_str()
        .map(|v| Some(v.to_owned()))
        .ok_or_else(|| format!("{FACTS_FILE}: no version"))
}

/// Sets the version of the committed file (`set-version`, and so
/// `prepare-release`); a checkout without the file is left alone.
/// Everything else in it comes from code that a version change does not
/// change.
pub fn set_version(root: &Path, version: &str) -> Result<bool, String> {
    let path = root.join(FACTS_FILE);
    if !path.exists() {
        return Ok(false);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{FACTS_FILE}: {e}"))?;
    let mut facts: Value = serde_json::from_str(&text).map_err(|e| format!("{FACTS_FILE}: {e}"))?;
    facts
        .as_object_mut()
        .ok_or_else(|| format!("{FACTS_FILE}: not an object"))?
        .insert("version".into(), version.into());
    std::fs::write(&path, pretty(facts)).map_err(|e| format!("{FACTS_FILE}: {e}"))?;
    Ok(true)
}

/// `export-facts [--check] [--root <dir>]`: writes the file, or with
/// `--check` fails when the committed file differs from a fresh export.
pub fn command(root: &Path, args: &[String]) -> Result<(), String> {
    let root = args
        .iter()
        .position(|a| a == "--root")
        .and_then(|i| args.get(i + 1))
        .map_or_else(|| root.to_path_buf(), Into::into);
    let fresh = export(&root)?;
    let path = root.join(FACTS_FILE);
    if args.iter().any(|a| a == "--check") {
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        if committed != fresh {
            return Err(format!(
                "{FACTS_FILE} is not up to date with the code: run \
                 `cargo run -p deckpilot-dev -- export-facts` and then \
                 `python3 tools/docs/public_docs.py render`, and commit both"
            ));
        }
        println!("{FACTS_FILE} is up to date");
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, fresh).map_err(|e| format!("{FACTS_FILE}: {e}"))?;
    println!("wrote {FACTS_FILE}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// The committed file is what the code says: a change to a module, a
    /// bundled plugin, a device, the packaging matrix, a protocol or a
    /// release switch fails here until the file (and the documents
    /// rendered from it) are regenerated.
    #[test]
    fn the_committed_facts_are_current() {
        let fresh = export(&root()).unwrap();
        let committed = std::fs::read_to_string(root().join(FACTS_FILE)).unwrap_or_default();
        assert!(
            committed == fresh,
            "{FACTS_FILE} is not up to date with the code: run \
             `cargo run -p deckpilot-dev -- export-facts` and \
             `python3 tools/docs/public_docs.py render`, and commit both"
        );
    }

    #[test]
    fn facts_name_what_releases_must_not_claim() {
        let facts: Value = serde_json::from_str(&export(&root()).unwrap()).unwrap();
        assert_eq!(facts["factsVersion"], FACTS_VERSION);
        let terminal = facts["modules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|module| module["id"] == "terminal")
            .unwrap();
        // While the release switch is off, the module lists no Windows.
        if facts["features"]["windowsTerminalSessions"] == false {
            assert!(
                !terminal["platforms"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("windows")),
                "{terminal}"
            );
        }
        for plugin in facts["bundledPlugins"].as_array().unwrap() {
            for lang in ["en", "pl"] {
                assert!(plugin["name"][lang].is_string(), "{plugin}");
                assert!(plugin["description"][lang].is_string(), "{plugin}");
            }
        }
        // No pre-release or planned installer is offered as shipping.
        for installer in facts["installers"].as_array().unwrap() {
            assert!(
                installer["assets"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty()),
                "{installer}"
            );
        }
    }

    #[test]
    fn set_version_changes_only_the_version() {
        let dir = std::env::temp_dir().join(format!("deckpilot-facts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("docs/generated")).unwrap();
        assert!(!set_version(&dir, "9.9.9").unwrap());
        let before = export(&root()).unwrap();
        std::fs::write(dir.join(FACTS_FILE), &before).unwrap();
        assert!(set_version(&dir, "9.9.9").unwrap());
        let after = std::fs::read_to_string(dir.join(FACTS_FILE)).unwrap();
        let (mut a, b): (Value, Value) = (
            serde_json::from_str(&before).unwrap(),
            serde_json::from_str(&after).unwrap(),
        );
        assert_eq!(b["version"], "9.9.9");
        a["version"] = "9.9.9".into();
        assert_eq!(a, b);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
