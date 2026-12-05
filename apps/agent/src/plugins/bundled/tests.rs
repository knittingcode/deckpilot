//! Seeding against a real plugin store in a temporary data directory, with
//! the test fixture `plugins/first-party/test-fixtures/example-default`
//! (a minimal ABI 1 module stands in for its built `plugin.wasm`; the end
//! to end test `tests/plugins_bundled.rs` runs the real one).

use std::path::Path;

use deckpilot_plugin_bundled::{BUNDLED_DIR, BundleClass, Pins};
use deckpilot_plugin_store::{
    GrantSource, GrantStatus, ManagerOptions, PluginState, Retention, StoreKey, TombstoneDecision,
};
use semver::Version;
use serde_json::{Value, json};

use super::*;

const ID: &str = "deckpilot.example-default";
const FIXTURE: &str = "../../plugins/first-party/test-fixtures/example-default";

fn id() -> PluginId {
    PluginId::parse(ID).unwrap()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(FIXTURE)
            .join(name),
    )
    .unwrap()
}

/// A temporary data directory and application resources.
struct Env {
    root: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn data(&self) -> PathBuf {
        self.root.path().join("data")
    }

    fn bundled(&self) -> PathBuf {
        self.root.path().join("resources").join(BUNDLED_DIR)
    }

    /// The plugin store, as the agent opens it at start-up or unlock.
    fn open(&self) -> PluginManager {
        PluginManager::open(
            &self.data(),
            &StoreKey::from_bytes([0x42; 32]),
            ManagerOptions::default(),
        )
        .unwrap()
    }

    /// Writes the fixture at `version` with `permissions` into the
    /// resources and returns the bundle the agent would see, pinned to
    /// exactly these files.
    fn bundle(&self, version: &str, permissions: &Value, class: BundleClass) -> Bundle {
        self.bundle_with(version, permissions, class, |_| {})
    }

    /// [`Env::bundle`] with the manifest changed by `edit` first.
    fn bundle_with(
        &self,
        version: &str,
        permissions: &Value,
        class: BundleClass,
        edit: impl FnOnce(&mut Value),
    ) -> Bundle {
        let dir = self.bundled().join(ID);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        let mut manifest: Value = serde_json::from_slice(&fixture("manifest.json")).unwrap();
        manifest["version"] = version.into();
        manifest["permissions"] = permissions.clone();
        edit(&mut manifest);
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("plugin.wasm"),
            deckpilot_plugin_package::wasm::minimal_abi_module_with_note(version),
        )
        .unwrap();
        std::fs::write(dir.join("LICENSE"), fixture("LICENSE")).unwrap();
        std::fs::write(
            dir.join("assets/icon-128.png"),
            fixture("assets/icon-128.png"),
        )
        .unwrap();
        let pins = Pins::compute(
            &self.bundled(),
            &[(id(), Version::parse(version).unwrap(), class)],
        )
        .unwrap();
        Bundle {
            dir: Some(self.bundled()),
            pins,
            trust: Ok(()),
            plugin_api: None,
        }
    }

    fn default_bundle(&self) -> Bundle {
        self.bundle("0.1.0", &notifications(), BundleClass::Default)
    }
}

fn notifications() -> Value {
    json!([{ "kind": "notifications", "justification": "Test fixture: low tier." }])
}

/// Notifications (low) and a network host (medium).
fn with_network() -> Value {
    json!([
        { "kind": "notifications", "justification": "Test fixture: low tier." },
        {
            "kind": "network",
            "hosts": ["api.example.com"],
            "justification": "Test fixture: medium tier, needs consent."
        }
    ])
}

fn only(report: Vec<(PluginId, Seeded)>) -> Seeded {
    assert_eq!(report.len(), 1, "{report:?}");
    report.into_iter().next().unwrap().1
}

fn record(manager: &PluginManager) -> Option<PluginRecord> {
    manager.store().plugin(&id()).unwrap()
}

#[test]
fn a_fresh_data_directory_is_seeded_offline() {
    let env = Env::new();
    let bundle = env.default_bundle();
    let mut manager = env.open();
    let outcome = only(seed(&mut manager, &bundle));
    if super::super::execution_supported() {
        assert_eq!(outcome, Seeded::Enabled);
    }
    let record = record(&manager).unwrap();
    assert_eq!(record.source, InstallSource::Bundled);
    assert_eq!(record.active().unwrap().version, Version::new(0, 1, 0));
    // Exactly the low-tier permission it declares, recorded as derived.
    let grants = manager.store().grants(&id()).unwrap();
    assert_eq!(grants.len(), 1, "{grants:?}");
    assert_eq!(grants[0].key.to_string(), "notifications");
    assert_eq!(grants[0].status, GrantStatus::Granted);
    assert_eq!(grants[0].source, GrantSource::Derived);
    assert_eq!(grants[0].decided_by, decided_by());

    // Idempotent: the next start finds the pinned copy intact.
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);
    drop(manager);
    let mut manager = env.open();
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);
    let dir = manager
        .layout()
        .resolve(&record.active().unwrap().install_dir);
    let record = manager.store().plugin(&id()).unwrap().unwrap();
    assert!(
        check_installed(&mut manager, &bundle, &record, &dir)
            .unwrap()
            .is_some()
    );
}

#[test]
fn nothing_pinned_means_nothing_seeded() {
    let env = Env::new();
    let mut bundle = env.default_bundle();
    bundle.pins = Pins::empty();
    let mut manager = env.open();
    assert_eq!(seed(&mut manager, &bundle), Vec::new());
    assert!(record(&manager).is_none());
}

#[test]
fn tampered_files_are_refused_at_seeding() {
    for file in ["plugin.wasm", "manifest.json", "LICENSE"] {
        let env = Env::new();
        let bundle = env.default_bundle();
        let path = env.bundled().join(ID).join(file);
        let mut bytes = std::fs::read(&path).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0x01;
        std::fs::write(&path, bytes).unwrap();
        let mut manager = env.open();
        let outcome = only(seed(&mut manager, &bundle));
        assert!(
            matches!(&outcome, Seeded::Failed(why) if why.contains(file)),
            "{file}: {outcome:?}"
        );
        assert!(record(&manager).is_none(), "{file}");
    }

    // A swapped-in extra file, or one missing.
    let env = Env::new();
    let bundle = env.default_bundle();
    std::fs::write(env.bundled().join(ID).join("plugin.js"), "x").unwrap();
    let mut manager = env.open();
    assert!(matches!(
        only(seed(&mut manager, &bundle)),
        Seeded::Failed(_)
    ));
    std::fs::remove_file(env.bundled().join(ID).join("plugin.js")).unwrap();
    std::fs::remove_file(env.bundled().join(ID).join("LICENSE")).unwrap();
    assert!(matches!(
        only(seed(&mut manager, &bundle)),
        Seeded::Failed(_)
    ));
    assert!(record(&manager).is_none());
}

#[test]
fn a_tampered_installed_copy_is_refused_at_load_and_marked_broken() {
    for file in ["plugin.wasm", "manifest.json"] {
        let env = Env::new();
        let bundle = env.default_bundle();
        let mut manager = env.open();
        seed(&mut manager, &bundle);
        let record = record(&manager).unwrap();
        let dir = manager
            .layout()
            .resolve(&record.active().unwrap().install_dir);
        let path = dir.join(file);
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        std::fs::write(&path, bytes).unwrap();

        let problem = check_installed(&mut manager, &bundle, &record, &dir).unwrap_err();
        assert!(problem.contains(file), "{problem}");
        assert_eq!(
            manager.store().plugin(&id()).unwrap().unwrap().state,
            PluginState::Broken
        );
        // And seeding at the next start reports it, without repairing it.
        assert!(matches!(
            only(seed(&mut manager, &bundle)),
            Seeded::Broken(_)
        ));
    }

    // The bytes handed to the host are checked too.
    let env = Env::new();
    let bundle = env.default_bundle();
    let mut manager = env.open();
    seed(&mut manager, &bundle);
    let record = record(&manager).unwrap();
    let pin = bundle.pin_of(&record).cloned();
    assert!(check_module(&mut manager, &record, pin.as_ref(), b"\0asm\x01\0\0\0").is_err());
    let module = deckpilot_plugin_package::wasm::minimal_abi_module_with_note("0.1.0");
    // (The first check marked it broken; the right bytes still pass.)
    assert!(check_module(&mut manager, &record, pin.as_ref(), &module).is_ok());
}

#[test]
fn an_installed_bundled_version_the_agent_does_not_pin_is_refused() {
    let env = Env::new();
    let bundle = env.default_bundle();
    let mut manager = env.open();
    seed(&mut manager, &bundle);
    let record = record(&manager).unwrap();
    let dir = manager
        .layout()
        .resolve(&record.active().unwrap().install_dir);
    // Another agent build: it pins nothing (or another version).
    let other = Bundle {
        pins: Pins::empty(),
        ..bundle
    };
    let before = manager.store().plugin(&id()).unwrap().unwrap().state;
    let problem = check_installed(&mut manager, &other, &record, &dir).unwrap_err();
    assert!(problem.contains("pins no bundled"), "{problem}");
    // Refused, but not marked broken: nothing is known to be wrong with it
    // (an update to the pinned version may wait for the user's consent).
    assert_eq!(
        manager.store().plugin(&id()).unwrap().unwrap().state,
        before
    );
}

#[test]
fn a_user_disable_sticks_across_restarts() {
    let env = Env::new();
    let bundle = env.default_bundle();
    {
        let mut manager = env.open();
        seed(&mut manager, &bundle);
        if record(&manager).unwrap().state != PluginState::Enabled {
            // Platforms that cannot run plugins: enable is refused anyway.
            return;
        }
        manager.disable_by_user(&id()).unwrap();
    }
    for _ in 0..2 {
        let mut manager = env.open();
        assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);
        assert_eq!(record(&manager).unwrap().state, PluginState::Disabled);
    }
    // A newer app with a newer bundled version updates it, and it stays
    // disabled with the user's tombstone: it loads when turned on again.
    let newer = env.bundle("0.2.0", &notifications(), BundleClass::Default);
    let mut manager = env.open();
    assert_eq!(only(seed(&mut manager, &newer)), Seeded::Updated);
    let stored = record(&manager).unwrap();
    assert_eq!(stored.state, PluginState::Disabled);
    assert_eq!(stored.active().unwrap().version, Version::new(0, 2, 0));
    assert_eq!(
        manager.store().tombstone(&id()).unwrap().unwrap().decision,
        TombstoneDecision::Disabled
    );
}

#[test]
fn a_user_uninstall_sticks_across_restarts() {
    let env = Env::new();
    let bundle = env.default_bundle();
    {
        let mut manager = env.open();
        seed(&mut manager, &bundle);
        manager
            .uninstall_by_user(&id(), Retention::default())
            .unwrap();
    }
    for _ in 0..2 {
        let mut manager = env.open();
        let outcome = only(seed(&mut manager, &bundle));
        assert!(
            matches!(&outcome, Seeded::Skipped(why) if why.contains("uninstalled by the user")),
            "{outcome:?}"
        );
        assert!(record(&manager).is_none());
        assert_eq!(
            manager.store().tombstone(&id()).unwrap().unwrap().decision,
            TombstoneDecision::Uninstalled
        );
    }
    // The agent's own uninstall (not the user's) leaves no tombstone.
    let env = Env::new();
    let mut manager = env.open();
    seed(&mut manager, &env.default_bundle());
    manager.uninstall(&id()).unwrap();
    assert!(manager.store().tombstone(&id()).unwrap().is_none());
}

#[test]
fn no_permission_beyond_the_low_tier_is_granted() {
    let env = Env::new();
    let bundle = env.bundle("0.1.0", &with_network(), BundleClass::Default);
    let mut manager = env.open();
    let outcome = only(seed(&mut manager, &bundle));
    let Seeded::AwaitingConsent(waiting) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        waiting.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["network:api.example.com"]
    );
    let record = record(&manager).unwrap();
    assert_eq!(record.state, PluginState::Disabled);
    let grants = manager.store().grants(&id()).unwrap();
    assert_eq!(
        grants.iter().map(|g| g.key.to_string()).collect::<Vec<_>>(),
        ["notifications"]
    );
    assert!(grants.iter().all(|g| g.source == GrantSource::Derived));
    // A later start neither grants nor enables anything more.
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);
    assert_eq!(manager.store().grants(&id()).unwrap(), grants);
    assert_eq!(record_state(&manager), PluginState::Disabled);
}

fn record_state(manager: &PluginManager) -> PluginState {
    record(manager).unwrap().state
}

#[test]
fn an_agent_disabled_plugin_is_never_re_enabled_by_seeding() {
    let env = Env::new();
    let bundle = env.default_bundle();
    let mut manager = env.open();
    seed(&mut manager, &bundle);
    if record_state(&manager) != PluginState::Enabled {
        return;
    }
    // A crash loop or a broker failure: the agent's own disable.
    manager.disable(&id()).unwrap();
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);
    assert_eq!(record_state(&manager), PluginState::Disabled);
}

#[test]
fn migration_class_plugins_are_not_seeded() {
    let env = Env::new();
    let bundle = env.bundle("0.1.0", &notifications(), BundleClass::Migration);
    let mut manager = env.open();
    assert!(matches!(
        only(seed(&mut manager, &bundle)),
        Seeded::Skipped(_)
    ));
    assert!(record(&manager).is_none());
}

#[test]
fn an_untrusted_bundle_is_not_seeded() {
    let env = Env::new();
    let mut bundle = env.default_bundle();
    bundle.trust = Err("the code seal does not verify".into());
    let mut manager = env.open();
    let outcome = only(seed(&mut manager, &bundle));
    assert!(
        matches!(&outcome, Seeded::Failed(why) if why.contains("code seal")),
        "{outcome:?}"
    );
    assert!(record(&manager).is_none());
}

#[test]
fn updates_go_forward_only_and_only_for_bundled_copies() {
    let env = Env::new();
    let mut manager = env.open();
    seed(&mut manager, &env.default_bundle());
    let enabled = record_state(&manager);

    // A newer app: the bundled copy is updated, in place.
    let newer = env.bundle("0.2.0", &notifications(), BundleClass::Default);
    assert_eq!(only(seed(&mut manager, &newer)), Seeded::Updated);
    let record = record(&manager).unwrap();
    assert_eq!(record.active().unwrap().version, Version::new(0, 2, 0));
    assert_eq!(record.state, enabled);
    assert_eq!(record.source, InstallSource::Bundled);

    // An older app never downgrades it.
    let older = env.bundle("0.1.0", &notifications(), BundleClass::Default);
    let outcome = only(seed(&mut manager, &older));
    assert!(
        matches!(&outcome, Seeded::Skipped(why) if why.contains("newer")),
        "{outcome:?}"
    );

    // New medium-tier permissions in a bundled update wait for the user.
    let escalating = env.bundle("0.3.0", &with_network(), BundleClass::Default);
    assert_eq!(
        only(seed(&mut manager, &escalating)),
        Seeded::UpdateAwaitingConsent
    );
    let record = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version, Version::new(0, 2, 0));
    assert_eq!(record.staged().unwrap().version, Version::new(0, 3, 0));
}

#[test]
fn a_copy_from_a_registry_is_left_alone() {
    let env = Env::new();
    let bundle = env.default_bundle();
    let package =
        deckpilot_plugin_bundled::verify_bundled(&env.bundled().join(ID), &bundle.pins.plugins[0])
            .unwrap();
    let mut manager = env.open();
    manager
        .install(
            &package,
            &InstallSource::Registry {
                registry: "https://registry.example".into(),
            },
            &Consent::none("user"),
        )
        .unwrap();
    let newer = env.bundle("0.2.0", &notifications(), BundleClass::Default);
    let outcome = only(seed(&mut manager, &newer));
    assert!(
        matches!(&outcome, Seeded::Skipped(why) if why.contains("registry")),
        "{outcome:?}"
    );
    let record = record(&manager).unwrap();
    assert_eq!(record.active().unwrap().version, Version::new(0, 1, 0));
    // Registry copies are trusted by the registry, not by the pins.
    let dir = manager
        .layout()
        .resolve(&record.active().unwrap().install_dir);
    assert_eq!(
        check_installed(&mut manager, &newer, &record, &dir).unwrap(),
        None
    );
}

// ------------------------------------------------------------------ restore

/// The fixture with one optional text setting, `greeting`.
fn with_setting(manifest: &mut Value) {
    manifest["contributes"]["settings"] = json!({
        "portabilityVersion": 1,
        "fields": [{
            "key": "greeting",
            "label": "Greeting",
            "description": "Test fixture: a setting kept for a reinstall.",
            "required": false,
            "kind": { "type": "text", "maxLength": 32 },
            "portability": "portable"
        }]
    });
}

fn tamper(path: &Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).unwrap();
    let mut bytes = std::fs::read(path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    std::fs::write(path, bytes).unwrap();
}

fn installed_dir(manager: &PluginManager) -> PathBuf {
    let record = record(manager).unwrap();
    manager
        .layout()
        .resolve(&record.active().unwrap().install_dir)
}

#[test]
fn a_user_uninstall_is_undone_by_a_restore_with_the_kept_settings() {
    let env = Env::new();
    let bundle = env.bundle_with(
        "0.1.0",
        &notifications(),
        BundleClass::Default,
        with_setting,
    );
    let mut manager = env.open();
    seed(&mut manager, &bundle);
    let enabled = record_state(&manager);
    manager
        .set_settings(
            &id(),
            &std::iter::once(("greeting".to_owned(), json!("Yo"))).collect(),
        )
        .unwrap();
    manager
        .uninstall_by_user(
            &id(),
            Retention {
                settings: true,
                credentials: false,
            },
        )
        .unwrap();
    assert!(restorable(&manager, &bundle, &id()));

    let restored = restore(&mut manager, &bundle, &id()).unwrap();
    if super::super::execution_supported() {
        assert_eq!(restored, Restored::Restored(Restart::Enabled));
    } else {
        assert!(matches!(restored, Restored::Restored(Restart::Disabled(_))));
    }
    assert!(manager.store().tombstone(&id()).unwrap().is_none());
    let record = record(&manager).unwrap();
    assert_eq!(record.source, InstallSource::Bundled);
    assert_eq!(record.state, enabled);
    assert_eq!(record.active().unwrap().version, Version::new(0, 1, 0));
    deckpilot_plugin_bundled::verify_installed(&installed_dir(&manager), &bundle.pins.plugins[0])
        .unwrap();
    // Seeding's own rules: the low-tier grant, decided by the bundle.
    let grants = manager.store().grants(&id()).unwrap();
    assert_eq!(
        grants.iter().map(|g| g.key.to_string()).collect::<Vec<_>>(),
        ["notifications"]
    );
    assert!(grants.iter().all(|g| g.status == GrantStatus::Granted));
    assert_eq!(
        manager.store().settings(&id()).unwrap()["greeting"],
        json!("Yo")
    );
    let audit = manager.store().audit(&id()).unwrap();
    assert!(
        audit
            .iter()
            .any(|a| a.op == "tombstone" && a.decision == "cleared"),
        "{audit:?}"
    );
    assert!(!restorable(&manager, &bundle, &id()));
    // The next start sees the pinned copy, as after seeding.
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);
    assert_eq!(record_state(&manager), enabled);
}

#[test]
fn a_restore_with_more_than_low_tier_permissions_waits_for_consent() {
    let env = Env::new();
    let bundle = env.bundle("0.1.0", &with_network(), BundleClass::Default);
    let mut manager = env.open();
    seed(&mut manager, &bundle);
    manager
        .uninstall_by_user(&id(), Retention::default())
        .unwrap();
    let restored = restore(&mut manager, &bundle, &id()).unwrap();
    let Restored::Restored(Restart::AwaitingConsent(waiting)) = restored else {
        panic!("{restored:?}");
    };
    assert_eq!(
        waiting.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["network:api.example.com"]
    );
    assert_eq!(record_state(&manager), PluginState::Disabled);
    assert!(manager.store().tombstone(&id()).unwrap().is_none());
}

#[test]
fn a_broken_copy_is_reinstalled_with_the_users_decisions() {
    let env = Env::new();
    let bundle = env.bundle_with("0.1.0", &with_network(), BundleClass::Default, with_setting);
    let mut manager = env.open();
    seed(&mut manager, &bundle);
    let network: GrantKey = "network:api.example.com".parse().unwrap();
    let notifications: GrantKey = "notifications".parse().unwrap();
    manager
        .grant(&id(), &Consent::of([network.clone()], "user"))
        .unwrap();
    manager.revoke(&id(), &notifications, "user").unwrap();
    manager
        .set_settings(
            &id(),
            &std::iter::once(("greeting".to_owned(), json!("Hej"))).collect(),
        )
        .unwrap();
    let dir = installed_dir(&manager);
    tamper(&dir.join("plugin.wasm"));
    let before = record(&manager).unwrap();
    assert!(check_installed(&mut manager, &bundle, &before, &dir).is_err());
    assert_eq!(record_state(&manager), PluginState::Broken);

    let restored = restore(&mut manager, &bundle, &id()).unwrap();
    // The revoked notifications stay revoked, so it is not enabled.
    assert_eq!(
        restored,
        Restored::Reinstalled(Restart::AwaitingConsent(vec![notifications.clone()]))
    );
    assert_eq!(record_state(&manager), PluginState::Disabled);
    deckpilot_plugin_bundled::verify_installed(&installed_dir(&manager), &bundle.pins.plugins[0])
        .unwrap();
    let grants = manager.store().grants(&id()).unwrap();
    let status = |key: &GrantKey| grants.iter().find(|g| &g.key == key).map(|g| g.status);
    assert_eq!(status(&network), Some(GrantStatus::Granted));
    assert_eq!(status(&notifications), Some(GrantStatus::Revoked));
    assert_eq!(
        manager.store().settings(&id()).unwrap()["greeting"],
        json!("Hej")
    );
    // A reinstall writes no tombstone, and the next start finds it current.
    assert!(manager.store().tombstone(&id()).unwrap().is_none());
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);

    // With every permission granted, a reinstalled copy is enabled again.
    manager
        .grant(&id(), &Consent::of([notifications], "user"))
        .unwrap();
    let dir = installed_dir(&manager);
    tamper(&dir.join("manifest.json"));
    let before = record(&manager).unwrap();
    assert!(check_installed(&mut manager, &bundle, &before, &dir).is_err());
    let restored = restore(&mut manager, &bundle, &id()).unwrap();
    if super::super::execution_supported() {
        assert_eq!(restored, Restored::Reinstalled(Restart::Enabled));
    }
}

#[test]
fn a_restore_is_refused_without_changing_anything() {
    let env = Env::new();
    let bundle = env.default_bundle();
    let mut manager = env.open();

    // Not bundled at all.
    let tool = PluginId::parse("acme.tool").unwrap();
    assert!(matches!(
        restore(&mut manager, &bundle, &tool),
        Err(RestoreRefusal::NotBundled(_))
    ));
    // Bundled with DeckPilot, but not pinned by this agent.
    let github = PluginId::parse("deckpilot.github").unwrap();
    assert!(matches!(
        restore(&mut manager, &bundle, &github),
        Err(RestoreRefusal::NotPinned(_))
    ));
    assert!(!restorable(&manager, &bundle, &github));
    // Official before its first signed release is bundled (none now; Key
    // Effects was until its 0.1.0): no build pins it, so it is neither
    // restored nor installed from here.
    for ahead in deckpilot_plugin_bundled::OFFICIAL_AHEAD_OF_BUNDLE {
        let ahead = PluginId::parse(ahead).unwrap();
        assert!(matches!(
            restore(&mut manager, &bundle, &ahead),
            Err(RestoreRefusal::NotPinned(_))
        ));
        assert!(matches!(
            install_by_user(&mut manager, &bundle, &ahead),
            Err(RestoreRefusal::NotPinned(_))
        ));
        assert!(!restorable(&manager, &bundle, &ahead));
    }

    // Installed and healthy.
    seed(&mut manager, &bundle);
    let state = record_state(&manager);
    let audit = manager.store().audit(&id()).unwrap().len();
    assert!(matches!(
        restore(&mut manager, &bundle, &id()),
        Err(RestoreRefusal::Installed(_))
    ));
    assert_eq!(record_state(&manager), state);
    assert_eq!(manager.store().audit(&id()).unwrap().len(), audit);

    // Uninstalled, but the bundle's files no longer match the pins: the
    // tombstone stays and nothing is installed.
    manager
        .uninstall_by_user(&id(), Retention::default())
        .unwrap();
    tamper(&env.bundled().join(ID).join("plugin.wasm"));
    let refused = restore(&mut manager, &bundle, &id());
    assert!(
        matches!(&refused, Err(RestoreRefusal::Verification(why)) if why.contains("plugin.wasm")),
        "{refused:?}"
    );
    assert!(record(&manager).is_none());
    assert_eq!(
        manager.store().tombstone(&id()).unwrap().unwrap().decision,
        TombstoneDecision::Uninstalled
    );
    // An untrusted bundle (the code seal) is refused the same way.
    let untrusted = Bundle {
        trust: Err("the code seal does not verify".into()),
        plugin_api: None,
        ..env.default_bundle()
    };
    assert!(matches!(
        restore(&mut manager, &untrusted, &id()),
        Err(RestoreRefusal::Verification(why)) if why.contains("code seal")
    ));
    assert!(record(&manager).is_none());
    assert!(manager.store().tombstone(&id()).unwrap().is_some());
}

#[test]
fn a_migration_plugin_is_restored_only_after_the_users_uninstall() {
    let env = Env::new();
    let bundle = env.bundle("0.1.0", &notifications(), BundleClass::Migration);
    let mut manager = env.open();
    // Never installed: the migration engine's, not a restore's.
    assert!(!restorable(&manager, &bundle, &id()));
    assert!(matches!(
        restore(&mut manager, &bundle, &id()),
        Err(RestoreRefusal::InvalidState(_))
    ));
    assert!(record(&manager).is_none());
    // Installed (as the migration engine does), then removed by the user.
    let package = verified(&bundle, &bundle.pins.plugins[0]).unwrap();
    manager
        .install(
            &package,
            &InstallSource::Bundled,
            &Consent::none("migration"),
        )
        .unwrap();
    manager
        .uninstall_by_user(&id(), Retention::default())
        .unwrap();
    assert!(restorable(&manager, &bundle, &id()));
    assert!(restore(&mut manager, &bundle, &id()).is_ok());
    assert!(record(&manager).is_some());
}

#[test]
fn a_migration_plugin_never_installed_is_available_and_installed_on_request() {
    use deckpilot_ipc::plugins::BundledStatus;
    let env = Env::new();
    let bundle = env.bundle("0.1.0", &with_network(), BundleClass::Migration);
    let pin = bundle.pins.plugins[0].clone();
    let mut manager = env.open();
    // Seeding leaves it alone; the catalog lists it as available anyway.
    seed(&mut manager, &bundle);
    assert!(record(&manager).is_none());
    let (now, reason, installed, installable) = status(&manager, &bundle, &pin, None);
    assert_eq!(now, BundledStatus::Available);
    assert_eq!((reason, installed), (None, None));
    assert!(installable);
    // The user's install: the pinned copy, the low tier only.
    let installed = install_by_user(&mut manager, &bundle, &id()).unwrap();
    let Restored::Restored(Restart::AwaitingConsent(waiting)) = installed else {
        panic!("{installed:?}");
    };
    assert_eq!(
        waiting.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["network:api.example.com"]
    );
    let stored = record(&manager).unwrap();
    assert_eq!(stored.source, InstallSource::Bundled);
    assert_eq!(stored.state, PluginState::Disabled);
    let grants = manager.store().grants(&id()).unwrap();
    assert!(
        grants.iter().all(|g| g.key.to_string() == "notifications"),
        "{grants:?}"
    );
    assert_eq!(
        status(&manager, &bundle, &pin, None).0,
        BundledStatus::Disabled
    );
    // A second install is refused and changes nothing.
    assert!(matches!(
        install_by_user(&mut manager, &bundle, &id()),
        Err(RestoreRefusal::Installed(_))
    ));
    // The next start keeps it as it is: the pinned copy, still disabled.
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Current);
    assert_eq!(record_state(&manager), PluginState::Disabled);
}

#[test]
fn a_bundled_install_is_refused_without_changing_anything() {
    let env = Env::new();
    let mut bundle = env.bundle("0.1.0", &notifications(), BundleClass::Migration);
    let mut manager = env.open();
    let other = PluginId::parse("deckpilot.unknown").unwrap();
    assert!(matches!(
        install_by_user(&mut manager, &bundle, &other),
        Err(RestoreRefusal::NotBundled(_) | RestoreRefusal::NotPinned(_))
    ));
    bundle.trust = Err("the code seal does not verify".into());
    assert!(matches!(
        install_by_user(&mut manager, &bundle, &id()),
        Err(RestoreRefusal::Verification(_))
    ));
    assert!(record(&manager).is_none());
}

#[test]
fn the_bundled_status_follows_the_users_decisions_and_problems() {
    use deckpilot_ipc::plugins::BundledStatus;
    let env = Env::new();
    let bundle = env.bundle("0.1.0", &notifications(), BundleClass::Migration);
    let pin = bundle.pins.plugins[0].clone();
    let mut manager = env.open();
    // A bundled copy that cannot run here is listed, not installable.
    let (status_now, reason, _, installable) = status(
        &manager,
        &bundle,
        &pin,
        Some("plugins cannot run on this platform"),
    );
    assert_eq!(status_now, BundledStatus::Incompatible);
    assert_eq!(
        reason.as_deref(),
        Some("plugins cannot run on this platform")
    );
    assert!(!installable);
    install_by_user(&mut manager, &bundle, &id()).unwrap();
    if super::super::execution_supported() {
        assert_eq!(
            status(&manager, &bundle, &pin, None).0,
            BundledStatus::Enabled
        );
        // The user's disable holds it: seeding and migrations hold off.
        manager.disable_by_user(&id()).unwrap();
        assert_eq!(status(&manager, &bundle, &pin, None).0, BundledStatus::Held);
    }
    // The user's uninstall: held, installable again (a restore).
    manager
        .uninstall_by_user(&id(), Retention::default())
        .unwrap();
    let (status_now, _, installed, installable) = status(&manager, &bundle, &pin, None);
    assert_eq!(status_now, BundledStatus::Held);
    assert_eq!(installed, None);
    assert!(installable);
    install_by_user(&mut manager, &bundle, &id()).unwrap();
    assert!(manager.store().tombstone(&id()).unwrap().is_none());
}

/// A bundled copy that needs a plugin API this agent lacks is never
/// seeded (nor updated to, restored or installed: every path verifies it
/// with [`verified`]); at that API it is.
#[test]
fn a_copy_needing_a_higher_plugin_api_is_not_seeded() {
    let env = Env::new();
    let mut bundle = env.bundle_with("0.1.0", &notifications(), BundleClass::Default, |m| {
        m["engines"]["pluginApi"] = "^1.12".into();
    });
    bundle.plugin_api = Some(deckpilot_plugin_manifest::ApiLevel::new(1, 11));
    let mut manager = env.open();
    let outcome = only(seed(&mut manager, &bundle));
    assert!(
        matches!(&outcome, Seeded::Failed(why) if why.contains("needs plugin API ^1.12")),
        "{outcome:?}"
    );
    assert!(record(&manager).is_none());
    bundle.plugin_api = Some(deckpilot_plugin_manifest::ApiLevel::new(1, 12));
    assert_eq!(only(seed(&mut manager, &bundle)), Seeded::Enabled);
}

#[test]
fn a_bundled_install_needs_the_plugin_api_of_the_copy() {
    let env = Env::new();
    let mut bundle = env.bundle_with("0.1.0", &notifications(), BundleClass::Migration, |m| {
        m["engines"]["pluginApi"] = "^1.12".into();
    });
    bundle.plugin_api = Some(deckpilot_plugin_manifest::ApiLevel::new(1, 11));
    let mut manager = env.open();
    // The user's install and a restore alike: `incompatible`, not a
    // verification failure, and nothing changes.
    let refused = install_by_user(&mut manager, &bundle, &id());
    assert!(
        matches!(&refused, Err(RestoreRefusal::Incompatible(why)) if why.contains("^1.12")),
        "{refused:?}"
    );
    assert!(record(&manager).is_none());
    bundle.plugin_api = Some(deckpilot_plugin_manifest::ApiLevel::new(1, 12));
    assert!(install_by_user(&mut manager, &bundle, &id()).is_ok());
}

/// A `migration`-class plugin the user installed from the catalog follows
/// the app's bundle forward at the next start, as a `default`-class one
/// does: updated to the pinned version, enabled as before, its grants (and
/// a revocation) kept. Before, seeding skipped every `migration`-class pin,
/// so the installed copy stayed at a version the agent no longer pins and
/// was refused at load.
#[test]
fn an_installed_migration_plugin_is_updated_to_the_pinned_version() {
    let env = Env::new();
    let old = env.bundle("0.1.0", &with_network(), BundleClass::Migration);
    let mut manager = env.open();
    install_by_user(&mut manager, &old, &id()).unwrap();
    let network: deckpilot_plugin_store::GrantKey = "network:api.example.com".parse().unwrap();
    manager
        .grant(&id(), &Consent::of([network.clone()], "user:test"))
        .unwrap();
    let enabled = super::super::execution_supported();
    if enabled {
        manager.enable(&id()).unwrap();
    }
    let before = record_state(&manager);
    let grants_before = manager.store().grants(&id()).unwrap();

    let new = env.bundle("0.2.0", &with_network(), BundleClass::Migration);
    assert_eq!(only(seed(&mut manager, &new)), Seeded::Updated);
    let stored = record(&manager).unwrap();
    assert_eq!(stored.active().unwrap().version.to_string(), "0.2.0");
    assert_eq!(stored.source, InstallSource::Bundled);
    assert_eq!(record_state(&manager), before);
    let grants_after = manager.store().grants(&id()).unwrap();
    assert_eq!(
        grants_after
            .iter()
            .map(|g| (&g.key, g.status))
            .collect::<Vec<_>>(),
        grants_before
            .iter()
            .map(|g| (&g.key, g.status))
            .collect::<Vec<_>>()
    );
    // And it loads: its files are the pinned ones.
    assert_eq!(only(seed(&mut manager, &new)), Seeded::Current);
}

/// Seeding never installs a `migration`-class plugin nobody installed or
/// one the user removed, and never enables one the user disabled (it is
/// updated, and stays off).
#[test]
fn seeding_never_installs_or_revives_a_migration_plugin() {
    let env = Env::new();
    let old = env.bundle("0.1.0", &notifications(), BundleClass::Migration);
    let mut manager = env.open();
    assert!(matches!(
        only(seed(&mut manager, &old)),
        Seeded::Skipped(why) if why.contains("installed by its migration or by the user only")
    ));
    assert!(record(&manager).is_none());

    install_by_user(&mut manager, &old, &id()).unwrap();
    if super::super::execution_supported() {
        assert_eq!(record_state(&manager), PluginState::Enabled);
        manager.disable_by_user(&id()).unwrap();
        let new = env.bundle("0.2.0", &notifications(), BundleClass::Migration);
        // Turned off by the user: updated, still off, tombstone kept.
        assert_eq!(only(seed(&mut manager, &new)), Seeded::Updated);
        let stored = record(&manager).unwrap();
        assert_eq!(stored.active().unwrap().version.to_string(), "0.2.0");
        assert_eq!(record_state(&manager), PluginState::Disabled);
        assert!(manager.store().tombstone(&id()).unwrap().is_some());
        manager
            .uninstall_by_user(&id(), Retention::default())
            .unwrap();
        assert!(matches!(only(seed(&mut manager, &new)), Seeded::Skipped(_)));
        assert!(record(&manager).is_none());
    }
}
