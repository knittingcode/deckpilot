//! A connection imported from an old plugin (Git Providers design §11.2,
//! PR-10) through the manager, as the agent's `importLegacyConnection`
//! does it: the old plugin's credential, settings and consents are never
//! changed or deleted, before or after the new connection was verified,
//! and whatever that verification found (owner decision F2); the old
//! plugin's time limit becomes the successor's setting with the
//! connection, all or nothing (A9).

#![cfg(feature = "sqlcipher")]

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use common::{Env, base_permissions, grants_of, id, key, package_for};
use deckpilot_plugin_manifest::{HttpMethod, PackageDigest, PluginId};
use deckpilot_plugin_package::VerifiedPackage;
use deckpilot_plugin_store::{
    ConnectionProbe, ConnectionStatus, Consent, Deployment, InstallSource, LegacyImport,
    NewConnection, PluginData, PluginManager, StoreError,
};
use serde_json::{Value, json};

const SUCCESSOR: &str = "deckpilot.git-providers";
const CONNECTION: &str = "cn_01JD7Q0000000000000000000A";
const OLD_TOKEN: &str = "dp-test-legacy-token-value";
const TIME_LIMIT: &str = "legacyGithubTimeoutSeconds";

fn successor() -> PluginId {
    PluginId::parse(SUCCESSOR).unwrap()
}

/// The connections fixture (first-party, bundled), with the legacy time
/// limit settings of `official/git-providers`.
fn successor_manifest() -> Value {
    let mut m: Value = serde_json::from_str(include_str!(
        "../../deckpilot-plugin-manifest/tests/fixtures/connections-manifest.json"
    ))
    .unwrap();
    let field = |key: &str| {
        json!({
            "key": key, "label": key, "required": true,
            "kind": {"type": "integer", "min": 1, "max": 120},
            "default": {"type": "integer", "value": 20},
            "portability": "portable"
        })
    };
    m["contributes"]["settings"] = json!({
        "portabilityVersion": 1,
        "fields": [field("legacyGithubTimeoutSeconds"), field("legacyGitlabTimeoutSeconds")]
    });
    m
}

/// Plain text for every `t:` key (the package has no locales).
fn untranslated(value: &mut Value) {
    match value {
        Value::String(s) if s.starts_with("t:") => *s = s[2..].to_owned(),
        Value::Array(items) => items.iter_mut().for_each(untranslated),
        Value::Object(map) => map.values_mut().for_each(untranslated),
        _ => {}
    }
}

/// The successor as the application bundle ships it.
fn bundled_successor() -> VerifiedPackage {
    let mut manifest = successor_manifest();
    untranslated(&mut manifest);
    let map = manifest.as_object_mut().unwrap();
    map.remove("defaultLocale");
    map.remove("locales");
    let files: deckpilot_plugin_package::Files = [
        (
            "manifest.json",
            serde_json::to_vec_pretty(&manifest).unwrap(),
        ),
        (
            "plugin.wasm",
            deckpilot_plugin_package::wasm::minimal_abi_module_with_note(SUCCESSOR),
        ),
        ("LICENSE", b"Apache-2.0\n".to_vec()),
        ("README.md", b"# Git Providers\n".to_vec()),
        (
            "assets/icon-128.png",
            (0..300_u32).map(|n| (n * 37 % 251) as u8).collect(),
        ),
    ]
    .into_iter()
    .map(|(path, bytes)| (path.to_owned(), bytes))
    .collect();
    let expected = deckpilot_plugin_package::ExpectedFiles {
        id: successor(),
        version: semver::Version::new(0, 1, 0),
        files: files
            .iter()
            .map(|(path, bytes)| {
                (
                    path.clone(),
                    PackageDigest {
                        sha256: deckpilot_plugin_package::sha256(bytes),
                        size: bytes.len() as u64,
                    },
                )
            })
            .collect(),
    };
    deckpilot_plugin_package::verify_bundled_files(
        files,
        &expected,
        &deckpilot_plugin_package::Limits::default(),
    )
    .unwrap()
}

/// The old plugin (the store fixture: a `token` credential slot and
/// settings) with its token and a saved setting, and the successor, both
/// installed with every grant.
fn installed(env: &Env) -> PluginManager {
    let mut manager = env.open();
    let old = package_for(common::ID, "1.0.0", &base_permissions());
    manager
        .install(
            &old,
            &InstallSource::Sideload,
            &Consent::all(&grants_of(&old), "user"),
        )
        .unwrap();
    manager.set_credential(&id(), "token", OLD_TOKEN).unwrap();
    manager
        .set_settings(&id(), &BTreeMap::from([("pollMinutes".into(), json!(7))]))
        .unwrap();
    let new = bundled_successor();
    manager
        .install(&new, &InstallSource::Bundled, &Consent::none("bundled"))
        .unwrap();
    // The user's consent to what it declares (connections among them).
    manager
        .grant(&successor(), &Consent::all(&grants_of(&new), "user"))
        .unwrap();
    manager
}

fn imported(id: &str) -> NewConnection {
    NewConnection {
        id: id.into(),
        type_id: "github".into(),
        display_name: "GitHub".into(),
        deployment: Deployment::Cloud,
        origin: "https://api.github.com".into(),
        path_prefix: None,
        web_origin: "https://github.com".into(),
        methods: vec![HttpMethod::Get],
        private_network: false,
        legacy_source: Some(common::ID.into()),
    }
}

fn data(env: &Env) -> PluginData {
    PluginData::open(
        &env.data_dir().join("plugins/plugins.db"),
        &key(),
        Duration::from_secs(5),
    )
    .unwrap()
}

/// Everything of the old plugin's that an import must never touch.
#[derive(Debug, PartialEq)]
struct OldPlugin {
    token: Option<String>,
    settings: BTreeMap<String, Value>,
    consents: usize,
    credentials: usize,
}

fn old_plugin(env: &Env, manager: &PluginManager) -> OldPlugin {
    OldPlugin {
        token: data(env)
            .credential_secret(&id(), "token")
            .unwrap()
            .map(|s| s.expose().to_owned()),
        settings: manager.store().settings(&id()).unwrap(),
        consents: manager.store().user_origins(&id()).unwrap().len(),
        credentials: manager.store().credentials(&id()).unwrap().len(),
    }
}

/// F2: the import copies the token and keeps the old one; the new
/// connection is `untested` until verified; a failed verification
/// (unauthorized, unreachable) changes nothing of the old plugin's, and a
/// second import neither re-copies the token nor touches either side.
#[test]
fn the_old_credential_outlives_a_failed_verification() {
    let env = Env::new();
    let mut manager = installed(&env);
    let before = old_plugin(&env, &manager);
    assert_eq!(before.token.as_deref(), Some(OLD_TOKEN));

    let outcome = manager
        .import_legacy_connection(
            &successor(),
            &id(),
            &imported(CONNECTION),
            Some("token"),
            &BTreeMap::from([(TIME_LIMIT.to_owned(), json!(45))]),
            "user:migration:plugin:acme.github-prs",
        )
        .unwrap();
    assert_eq!(
        outcome,
        LegacyImport::Created {
            connection: CONNECTION.into(),
            with_secret: true
        }
    );
    assert_eq!(old_plugin(&env, &manager), before, "the import");
    let rows = manager.store().connections(&successor()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].status,
        ConnectionStatus::Untested,
        "not verified yet"
    );

    for failed in [
        ConnectionStatus::Unauthorized,
        ConnectionStatus::Unreachable,
    ] {
        manager
            .record_connection_probe(
                &successor(),
                CONNECTION,
                &ConnectionProbe {
                    status: failed,
                    detail: None,
                    account_label: None,
                    capabilities: None,
                },
            )
            .unwrap();
        assert_eq!(
            manager.store().connections(&successor()).unwrap()[0].status,
            failed
        );
        assert_eq!(old_plugin(&env, &manager), before, "{failed:?}");
    }

    // Importing again: the connection made before, nothing written.
    let again = manager
        .import_legacy_connection(
            &successor(),
            &id(),
            &imported("cn_01JD7Q0000000000000000000B"),
            Some("token"),
            &BTreeMap::from([(TIME_LIMIT.to_owned(), json!(90))]),
            "user:migration:plugin:acme.github-prs",
        )
        .unwrap();
    assert_eq!(
        again,
        LegacyImport::Existing {
            connection: CONNECTION.into(),
            has_secret: true
        }
    );
    assert_eq!(old_plugin(&env, &manager), before, "a second import");
    assert_eq!(
        manager.store().settings(&successor()).unwrap()[TIME_LIMIT],
        json!(45),
        "a second import keeps what the first carried over"
    );

    // Verified at last: still nothing of the old plugin's changes (the
    // old one is removed only by the user, never by the migration).
    manager
        .record_connection_probe(
            &successor(),
            CONNECTION,
            &ConnectionProbe {
                status: ConnectionStatus::Ok,
                detail: None,
                account_label: Some("octocat".into()),
                capabilities: None,
            },
        )
        .unwrap();
    assert_eq!(old_plugin(&env, &manager), before, "verified");
}

/// A9: the old time limit is written with the connection, replacing a
/// value the successor had for that key and keeping its other settings;
/// a setting the successor does not declare refuses the whole import
/// (no connection, no secret, no settings).
#[test]
fn the_time_limit_is_carried_with_the_connection_or_not_at_all() {
    let env = Env::new();
    let mut manager = installed(&env);
    let before = old_plugin(&env, &manager);
    manager
        .set_settings(
            &successor(),
            &BTreeMap::from([
                (TIME_LIMIT.to_owned(), json!(20)),
                ("legacyGitlabTimeoutSeconds".to_owned(), json!(33)),
            ]),
        )
        .unwrap();

    let refused = manager
        .import_legacy_connection(
            &successor(),
            &id(),
            &imported(CONNECTION),
            Some("token"),
            &BTreeMap::from([("timeoutSeconds".to_owned(), json!(45))]),
            "user:migration:plugin:acme.github-prs",
        )
        .unwrap_err();
    assert!(matches!(refused, StoreError::InvalidData(_)), "{refused:?}");
    assert_eq!(
        manager.store().connections(&successor()).unwrap(),
        Vec::new()
    );
    assert_eq!(
        manager.store().settings(&successor()).unwrap()[TIME_LIMIT],
        json!(20)
    );
    assert_eq!(old_plugin(&env, &manager), before);

    manager
        .import_legacy_connection(
            &successor(),
            &id(),
            &imported(CONNECTION),
            None,
            &BTreeMap::from([(TIME_LIMIT.to_owned(), json!(45))]),
            "user:migration:plugin:acme.github-prs",
        )
        .unwrap();
    let settings = manager.store().settings(&successor()).unwrap();
    assert_eq!(settings[TIME_LIMIT], json!(45), "not silently 20 s");
    assert_eq!(settings["legacyGitlabTimeoutSeconds"], json!(33));
    let rows = manager.store().connections(&successor()).unwrap();
    assert_eq!(rows[0].status, ConnectionStatus::NeedsReconnect);
    assert_eq!(old_plugin(&env, &manager), before);
}

/// A failure after the connection was written (a token that cannot
/// travel in a header) rolls back the connection and the carried time
/// limit together; the old token stays.
#[test]
fn a_failed_import_carries_nothing() {
    let env = Env::new();
    let mut manager = installed(&env);
    manager
        .set_credential(&id(), "token", "dp-test\tlegacy")
        .unwrap();
    let before = old_plugin(&env, &manager);
    assert!(
        manager
            .import_legacy_connection(
                &successor(),
                &id(),
                &imported(CONNECTION),
                Some("token"),
                &BTreeMap::from([(TIME_LIMIT.to_owned(), json!(45))]),
                "user:migration:plugin:acme.github-prs",
            )
            .is_err()
    );
    assert_eq!(
        manager.store().connections(&successor()).unwrap(),
        Vec::new()
    );
    assert!(manager.store().settings(&successor()).unwrap().is_empty());
    assert_eq!(old_plugin(&env, &manager), before);
}
