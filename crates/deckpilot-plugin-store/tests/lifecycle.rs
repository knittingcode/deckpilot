//! The lifecycle end to end: install, consent, enable, update and
//! escalation, rollback, revocation, uninstall, and the storage boundary.

#![cfg(feature = "sqlcipher")]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{
    Env, ID, Verdicts, base_permissions, built, bundled_package, grants_of, id, key, package,
    package_for, plugin_files, with_notifications, without_background,
};
use deckpilot_plugin_manifest::{PermissionKind, PluginId};
use deckpilot_plugin_package::{Limits, PackageError, verify_package};
use deckpilot_plugin_store::{
    AuditRetention, Consent, GrantKey, GrantSource, GrantStatus, InstallSource, ManagerOptions,
    NoFailpoints, PluginManager, PluginState, PluginStore, StoreError, StoreKey, Tier,
    UpdateOutcome, VerdictChange, VersionRole,
};
use serde_json::json;

fn install_enabled(manager: &mut PluginManager, version: &str) {
    let package = package(version, &base_permissions());
    manager
        .install(
            &package,
            &InstallSource::Registry {
                registry: "https://registry.example".into(),
            },
            &Consent::all(&grants_of(&package), "user"),
        )
        .unwrap();
    manager.enable(&id()).unwrap();
}

fn key_of(text: &str) -> GrantKey {
    text.parse().unwrap()
}

fn state(manager: &PluginManager) -> PluginState {
    manager.store().plugin(&id()).unwrap().unwrap().state
}

// ------------------------------------------------------------------ install

#[test]
fn install_unpacks_into_the_version_directory_and_starts_disabled() {
    let env = Env::new();
    let mut manager = env.open();
    let package = package("1.0.0", &base_permissions());
    let consent = Consent::all(&grants_of(&package), "user");
    let record = manager
        .install(&package, &InstallSource::Sideload, &consent)
        .unwrap();

    assert_eq!(record.state, PluginState::Disabled);
    assert_eq!(record.source, InstallSource::Sideload);
    let active = record.active().unwrap();
    assert_eq!(active.version.to_string(), "1.0.0");
    assert_eq!(active.install_dir, "acme.github-prs/1.0.0");
    assert_eq!(&active.integrity, package.integrity());

    let dir = env.data_dir().join("plugins").join(ID).join("1.0.0");
    assert!(dir.join("plugin.wasm").is_file());
    assert!(
        std::fs::metadata(dir.join("manifest.json"))
            .unwrap()
            .permissions()
            .readonly()
    );
    let grants = manager.store().grants(&id()).unwrap();
    assert_eq!(grants.len(), grants_of(&package).len());
    assert!(grants.iter().all(|g| g.status == GrantStatus::Granted
        && g.source == GrantSource::Install
        && g.decided_by == "user"
        && g.granted_for_version == "1.0.0"));
    assert_eq!(manager.store().journal().unwrap(), vec![]);
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
    let audit = manager.store().audit(&id()).unwrap();
    assert!(
        audit
            .iter()
            .any(|a| a.op == "install" && a.decision == "ok")
    );
    // Disabled: nothing is effective yet.
    assert_eq!(manager.store().effective_grants(&id()).unwrap(), vec![]);
}

#[test]
fn installing_twice_is_refused() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let again = package("1.0.0", &base_permissions());
    let result = manager.install(&again, &InstallSource::Sideload, &Consent::none("user"));
    assert!(matches!(result, Err(StoreError::AlreadyInstalled { .. })));
    let newer = package("2.0.0", &base_permissions());
    let result = manager.install(&newer, &InstallSource::Sideload, &Consent::none("user"));
    assert!(matches!(result, Err(StoreError::AlreadyInstalled { .. })));
    assert_eq!(state(&manager), PluginState::Enabled);
}

#[test]
fn consent_for_an_undeclared_permission_is_refused_before_anything_is_written() {
    let env = Env::new();
    let mut manager = env.open();
    let package = package("1.0.0", &base_permissions());
    let consent = Consent::of([key_of("notifications")], "user");
    let result = manager.install(&package, &InstallSource::Sideload, &consent);
    assert!(matches!(result, Err(StoreError::UnknownGrant { .. })));
    assert_eq!(manager.store().plugins().unwrap(), vec![]);
    assert!(!env.data_dir().join("plugins").join(ID).exists());
}

#[test]
fn tampered_or_mismatched_packages_never_become_verified() {
    let (mut bytes, expected) = built(ID, "1.0.0", &base_permissions());
    let last = bytes.len() - 20;
    bytes[last] ^= 0xff;
    assert!(matches!(
        verify_package(&bytes, &expected, &Limits::default()),
        Err(PackageError::HashMismatch { .. })
    ));

    // Consent shown for other permissions than the package declares.
    let (bytes, mut expected) = built(ID, "1.0.0", &base_permissions());
    expected.permissions = Some(with_notifications());
    assert!(matches!(
        verify_package(&bytes, &expected, &Limits::default()),
        Err(PackageError::PermissionsMismatch)
    ));

    // A different plugin than pinned.
    let (bytes, mut expected) = built(ID, "1.0.0", &base_permissions());
    expected.version = semver::Version::new(1, 0, 1);
    assert!(matches!(
        verify_package(&bytes, &expected, &Limits::default()),
        Err(PackageError::WrongPlugin { .. })
    ));
}

#[test]
fn modified_files_are_detected_and_mark_the_plugin_broken() {
    let env = Env::new();
    let mut manager = env.open();
    let package = package("1.0.0", &base_permissions());
    manager
        .install(
            &package,
            &InstallSource::Sideload,
            &Consent::all(&grants_of(&package), "user"),
        )
        .unwrap();
    let bundle = env
        .data_dir()
        .join("plugins")
        .join(ID)
        .join("1.0.0")
        .join("plugin.wasm");
    let mut permissions = std::fs::metadata(&bundle).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&bundle, permissions).unwrap();
    std::fs::write(&bundle, "steal()").unwrap();

    let result = manager.enable(&id());
    assert!(matches!(result, Err(StoreError::Integrity { .. })));
    assert_eq!(state(&manager), PluginState::Broken);
    assert!(matches!(
        manager.enable(&id()),
        Err(StoreError::IllegalTransition {
            from: PluginState::Broken,
            to: PluginState::Enabled,
            ..
        })
    ));
    // A broken plugin is a known state, not an inconsistency; it can still
    // be uninstalled.
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
    manager.uninstall(&id()).unwrap();
    assert_eq!(manager.store().plugins().unwrap(), vec![]);
}

#[test]
fn recovery_marks_an_active_version_with_modified_files_broken() {
    let env = Env::new();
    {
        let mut manager = env.open();
        install_enabled(&mut manager, "1.0.0");
    }
    let extra = env
        .data_dir()
        .join("plugins")
        .join(ID)
        .join("1.0.0")
        .join("extra.js");
    std::fs::write(extra, "planted").unwrap();
    let mut manager = env.open();
    let report = manager.recover().unwrap();
    assert_eq!(report.broken, vec![id()]);
    assert_eq!(state(&manager), PluginState::Broken);
    assert_eq!(manager.store().effective_grants(&id()).unwrap(), vec![]);
}

// ------------------------------------------------------------------ consent

#[test]
fn enabling_requires_every_declared_permission_to_be_granted() {
    let env = Env::new();
    let mut manager = env.open();
    let package = package("1.0.0", &base_permissions());
    manager
        .install(&package, &InstallSource::Sideload, &Consent::none("user"))
        .unwrap();
    let Err(StoreError::ConsentRequired { missing, .. }) = manager.enable(&id()) else {
        panic!("enabled without consent");
    };
    assert_eq!(missing.len(), grants_of(&package).len());

    let all: Vec<GrantKey> = grants_of(&package).keys().cloned().collect();
    let (last, rest) = all.split_last().unwrap();
    manager
        .grant(&id(), &Consent::of(rest.iter().cloned(), "user"))
        .unwrap();
    let Err(StoreError::ConsentRequired { missing, .. }) = manager.enable(&id()) else {
        panic!("enabled with partial consent");
    };
    assert_eq!(missing, vec![last.clone()]);

    manager
        .grant(&id(), &Consent::of([last.clone()], "user"))
        .unwrap();
    manager.enable(&id()).unwrap();
    assert_eq!(state(&manager), PluginState::Enabled);
    assert_eq!(
        manager.store().effective_grants(&id()).unwrap().len(),
        all.len()
    );
    assert!(
        manager
            .store()
            .grants(&id())
            .unwrap()
            .iter()
            .all(|g| g.source == GrantSource::User)
    );
}

#[test]
fn revoking_a_grant_narrows_the_effective_set_and_blocks_re_enabling() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let network = key_of("network:api.github.com");
    manager.revoke(&id(), &network, "user").unwrap();
    assert_eq!(state(&manager), PluginState::Enabled);
    let effective = manager.store().effective_grants(&id()).unwrap();
    assert!(effective.iter().all(|(key, _)| *key != network));
    assert_eq!(effective.len(), 3);

    manager.disable(&id()).unwrap();
    assert!(matches!(
        manager.enable(&id()),
        Err(StoreError::ConsentRequired { missing, .. }) if missing == vec![network.clone()]
    ));
    manager
        .grant(&id(), &Consent::of([network.clone()], "user"))
        .unwrap();
    manager.enable(&id()).unwrap();

    assert!(matches!(
        manager.revoke(&id(), &key_of("notifications"), "user"),
        Err(StoreError::UnknownGrant { .. })
    ));
    let audit = manager.store().audit(&id()).unwrap();
    assert!(audit.iter().any(|a| a.op == "revoke"
        && a.target.as_deref() == Some("network:api.github.com")
        && a.decision == "revoked"));
}

// --------------------------------------------------------- illegal changes

#[test]
fn illegal_transitions_are_refused_and_change_nothing() {
    let env = Env::new();
    let mut manager = env.open();
    assert!(matches!(
        manager.enable(&id()),
        Err(StoreError::NotInstalled(_))
    ));
    install_enabled(&mut manager, "1.0.0");
    assert!(matches!(
        manager.enable(&id()),
        Err(StoreError::IllegalTransition {
            from: PluginState::Enabled,
            to: PluginState::Enabled,
            ..
        })
    ));
    manager.disable(&id()).unwrap();
    assert!(matches!(
        manager.disable(&id()),
        Err(StoreError::IllegalTransition {
            from: PluginState::Disabled,
            to: PluginState::Disabled,
            ..
        })
    ));
    assert!(matches!(
        manager.rollback(&id(), &Verdicts::default()),
        Err(StoreError::NoPreviousVersion(_))
    ));
    assert!(matches!(
        manager.approve_update(&id(), &Consent::none("user")),
        Err(StoreError::NoStagedUpdate(_))
    ));
    assert!(matches!(
        manager.decline_update(&id()),
        Err(StoreError::NoStagedUpdate(_))
    ));
    manager.quarantine(&id(), "revoked: malware").unwrap();
    assert!(matches!(
        manager.quarantine(&id(), "again"),
        Err(StoreError::IllegalTransition {
            from: PluginState::Quarantined,
            to: PluginState::Quarantined,
            ..
        })
    ));
    // `disable` never lifts a quarantine.
    assert!(matches!(
        manager.disable(&id()),
        Err(StoreError::IllegalTransition { .. })
    ));
    assert_eq!(state(&manager), PluginState::Quarantined);
}

#[test]
fn updates_must_be_newer_and_new() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.1.0");
    let same = package("1.1.0", &base_permissions());
    assert!(matches!(
        manager.update(&same, &InstallSource::Sideload),
        Err(StoreError::VersionInstalled { .. })
    ));
    let older = package("1.0.0", &base_permissions());
    assert!(matches!(
        manager.update(&older, &InstallSource::Sideload),
        Err(StoreError::NotNewer { .. })
    ));
    let other = package_for("acme.other-tool", "2.0.0", &base_permissions());
    assert!(matches!(
        manager.update(&other, &InstallSource::Sideload),
        Err(StoreError::NotInstalled(_))
    ));
    assert_eq!(state(&manager), PluginState::Enabled);
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

// ------------------------------------------------------------------ updates

#[test]
fn an_update_that_only_narrows_applies_at_once() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let update = package("1.1.0", &without_background());
    let outcome = manager.update(&update, &InstallSource::Sideload).unwrap();
    let UpdateOutcome::Applied { version, diff } = outcome else {
        panic!("narrowing waited for consent");
    };
    assert_eq!(version.to_string(), "1.1.0");
    assert_eq!(diff.removed, vec![key_of("background")]);
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(plugin.state, PluginState::Enabled);
    assert_eq!(plugin.active().unwrap().version.to_string(), "1.1.0");
    assert_eq!(plugin.previous().unwrap().version.to_string(), "1.0.0");
    assert!(
        manager
            .store()
            .grants(&id())
            .unwrap()
            .iter()
            .all(|g| g.key != key_of("background"))
    );
    let files = plugin_files(&manager);
    assert!(files.contains("acme.github-prs/1.0.0/plugin.wasm"));
    assert!(files.contains("acme.github-prs/1.1.0/plugin.wasm"));
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

#[test]
fn an_escalating_update_waits_for_fresh_consent() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let update = package("1.1.0", &with_notifications());
    let outcome = manager.update(&update, &InstallSource::Sideload).unwrap();
    let UpdateOutcome::AwaitingConsent { diff, .. } = outcome else {
        panic!("escalation applied without consent");
    };
    assert_eq!(diff.escalations(), vec![key_of("notifications")]);

    // The running version is unchanged.
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(plugin.state, PluginState::Enabled);
    assert_eq!(plugin.active().unwrap().version.to_string(), "1.0.0");
    assert_eq!(plugin.staged().unwrap().version.to_string(), "1.1.0");
    assert!(
        manager
            .store()
            .effective_grants(&id())
            .unwrap()
            .iter()
            .all(|(k, _)| k.kind != PermissionKind::Notifications)
    );
    let (version, pending) = manager.pending_update(&id()).unwrap().unwrap();
    assert_eq!(version.to_string(), "1.1.0");
    assert!(pending.is_escalation());

    // A second update while one waits is refused.
    let another = package("1.2.0", &with_notifications());
    assert!(matches!(
        manager.update(&another, &InstallSource::Sideload),
        Err(StoreError::UpdatePending { .. })
    ));
    // Approval without the escalated key is refused.
    assert!(matches!(
        manager.approve_update(&id(), &Consent::none("user")),
        Err(StoreError::ConsentRequired { missing, .. }) if missing == vec![key_of("notifications")]
    ));
    assert_eq!(state(&manager), PluginState::Enabled);

    manager
        .approve_update(&id(), &Consent::of([key_of("notifications")], "user"))
        .unwrap();
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(plugin.state, PluginState::Enabled);
    assert_eq!(plugin.active().unwrap().version.to_string(), "1.1.0");
    assert!(plugin.staged().is_none());
    let notifications = manager
        .store()
        .grants(&id())
        .unwrap()
        .into_iter()
        .find(|g| g.key == key_of("notifications"))
        .unwrap();
    assert_eq!(notifications.source, GrantSource::Update);
    assert_eq!(notifications.granted_for_version, "1.1.0");
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

#[test]
fn a_broadened_scope_is_an_escalation() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let mut permissions = base_permissions();
    permissions[0]["methods"] = json!(["GET", "POST"]);
    let update = package("1.1.0", &permissions);
    let outcome = manager.update(&update, &InstallSource::Sideload).unwrap();
    let UpdateOutcome::AwaitingConsent { diff, .. } = outcome else {
        panic!("broadened methods applied without consent");
    };
    assert_eq!(diff.broadened.len(), 1);
    assert_eq!(diff.broadened[0].key, key_of("network:api.github.com"));
}

#[test]
fn declining_an_update_removes_its_files_and_keeps_the_running_version() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let update = package("1.1.0", &with_notifications());
    manager.update(&update, &InstallSource::Sideload).unwrap();
    manager.decline_update(&id()).unwrap();
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    assert!(plugin.staged().is_none());
    assert_eq!(plugin.active().unwrap().version.to_string(), "1.0.0");
    assert!(!plugin_files(&manager).contains("acme.github-prs/1.1.0"));
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

#[test]
fn only_one_previous_version_is_kept() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    for version in ["1.1.0", "1.2.0"] {
        let update = package(version, &base_permissions());
        assert!(matches!(
            manager.update(&update, &InstallSource::Sideload).unwrap(),
            UpdateOutcome::Applied { .. }
        ));
    }
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    let mut versions: Vec<_> = plugin
        .versions
        .iter()
        .map(|v| (v.version.to_string(), v.role))
        .collect();
    versions.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        versions,
        vec![
            ("1.1.0".into(), VersionRole::Previous),
            ("1.2.0".into(), VersionRole::Active)
        ]
    );
    let files = plugin_files(&manager);
    assert!(!files.contains("acme.github-prs/1.0.0"));
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

// ----------------------------------------------------------------- rollback

#[test]
fn rollback_restores_the_previous_version_and_drops_newer_grants() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let update = package("1.1.0", &with_notifications());
    manager.update(&update, &InstallSource::Sideload).unwrap();
    manager
        .approve_update(&id(), &Consent::of([key_of("notifications")], "user"))
        .unwrap();

    let version = manager.rollback(&id(), &Verdicts::default()).unwrap();
    assert_eq!(version.to_string(), "1.0.0");
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(plugin.state, PluginState::Enabled);
    assert_eq!(plugin.active().unwrap().version.to_string(), "1.0.0");
    assert_eq!(plugin.previous().unwrap().version.to_string(), "1.1.0");
    assert!(
        manager
            .store()
            .grants(&id())
            .unwrap()
            .iter()
            .all(|g| g.key != key_of("notifications"))
    );
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

#[test]
fn rollback_to_a_version_that_needs_a_dropped_grant_ends_disabled() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let update = package("1.1.0", &without_background());
    manager.update(&update, &InstallSource::Sideload).unwrap();
    manager.rollback(&id(), &Verdicts::default()).unwrap();
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(plugin.state, PluginState::Disabled);
    assert!(plugin.state_reason.is_some());
    assert!(matches!(
        manager.enable(&id()),
        Err(StoreError::ConsentRequired { missing, .. }) if missing == vec![key_of("background")]
    ));
}

#[test]
fn rollback_to_a_revoked_version_is_refused() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let update = package("1.1.0", &base_permissions());
    manager.update(&update, &InstallSource::Sideload).unwrap();
    let verdicts = Verdicts::disable(ID, "1.0.0", "malware");
    assert!(matches!(
        manager.rollback(&id(), &verdicts),
        Err(StoreError::Revoked { .. })
    ));
    let plugin = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(plugin.active().unwrap().version.to_string(), "1.1.0");
}

// --------------------------------------------------------------- revocation

#[test]
fn a_revocation_verdict_quarantines_until_it_is_lifted() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let verdicts = Verdicts::disable(ID, "1.0.0", "exfiltrates tokens");
    let changes = manager.apply_verdicts(&verdicts).unwrap();
    assert!(
        matches!(&changes[..], [VerdictChange::Quarantined { reason, .. }]
        if reason.contains("exfiltrates tokens") && reason.contains("advisory"))
    );
    assert_eq!(state(&manager), PluginState::Quarantined);
    assert_eq!(manager.store().effective_grants(&id()).unwrap(), vec![]);
    assert!(matches!(
        manager.enable(&id()),
        Err(StoreError::IllegalTransition {
            from: PluginState::Quarantined,
            ..
        })
    ));
    // Applying the same verdicts again changes nothing; data is kept.
    assert_eq!(manager.apply_verdicts(&verdicts).unwrap(), vec![]);
    assert_eq!(manager.store().grants(&id()).unwrap().len(), 4);

    let changes = manager.apply_verdicts(&Verdicts::default()).unwrap();
    assert!(matches!(&changes[..], [VerdictChange::Released { .. }]));
    assert_eq!(state(&manager), PluginState::Disabled);
    manager.enable(&id()).unwrap();
}

#[test]
fn a_quarantined_plugin_can_update_to_a_version_that_is_not_revoked() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    manager
        .apply_verdicts(&Verdicts::disable(ID, "1.0.0", "bad"))
        .unwrap();
    let update = package("1.0.1", &base_permissions());
    manager.update(&update, &InstallSource::Sideload).unwrap();
    // Never straight back to enabled.
    assert_eq!(state(&manager), PluginState::Disabled);
    assert_eq!(
        manager
            .apply_verdicts(&Verdicts::disable(ID, "1.0.0", "bad"))
            .unwrap(),
        vec![]
    );
    manager.enable(&id()).unwrap();
}

#[test]
fn a_revoked_staged_update_is_dropped() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    let update = package("1.1.0", &with_notifications());
    manager.update(&update, &InstallSource::Sideload).unwrap();
    let changes = manager
        .apply_verdicts(&Verdicts::disable(ID, "1.1.0", "bad"))
        .unwrap();
    assert!(matches!(
        &changes[..],
        [VerdictChange::StagedDropped { .. }]
    ));
    assert_eq!(state(&manager), PluginState::Enabled);
    assert!(manager.pending_update(&id()).unwrap().is_none());
}

// ---------------------------------------------------------------- uninstall

#[test]
fn uninstall_leaves_no_files_and_no_rows() {
    let env = Env::new();
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    manager
        .update(
            &package("1.1.0", &base_permissions()),
            &InstallSource::Sideload,
        )
        .unwrap();
    manager
        .update(
            &package("1.2.0", &with_notifications()),
            &InstallSource::Sideload,
        )
        .unwrap();
    manager.uninstall(&id()).unwrap();

    assert_eq!(
        plugin_files(&manager),
        [".staging", ".trash"]
            .map(String::from)
            .into_iter()
            .collect()
    );
    let connection = manager.store().connection_for_tests();
    for table in [
        "plugins",
        "plugin_versions",
        "plugin_grants",
        "plugin_journal",
    ] {
        let rows: i64 = connection
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    assert_eq!(*env.hook.calls.lock().unwrap(), vec![ID.to_owned()]);
    // The audit outlives the plugin and holds keys, never values.
    let audit = manager.store().audit(&id()).unwrap();
    assert!(audit.iter().any(|a| a.op == "uninstall"));
    for row in &audit {
        if let Some(target) = &row.target {
            assert!(target.parse::<GrantKey>().is_ok(), "{target}");
        }
    }
    // The plugin can be installed again from scratch.
    install_enabled(&mut manager, "1.0.0");
}

#[test]
fn a_failing_secret_hook_leaves_the_uninstall_to_recovery() {
    let env = Env::new();
    *env.hook.fail_first.lock().unwrap() = 1;
    let mut manager = env.open();
    install_enabled(&mut manager, "1.0.0");
    assert!(matches!(
        manager.uninstall(&id()),
        Err(StoreError::Hook { .. })
    ));
    assert_eq!(state(&manager), PluginState::Uninstalling);
    assert!(matches!(
        manager.enable(&id()),
        Err(StoreError::IllegalTransition { .. })
    ));
    let report = manager.recover().unwrap();
    assert_eq!(report.completed.len(), 1);
    assert_eq!(manager.store().plugins().unwrap(), vec![]);
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

// ---------------------------------------------------------------- storage

#[test]
fn the_database_is_encrypted_and_a_wrong_key_fails() {
    let env = Env::new();
    {
        let mut manager = env.open();
        install_enabled(&mut manager, "1.0.0");
    }
    let path = env.data_dir().join("plugins").join("plugins.db");
    let header = std::fs::read(&path).unwrap();
    assert!(!header.starts_with(b"SQLite format 3\0"));

    let wrong = StoreKey::from_bytes([0x11; 32]);
    assert!(matches!(
        PluginManager::open(env.data_dir(), &wrong, ManagerOptions::default()),
        Err(StoreError::InvalidKey)
    ));
    assert!(matches!(
        PluginStore::open(&path, &wrong, Duration::from_secs(1)),
        Err(StoreError::InvalidKey)
    ));
    // Plain SQLite cannot read it either.
    let plain = rusqlite_plain_open(&path);
    assert!(plain.is_err());
    // The right key still works.
    let store = PluginStore::open(&path, &key(), Duration::from_secs(1)).unwrap();
    assert_eq!(store.plugins().unwrap().len(), 1);
}

fn rusqlite_plain_open(path: &std::path::Path) -> rusqlite::Result<i64> {
    // No key: SQLite reads the encrypted header as garbage.
    let connection = rusqlite::Connection::open(path)?;
    connection.query_row("SELECT count(*) FROM plugins", [], |r| r.get(0))
}

#[test]
fn plugin_data_never_reaches_the_configuration_database() {
    let env = Env::new();
    let config = env.data_dir().join("deckpilot.db");
    std::fs::write(&config, b"configuration database stand-in").unwrap();
    let before = std::fs::read(&config).unwrap();
    {
        let mut manager = env.open();
        assert_eq!(
            manager.store().path(),
            env.data_dir().join("plugins").join("plugins.db")
        );
        install_enabled(&mut manager, "1.0.0");
        manager
            .update(
                &package("1.1.0", &with_notifications()),
                &InstallSource::Sideload,
            )
            .unwrap();
        manager
            .approve_update(&id(), &Consent::of([key_of("notifications")], "user"))
            .unwrap();
        manager.rollback(&id(), &Verdicts::default()).unwrap();
        manager.uninstall(&id()).unwrap();
        install_enabled(&mut manager, "1.0.0");
    }
    assert_eq!(std::fs::read(&config).unwrap(), before);
    for path in common::data_files(env.data_dir()) {
        assert!(
            path.starts_with("plugins") || path == std::path::Path::new("deckpilot.db"),
            "{}",
            path.display()
        );
    }
    // Opening the configuration database as the plugin store is refused.
    assert!(matches!(
        PluginStore::open(&config, &key(), Duration::from_secs(1)),
        Err(StoreError::ConfigDatabase(_))
    ));
    assert_eq!(std::fs::read(&config).unwrap(), before);
}

// -------------------------------------------------------------- concurrency

#[test]
fn one_manager_per_data_directory() {
    let env = Env::new();
    let manager = env.open();
    assert!(matches!(
        PluginManager::open(env.data_dir(), &key(), ManagerOptions::default()),
        Err(StoreError::Locked(_))
    ));
    drop(manager);
    let _again = env.open();
}

#[test]
fn writes_wait_for_another_writer_and_fail_cleanly_after_the_busy_timeout() {
    let env = Env::new();
    let options = ManagerOptions {
        busy_timeout: Duration::from_millis(150),
        failpoints: Arc::new(NoFailpoints),
        ..ManagerOptions::default()
    };
    let mut manager = PluginManager::open(env.data_dir(), &key(), options).unwrap();
    let package = package("1.0.0", &base_permissions());
    manager
        .install(
            &package,
            &InstallSource::Sideload,
            &Consent::all(&grants_of(&package), "user"),
        )
        .unwrap();

    // A reader in another "process" holds the write lock.
    let other = PluginStore::open(
        &env.data_dir().join("plugins").join("plugins.db"),
        &key(),
        Duration::from_millis(150),
    )
    .unwrap();
    other
        .connection_for_tests()
        .execute_batch("BEGIN IMMEDIATE")
        .unwrap();
    let result = manager.enable(&id());
    assert!(
        matches!(&result, Err(StoreError::Sqlite(e)) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)),
        "{result:?}"
    );
    let update = package_for(ID, "1.1.0", &base_permissions());
    assert!(manager.update(&update, &InstallSource::Sideload).is_err());
    // Readers still see a consistent store.
    assert_eq!(
        other.plugin(&id()).unwrap().unwrap().state,
        PluginState::Disabled
    );
    other
        .connection_for_tests()
        .execute_batch("ROLLBACK")
        .unwrap();

    manager.enable(&id()).unwrap();
    assert!(!plugin_files(&manager).contains("acme.github-prs/1.1.0"));
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

#[test]
fn a_concurrent_writer_is_serialized_by_the_busy_timeout() {
    let env = Env::new();
    let mut manager = env.open();
    let package = package("1.0.0", &base_permissions());
    manager
        .install(
            &package,
            &InstallSource::Sideload,
            &Consent::all(&grants_of(&package), "user"),
        )
        .unwrap();
    let path = env.data_dir().join("plugins").join("plugins.db");
    let holder = std::thread::spawn(move || {
        let other = PluginStore::open(&path, &key(), Duration::from_secs(5)).unwrap();
        other
            .connection_for_tests()
            .execute_batch("BEGIN IMMEDIATE")
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        other
            .connection_for_tests()
            .execute_batch("COMMIT")
            .unwrap();
    });
    std::thread::sleep(Duration::from_millis(50));
    // Waits for the other writer instead of failing.
    manager.enable(&id()).unwrap();
    holder.join().unwrap();
    assert_eq!(state(&manager), PluginState::Enabled);
}

// -------------------------------------------------------------------- audit

#[test]
fn the_audit_log_is_pruned_by_count_and_age() {
    let env = Env::new();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(1_000_000));
    let clock = now.clone();
    let options = ManagerOptions {
        clock: Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)),
        audit: AuditRetention {
            max_age_seconds: 100,
            max_rows_per_plugin: 5,
        },
        ..ManagerOptions::default()
    };
    let mut manager = PluginManager::open(env.data_dir(), &key(), options).unwrap();
    install_enabled(&mut manager, "1.0.0");
    let network = key_of("network:api.github.com");
    for _ in 0..10 {
        manager.revoke(&id(), &network, "user").unwrap();
        manager
            .grant(&id(), &Consent::of([network.clone()], "user"))
            .unwrap();
    }
    assert_eq!(manager.store().audit(&id()).unwrap().len(), 5);
    now.fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
    manager.disable(&id()).unwrap();
    let audit = manager.store().audit(&id()).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].op, "disable");
}

#[test]
fn sources_are_recorded() {
    let env = Env::new();
    let mut manager = env.open();
    let source = InstallSource::Registry {
        registry: "https://registry.example".into(),
    };
    let package = package("1.0.0", &base_permissions());
    let record = manager
        .install(&package, &source, &Consent::none("user"))
        .unwrap();
    assert_eq!(record.source, source);
    manager
        .update(
            &package_for(ID, "1.1.0", &base_permissions()),
            &InstallSource::Dev,
        )
        .unwrap();
    let record = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(record.source, InstallSource::Dev);
}

#[test]
fn only_first_party_plugins_are_bundled() {
    let env = Env::new();
    let mut manager = env.open();
    let package = package("1.0.0", &base_permissions());
    let result = manager.install(&package, &InstallSource::Bundled, &Consent::none("user"));
    assert!(
        matches!(
            result,
            Err(StoreError::SourceNotAllowed {
                origin: "bundled",
                ..
            })
        ),
        "{result:?}"
    );
    // Refused before anything was written.
    assert!(manager.store().plugin(&id()).unwrap().is_none());
    assert_eq!(manager.store().journal().unwrap(), Vec::new());
    assert!(!manager.layout().plugin_dir(&id()).exists());

    manager
        .install(&package, &InstallSource::Sideload, &Consent::none("user"))
        .unwrap();
    let result = manager.update(
        &package_for(ID, "1.1.0", &base_permissions()),
        &InstallSource::Bundled,
    );
    assert!(matches!(result, Err(StoreError::SourceNotAllowed { .. })));
    let record = manager.store().plugin(&id()).unwrap().unwrap();
    assert_eq!(record.state, PluginState::Disabled);
    assert_eq!(record.source, InstallSource::Sideload);
    assert_eq!(record.active().unwrap().version.to_string(), "1.0.0");
    assert_eq!(manager.store().journal().unwrap(), Vec::new());
}

/// Plugin API 1.9's privileged kinds (X12): recorded only for a plugin
/// shipped inside the app, seeded with their low-tier grant only.
#[test]
fn privileged_kinds_are_installed_only_from_the_bundle() {
    let env = Env::new();
    let mut manager = env.open();
    let mut permissions = base_permissions();
    permissions.push(json!({"kind": "projectContext", "select": true,
        "justification": "Switches the active project from a key."}));
    permissions.push(json!({"kind": "hostViews",
        "justification": "Shows the Projects screen."}));
    let package = common::bundled_package_with("deckpilot.projects", "1.0.0", &permissions, |v| {
        v["engines"]["pluginApi"] = json!("^1.9");
    });
    let id = package.manifest().id.clone();
    let declared = grants_of(&package);
    let gated: Vec<String> = declared
        .keys()
        .filter(|k| k.is_first_party_only())
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        gated,
        ["projectContext", "projectContext:select", "hostViews"]
    );

    for source in [
        InstallSource::Registry {
            registry: "official".into(),
        },
        InstallSource::Sideload,
        InstallSource::Dev,
    ] {
        let result = manager.install(&package, &source, &Consent::none("user"));
        assert!(
            matches!(result, Err(StoreError::SourceNotAllowed { .. })),
            "{source:?}: {result:?}"
        );
        assert!(manager.store().plugin(&id).unwrap().is_none());
    }
    // Selecting the project is high tier: never seeded.
    let select: GrantKey = "projectContext:select".parse().unwrap();
    let result = manager.install(
        &package,
        &InstallSource::Bundled,
        &Consent::of([select], "bundled:0.10.0"),
    );
    assert!(
        matches!(
            result,
            Err(StoreError::BundledGrant {
                tier: Tier::High,
                ..
            })
        ),
        "{result:?}"
    );
    let host_views: GrantKey = "hostViews".parse().unwrap();
    manager
        .install(
            &package,
            &InstallSource::Bundled,
            &Consent::of([host_views], "bundled:0.10.0"),
        )
        .unwrap();
}

/// Plugin API 1.16's `calls` (`docs/calls.md`): only for the bundled
/// `deckpilot.calls`, observing is medium and controlling high, and
/// neither is ever seeded with the bundle.
#[test]
fn calls_is_installed_only_from_the_bundle_and_never_seeded() {
    let env = Env::new();
    let mut manager = env.open();
    let mut permissions: Vec<serde_json::Value> = base_permissions()
        .into_iter()
        .filter(|p| p["kind"] != "network" && p["kind"] != "credentials")
        .collect();
    permissions.push(json!({"kind": "calls", "control": true,
        "justification": "Shows whether you are in a call."}));
    let package = common::bundled_package_with("deckpilot.calls", "0.1.0", &permissions, |v| {
        v["engines"]["pluginApi"] = json!("^1.16");
        let contributes = v["contributes"].as_object_mut().unwrap();
        contributes.remove("credentials");
        // A Calls plugin declares no variables (its manifest rule).
        contributes.remove("variables");
    });
    let declared = grants_of(&package);
    let gated: Vec<(String, Tier)> = declared
        .keys()
        .filter(|k| k.is_first_party_only())
        .map(|k| (k.to_string(), declared.get(k).unwrap().tier()))
        .collect();
    assert_eq!(
        gated,
        [
            ("calls".to_owned(), Tier::Medium),
            ("calls:control".to_owned(), Tier::High)
        ]
    );
    for source in [
        InstallSource::Registry {
            registry: "official".into(),
        },
        InstallSource::Sideload,
        InstallSource::Dev,
    ] {
        let result = manager.install(&package, &source, &Consent::none("user"));
        assert!(
            matches!(result, Err(StoreError::SourceNotAllowed { .. })),
            "{source:?}: {result:?}"
        );
    }
    for key in ["calls", "calls:control"] {
        let key: GrantKey = key.parse().unwrap();
        let result = manager.install(
            &package,
            &InstallSource::Bundled,
            &Consent::of([key.clone()], "bundled:0.16.0"),
        );
        assert!(
            matches!(result, Err(StoreError::BundledGrant { .. })),
            "{key}: {result:?}"
        );
    }
    manager
        .install(
            &package,
            &InstallSource::Bundled,
            &Consent::none("bundled:0.16.0"),
        )
        .unwrap();
    // Nor derived by a migration, though `calls` alone is medium tier.
    let id = package.manifest().id.clone();
    let observe: GrantKey = "calls".parse().unwrap();
    let result = manager.derive_grants(
        &id,
        &std::collections::BTreeSet::from([observe]),
        "migration:calls",
    );
    assert!(
        matches!(result, Err(StoreError::BundledGrant { .. })),
        "{result:?}"
    );
}

#[test]
fn a_bundled_plugin_is_seeded_with_derived_low_tier_grants_only() {
    let env = Env::new();
    let mut manager = env.open();
    let first_party = deckpilot_plugin_manifest::PluginId::parse("deckpilot.github-prs").unwrap();
    let package = bundled_package(first_party.as_str(), "1.0.0", &with_notifications());
    let declared = grants_of(&package);
    let low: Vec<GrantKey> = declared
        .iter()
        .filter(|(_, scope)| scope.tier() == Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    assert_eq!(low.len(), 2, "notifications and device state: {low:?}");

    // A medium- or high-tier grant is never part of seeding.
    for (key, scope) in declared.iter().filter(|(_, s)| s.tier() != Tier::Low) {
        let consent = Consent::of(low.iter().cloned().chain([key.clone()]), "bundled:0.9.0");
        let result = manager.install(&package, &InstallSource::Bundled, &consent);
        assert!(
            matches!(&result, Err(StoreError::BundledGrant { key: k, tier, .. })
                if k == key && *tier == scope.tier()),
            "{result:?}"
        );
        assert!(manager.store().plugin(&first_party).unwrap().is_none());
        assert_eq!(manager.store().journal().unwrap(), Vec::new());
    }

    let record = manager
        .install(
            &package,
            &InstallSource::Bundled,
            &Consent::of(low.clone(), "bundled:0.9.0"),
        )
        .unwrap();
    assert_eq!(record.source, InstallSource::Bundled);
    assert_eq!(record.state, PluginState::Disabled);
    let grants = manager.store().grants(&first_party).unwrap();
    assert_eq!(grants.len(), low.len());
    assert!(grants.iter().all(|g| g.status == GrantStatus::Granted
        && g.source == GrantSource::Derived
        && g.decided_by == "bundled:0.9.0"));
    // The rest waits for the user's consent: enabling needs it.
    assert!(matches!(
        manager.enable(&first_party),
        Err(StoreError::ConsentRequired { .. })
    ));
}

/// The user's Restore of a bundled plugin they uninstalled clears the
/// tombstone and installs it again; a failed install writes the tombstone
/// back, and an installed plugin is never restored over.
#[test]
fn a_restore_clears_the_tombstone_only_when_the_install_succeeds() {
    let env = Env::new();
    let mut manager = env.open();
    let first_party = deckpilot_plugin_manifest::PluginId::parse("deckpilot.github-prs").unwrap();
    let package = bundled_package(first_party.as_str(), "1.0.0", &with_notifications());
    let declared = grants_of(&package);
    let low: Vec<GrantKey> = declared
        .iter()
        .filter(|(_, scope)| scope.tier() == Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    let consent = Consent::of(low.clone(), "bundled:0.9.0");
    manager
        .install(&package, &InstallSource::Bundled, &consent)
        .unwrap();
    let refused = manager.restore_by_user(&package, &consent);
    assert!(
        matches!(refused, Err(StoreError::AlreadyInstalled { .. })),
        "{refused:?}"
    );
    manager
        .uninstall_by_user(&first_party, deckpilot_plugin_store::Retention::default())
        .unwrap();
    assert!(matches!(
        manager.install(&package, &InstallSource::Bundled, &consent),
        Err(StoreError::Tombstoned { .. })
    ));

    // A consent seeding may not give fails the install: the user's
    // decision stands.
    let broad = Consent::all(&declared, "bundled:0.9.0");
    assert!(matches!(
        manager.restore_by_user(&package, &broad),
        Err(StoreError::BundledGrant { .. })
    ));
    assert!(manager.store().plugin(&first_party).unwrap().is_none());
    assert_eq!(
        manager
            .store()
            .tombstone(&first_party)
            .unwrap()
            .map(|t| t.decision),
        Some(deckpilot_plugin_store::TombstoneDecision::Uninstalled)
    );

    let record = manager.restore_by_user(&package, &consent).unwrap();
    assert_eq!(record.source, InstallSource::Bundled);
    assert_eq!(record.state, PluginState::Disabled);
    assert!(manager.store().tombstone(&first_party).unwrap().is_none());
    assert_eq!(
        manager.store().grants(&first_party).unwrap().len(),
        low.len()
    );
    assert_eq!(manager.store().journal().unwrap(), Vec::new());
}

/// A broken bundled copy is replaced; the plugin keeps its grants and
/// revocations, and a plugin that is not broken is never reinstalled.
#[test]
fn a_broken_bundled_copy_is_reinstalled_with_its_grants() {
    let env = Env::new();
    let mut manager = env.open();
    let first_party = deckpilot_plugin_manifest::PluginId::parse("deckpilot.github-prs").unwrap();
    let package = bundled_package(first_party.as_str(), "1.0.0", &with_notifications());
    let declared = grants_of(&package);
    let (low, other): (Vec<_>, Vec<_>) = declared
        .iter()
        .map(|(key, scope)| (key.clone(), scope.tier()))
        .partition(|(_, tier)| *tier == Tier::Low);
    let low: Vec<GrantKey> = low.into_iter().map(|(key, _)| key).collect();
    let consent = Consent::of(low.clone(), "bundled:0.9.0");
    manager
        .install(&package, &InstallSource::Bundled, &consent)
        .unwrap();
    let granted = other[0].0.clone();
    manager
        .grant(&first_party, &Consent::of([granted.clone()], "user"))
        .unwrap();
    manager.revoke(&first_party, &low[0], "user").unwrap();
    assert!(matches!(
        manager.reinstall_bundled_by_user(&package, &consent),
        Err(StoreError::IllegalTransition { .. })
    ));
    manager.mark_broken(&first_party, "a file changed").unwrap();

    let record = manager
        .reinstall_bundled_by_user(&package, &consent)
        .unwrap();
    assert_eq!(record.state, PluginState::Disabled);
    assert_eq!(record.source, InstallSource::Bundled);
    assert!(manager.store().tombstone(&first_party).unwrap().is_none());
    let grants = manager.store().grants(&first_party).unwrap();
    let status = |key: &GrantKey| grants.iter().find(|g| &g.key == key).map(|g| g.status);
    assert_eq!(status(&granted), Some(GrantStatus::Granted));
    assert_eq!(status(&low[0]), Some(GrantStatus::Revoked));
    let audit = manager.store().audit(&first_party).unwrap();
    assert!(
        audit
            .iter()
            .any(|a| a.op == "reinstall" && a.decision == "ok")
    );
    assert_eq!(manager.store().journal().unwrap(), Vec::new());
}

/// A module migration derives grants of the low and medium tier (what the
/// built-in used), never of the high tier, and never over a stored
/// decision.
#[test]
fn derived_grants_are_at_most_medium_tier_and_never_overwrite() {
    let env = Env::new();
    let mut manager = env.open();
    let first_party = deckpilot_plugin_manifest::PluginId::parse("deckpilot.github-prs").unwrap();
    let package = bundled_package(first_party.as_str(), "1.0.0", &with_notifications());
    let declared = grants_of(&package);
    manager
        .install(
            &package,
            &InstallSource::Bundled,
            &Consent::none("migration:github-prs"),
        )
        .unwrap();
    let tier_of = |tier: Tier| -> std::collections::BTreeSet<GrantKey> {
        declared
            .iter()
            .filter(|(_, scope)| scope.tier() == tier)
            .map(|(key, _)| key.clone())
            .collect()
    };
    let (medium, high) = (tier_of(Tier::Medium), tier_of(Tier::High));
    assert!(!medium.is_empty() && !high.is_empty());

    for key in &high {
        let result = manager.derive_grants(
            &first_party,
            &std::collections::BTreeSet::from([key.clone()]),
            "migration:github-prs",
        );
        assert!(
            matches!(&result, Err(StoreError::BundledGrant { key: k, .. }) if k == key),
            "{result:?}"
        );
    }
    assert_eq!(manager.store().grants(&first_party).unwrap(), []);

    // The user revoked one medium-tier key: deriving leaves it revoked.
    let revoked = medium.iter().next().unwrap().clone();
    manager.revoke(&first_party, &revoked, "user").unwrap();
    let granted = manager
        .derive_grants(&first_party, &medium, "migration:github-prs")
        .unwrap();
    assert_eq!(granted.len(), medium.len() - 1);
    assert!(!granted.contains(&revoked));
    let stored = manager.store().grants(&first_party).unwrap();
    for grant in &stored {
        if grant.key == revoked {
            assert_eq!(grant.status, GrantStatus::Revoked);
            assert_eq!(grant.source, GrantSource::User);
        } else {
            assert_eq!(grant.status, GrantStatus::Granted);
            assert_eq!(grant.source, GrantSource::Derived);
            assert_eq!(grant.decided_by, "migration:github-prs");
        }
    }
    // Idempotent.
    assert_eq!(
        manager
            .derive_grants(&first_party, &medium, "migration:github-prs")
            .unwrap(),
        []
    );
}

/// Derived grants are for copies shipped inside the app: a registry copy
/// of a `deckpilot.*` id gets what the user grants, nothing derived.
#[test]
fn derived_grants_are_refused_for_a_registry_copy() {
    let env = Env::new();
    let mut manager = env.open();
    let first_party = deckpilot_plugin_manifest::PluginId::parse("deckpilot.github-prs").unwrap();
    let package = bundled_package(first_party.as_str(), "1.0.0", &with_notifications());
    let low: std::collections::BTreeSet<GrantKey> = grants_of(&package)
        .iter()
        .filter(|(_, scope)| scope.tier() == Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    assert!(!low.is_empty());
    manager
        .install(
            &package,
            &InstallSource::Registry {
                registry: "https://registry.example/".into(),
            },
            &Consent::none("user"),
        )
        .unwrap();
    let result = manager.derive_grants(&first_party, &low, "migration:github-prs");
    assert!(
        matches!(result, Err(StoreError::SourceNotAllowed { .. })),
        "{result:?}"
    );
    assert_eq!(manager.store().grants(&first_party).unwrap(), []);
}

/// Forgetting a migration's declines makes exactly those permissions
/// undecided again: nothing is granted, and refusals and grants anybody
/// else decided stay.
#[test]
fn forgetting_declines_grants_nothing() {
    let env = Env::new();
    let mut manager = env.open();
    let first_party = deckpilot_plugin_manifest::PluginId::parse("deckpilot.github-prs").unwrap();
    let package = bundled_package(first_party.as_str(), "1.0.0", &with_notifications());
    let declared = grants_of(&package);
    manager
        .install(
            &package,
            &InstallSource::Bundled,
            &Consent::none("migration:github-prs"),
        )
        .unwrap();
    let keys: Vec<GrantKey> = declared.iter().map(|(key, _)| key.clone()).collect();
    assert!(keys.len() >= 3, "{keys:?}");
    let by_migration = "user:migration:github-prs";
    manager
        .revoke(&first_party, &keys[0], by_migration)
        .unwrap();
    manager.revoke(&first_party, &keys[1], "user").unwrap();
    manager
        .grant(&first_party, &Consent::of([keys[2].clone()], by_migration))
        .unwrap();

    let forgotten = manager.forget_declines(&first_party, by_migration).unwrap();
    assert_eq!(forgotten, [keys[0].clone()]);
    let stored = manager.store().grants(&first_party).unwrap();
    assert!(!stored.iter().any(|g| g.key == keys[0]), "undecided again");
    let status = |key: &GrantKey| stored.iter().find(|g| &g.key == key).map(|g| g.status);
    assert_eq!(status(&keys[1]), Some(GrantStatus::Revoked));
    assert_eq!(status(&keys[2]), Some(GrantStatus::Granted));
    assert_eq!(
        manager.forget_declines(&first_party, by_migration).unwrap(),
        []
    );
}

// ------------------------------------------- bundled update, same permissions

/// Key, status and who decided, for every stored grant of `plugin`.
fn grant_rows(manager: &PluginManager, plugin: &PluginId) -> Vec<(String, GrantStatus, String)> {
    manager
        .store()
        .grants(plugin)
        .unwrap()
        .into_iter()
        .map(|g| (g.key.to_string(), g.status, g.decided_by))
        .collect()
}

/// A bundled copy the migration engine installed (low tier derived, the
/// rest waiting for the user's consent) meets a newer bundled version that
/// declares exactly the same permissions: `update` stages it (the
/// ungranted keys look like an escalation), and
/// `apply_bundled_update_unchanged` activates it without granting anything.
/// What the user had granted carries over; what waited still waits.
#[test]
fn a_bundled_update_with_the_same_declared_permissions_applies_without_granting() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = PluginId::parse("deckpilot.github-prs").unwrap();
    let old = bundled_package(plugin.as_str(), "1.0.0", &with_notifications());
    let declared = grants_of(&old);
    let low: Vec<GrantKey> = declared
        .iter()
        .filter(|(_, scope)| scope.tier() == Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    let other: Vec<GrantKey> = declared
        .iter()
        .filter(|(_, scope)| scope.tier() != Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    assert!(other.len() >= 2, "{other:?}");
    manager
        .install(
            &old,
            &InstallSource::Bundled,
            &Consent::of(low, "bundled:0.11.0"),
        )
        .unwrap();
    // The user granted one of the others; the rest still waits.
    manager
        .grant(
            &plugin,
            &Consent::of([other[0].clone()], "user:migration:x"),
        )
        .unwrap();
    let before = grant_rows(&manager, &plugin);

    let new = bundled_package(plugin.as_str(), "1.1.0", &with_notifications());
    assert_eq!(grants_of(&new), declared, "the same declared permissions");
    let outcome = manager.update(&new, &InstallSource::Bundled).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
        "{outcome:?}"
    );
    let applied = manager.apply_bundled_update_unchanged(&plugin).unwrap();
    assert_eq!(applied.map(|v| v.to_string()).as_deref(), Some("1.1.0"));

    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.1.0");
    assert_eq!(record.previous().unwrap().version.to_string(), "1.0.0");
    assert!(record.staged().is_none());
    assert_eq!(
        record.state,
        PluginState::Disabled,
        "still waits for consent"
    );
    assert_eq!(
        grant_rows(&manager, &plugin),
        before,
        "nothing granted, nothing lost"
    );
    assert!(matches!(
        manager.enable(&plugin),
        Err(StoreError::ConsentRequired { .. })
    ));
    // Nothing staged any more: a second call changes nothing.
    assert_eq!(
        manager.apply_bundled_update_unchanged(&plugin).unwrap(),
        None
    );
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

/// A bundled plugin's permissions with `resources` (paths, and `open` when
/// `open`), at plugin API 1.9, and notifications with `notifications`.
fn with_resources(
    plugin: &PluginId,
    version: &str,
    open: bool,
    notifications: bool,
) -> deckpilot_plugin_package::VerifiedPackage {
    let mut permissions = if notifications {
        with_notifications()
    } else {
        base_permissions()
    };
    let mut resources = json!({
        "kind": "resources",
        "paths": true,
        "justification": "Finds the project's folders."
    });
    if open {
        resources["open"] = json!(true);
    }
    permissions.push(resources);
    common::bundled_package_with(plugin.as_str(), version, &permissions, |manifest| {
        manifest["engines"]["pluginApi"] = json!("^1.9");
    })
}

/// An enabled bundled plugin, everything it declares granted by the user.
fn enabled_with_resources(manager: &mut PluginManager, plugin: &PluginId) {
    let old = with_resources(plugin, "1.0.0", false, false);
    manager
        .install(
            &old,
            &InstallSource::Bundled,
            &Consent::none("bundled:0.17.0"),
        )
        .unwrap();
    manager
        .grant(plugin, &Consent::all(&grants_of(&old), "user:test"))
        .unwrap();
    manager.enable(plugin).unwrap();
}

/// An enabled bundled plugin meets a newer bundled version whose only
/// change widens a permission the user granted (`resources` gains `open`):
/// the update follows the app, the plugin stays enabled with exactly the
/// grants it had, the widened scope is not granted (it waits for the user,
/// and does not keep the plugin from running or enabling), and granting it
/// later grants exactly it.
#[test]
fn a_bundled_update_widening_a_granted_permission_applies_without_granting_it() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = PluginId::parse("deckpilot.github-prs").unwrap();
    enabled_with_resources(&mut manager, &plugin);
    let before = grant_rows(&manager, &plugin);
    let open: GrantKey = "resources:open".parse().unwrap();

    let new = with_resources(&plugin, "1.1.0", true, false);
    let outcome = manager.update(&new, &InstallSource::Bundled).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
        "{outcome:?}"
    );
    let applied = manager.apply_bundled_update_unchanged(&plugin).unwrap();
    assert_eq!(applied.map(|v| v.to_string()).as_deref(), Some("1.1.0"));
    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.1.0");
    assert!(record.staged().is_none());
    assert_eq!(record.state, PluginState::Enabled);
    let rows = grant_rows(&manager, &plugin);
    assert_eq!(
        rows.iter()
            .filter(|row| !before.contains(row))
            .map(|(key, status, by)| (key.as_str(), *status, by.as_str()))
            .collect::<Vec<_>>(),
        [(
            "resources:open",
            GrantStatus::Revoked,
            deckpilot_plugin_store::WIDENING_PENDING
        )],
        "nothing granted; the widened scope waits"
    );
    // It still enables (after the agent turned it off, say).
    manager.disable(&plugin).unwrap();
    manager.enable(&plugin).unwrap();

    // The user grants exactly the widened scope.
    manager
        .grant(&plugin, &Consent::of([open.clone()], "user:test"))
        .unwrap();
    let after = grant_rows(&manager, &plugin);
    assert_eq!(
        after
            .iter()
            .filter(|row| !before.contains(row))
            .map(|(key, status, _)| (key.as_str(), *status))
            .collect::<Vec<_>>(),
        [("resources:open", GrantStatus::Granted)]
    );
    assert_eq!(manager.check_consistency().unwrap(), vec![]);
}

/// After a widening follows the app, a later bundled update declaring the
/// same permissions applies as before and keeps the pending row (still
/// not granted). Granted and then revoked by the user, the widened scope
/// does not stop the plugin either: it enables and runs without it.
#[test]
fn a_pending_widening_survives_a_later_update_and_a_revoke_does_not_block() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = PluginId::parse("deckpilot.github-prs").unwrap();
    enabled_with_resources(&mut manager, &plugin);
    let open: GrantKey = "resources:open".parse().unwrap();
    let widened = with_resources(&plugin, "1.1.0", true, false);
    manager.update(&widened, &InstallSource::Bundled).unwrap();
    manager
        .apply_bundled_update_unchanged(&plugin)
        .unwrap()
        .unwrap();
    let pending = grant_rows(&manager, &plugin);

    let later = with_resources(&plugin, "1.2.0", true, false);
    let outcome = manager.update(&later, &InstallSource::Bundled).unwrap();
    if matches!(outcome, UpdateOutcome::AwaitingConsent { .. }) {
        assert_eq!(
            manager
                .apply_bundled_update_unchanged(&plugin)
                .unwrap()
                .map(|v| v.to_string())
                .as_deref(),
            Some("1.2.0")
        );
    }
    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.2.0");
    assert_eq!(record.state, PluginState::Enabled);
    assert_eq!(grant_rows(&manager, &plugin), pending, "still pending");

    // Granted, then revoked by the user: it still enables.
    manager
        .grant(&plugin, &Consent::of([open.clone()], "user:test"))
        .unwrap();
    manager.revoke(&plugin, &open, "user:test").unwrap();
    manager.disable(&plugin).unwrap();
    manager.enable(&plugin).unwrap();
    assert!(
        manager
            .store()
            .grants(&plugin)
            .unwrap()
            .iter()
            .any(|g| g.key == open && g.status == GrantStatus::Revoked)
    );
}

/// Anything but a pure widening of a granted permission stays staged: a
/// new kind of permission, and a widening of a permission the user did not
/// grant.
#[test]
fn a_bundled_update_with_a_new_kind_or_an_ungranted_widening_stays_staged() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = PluginId::parse("deckpilot.github-prs").unwrap();
    enabled_with_resources(&mut manager, &plugin);
    let before = grant_rows(&manager, &plugin);
    // A new kind (notifications), with the widening.
    let new = with_resources(&plugin, "1.1.0", true, true);
    let outcome = manager.update(&new, &InstallSource::Bundled).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        manager.apply_bundled_update_unchanged(&plugin).unwrap(),
        None
    );
    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.0.0");
    assert_eq!(record.staged().unwrap().version.to_string(), "1.1.0");
    assert_eq!(grant_rows(&manager, &plugin), before);
    manager.decline_update(&plugin).unwrap();

    // The widened permission itself is not granted: no follow.
    let resources: GrantKey = "resources".parse().unwrap();
    manager
        .revoke(&plugin, &resources, "user:test")
        .unwrap_or_else(|e| panic!("{e}"));
    let new = with_resources(&plugin, "1.2.0", true, false);
    let outcome = manager.update(&new, &InstallSource::Bundled).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        manager.apply_bundled_update_unchanged(&plugin).unwrap(),
        None
    );
}

/// A bundled update that declares a new permission stays staged: it is
/// never applied without the user's consent.
#[test]
fn a_bundled_update_that_declares_more_stays_staged() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = PluginId::parse("deckpilot.github-prs").unwrap();
    let old = bundled_package(plugin.as_str(), "1.0.0", &base_permissions());
    manager
        .install(
            &old,
            &InstallSource::Bundled,
            &Consent::none("bundled:0.11.0"),
        )
        .unwrap();
    let before = grant_rows(&manager, &plugin);
    let new = bundled_package(plugin.as_str(), "1.1.0", &with_notifications());
    let outcome = manager.update(&new, &InstallSource::Bundled).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        manager.apply_bundled_update_unchanged(&plugin).unwrap(),
        None
    );
    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.0.0");
    assert_eq!(record.staged().unwrap().version.to_string(), "1.1.0");
    assert_eq!(grant_rows(&manager, &plugin), before);
}

/// Only a copy from the application's bundle: a registry or sideloaded
/// copy's staged update with the same declared permissions is never
/// applied by it.
#[test]
fn a_registry_or_sideloaded_update_never_applies_without_consent() {
    for source in [
        InstallSource::Registry {
            registry: "https://registry.example".into(),
        },
        InstallSource::Sideload,
    ] {
        let env = Env::new();
        let mut manager = env.open();
        let old = package("1.0.0", &base_permissions());
        manager
            .install(&old, &source, &Consent::none("user"))
            .unwrap();
        let new = package("1.1.0", &base_permissions());
        let outcome = manager.update(&new, &source).unwrap();
        assert!(
            matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
            "{source:?}: {outcome:?}"
        );
        assert_eq!(
            manager.apply_bundled_update_unchanged(&id()).unwrap(),
            None,
            "{source:?}"
        );
        let record = manager.store().plugin(&id()).unwrap().unwrap();
        assert_eq!(
            record.active().unwrap().version.to_string(),
            "1.0.0",
            "{source:?}"
        );
        assert_eq!(
            record.staged().unwrap().version.to_string(),
            "1.1.0",
            "{source:?}"
        );
        assert!(
            manager.store().grants(&id()).unwrap().is_empty(),
            "{source:?}"
        );
    }
}

/// A bundled copy installed like the migration engine installs it: the low
/// tier derived, the rest waiting for consent.
fn bundled_waiting(manager: &mut PluginManager, permissions: &[serde_json::Value]) -> PluginId {
    let plugin = PluginId::parse("deckpilot.github-prs").unwrap();
    let old = bundled_package(plugin.as_str(), "1.0.0", permissions);
    let low: Vec<GrantKey> = grants_of(&old)
        .iter()
        .filter(|(_, scope)| scope.tier() == Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    manager
        .install(
            &old,
            &InstallSource::Bundled,
            &Consent::of(low, "bundled:0.11.0"),
        )
        .unwrap();
    plugin
}

/// Stages `permissions` as the bundled 1.1.0 and asserts the update is
/// never applied by `apply_bundled_update_unchanged`.
fn stays_staged(manager: &mut PluginManager, plugin: &PluginId, permissions: &[serde_json::Value]) {
    let before = grant_rows(manager, plugin);
    let new = bundled_package(plugin.as_str(), "1.1.0", permissions);
    let outcome = manager.update(&new, &InstallSource::Bundled).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        manager.apply_bundled_update_unchanged(plugin).unwrap(),
        None
    );
    let record = manager.store().plugin(plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.0.0");
    assert_eq!(record.staged().unwrap().version.to_string(), "1.1.0");
    assert_eq!(grant_rows(manager, plugin), before);
}

/// A broader scope of the same key (GET → GET and POST) stays staged.
#[test]
fn a_bundled_update_with_a_broader_scope_stays_staged() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = bundled_waiting(&mut manager, &base_permissions());
    let mut broader = base_permissions();
    broader[0]["methods"] = json!(["GET", "POST"]);
    stays_staged(&mut manager, &plugin, &broader);
}

/// A narrower declaration (POST dropped, background removed) is not the
/// same declared set either: it stays staged too (for now; accepting a
/// subset is a later decision).
#[test]
fn a_narrowing_bundled_update_stays_staged() {
    let env = Env::new();
    let mut manager = env.open();
    let mut wider = base_permissions();
    wider[0]["methods"] = json!(["GET", "POST"]);
    let plugin = bundled_waiting(&mut manager, &wider);
    stays_staged(&mut manager, &plugin, &base_permissions());
    let env = Env::new();
    let mut manager = env.open();
    let plugin = bundled_waiting(&mut manager, &base_permissions());
    stays_staged(&mut manager, &plugin, &without_background());
}

/// The same permissions declared in another order are the same declared
/// set: the update applies and grants nothing.
#[test]
fn reordered_declarations_apply_and_grant_nothing() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = bundled_waiting(&mut manager, &with_notifications());
    let before = grant_rows(&manager, &plugin);
    let mut reordered = with_notifications();
    reordered.reverse();
    let new = bundled_package(plugin.as_str(), "1.1.0", &reordered);
    manager.update(&new, &InstallSource::Bundled).unwrap();
    assert_eq!(
        manager
            .apply_bundled_update_unchanged(&plugin)
            .unwrap()
            .map(|v| v.to_string())
            .as_deref(),
        Some("1.1.0")
    );
    assert_eq!(grant_rows(&manager, &plugin), before);
    assert_eq!(state_of(&manager, &plugin), PluginState::Disabled);
}

/// A permission the user declined (revoked) stays declined across the
/// apply: nothing is granted back.
#[test]
fn a_declined_grant_stays_declined_across_the_apply() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = bundled_waiting(&mut manager, &with_notifications());
    let notifications = key_of("notifications");
    manager
        .revoke(&plugin, &notifications, "user:migration:x")
        .unwrap();
    let before = grant_rows(&manager, &plugin);
    assert!(before.contains(&(
        "notifications".to_owned(),
        GrantStatus::Revoked,
        "user:migration:x".to_owned()
    )));
    let new = bundled_package(plugin.as_str(), "1.1.0", &with_notifications());
    manager.update(&new, &InstallSource::Bundled).unwrap();
    manager
        .apply_bundled_update_unchanged(&plugin)
        .unwrap()
        .unwrap();
    assert_eq!(grant_rows(&manager, &plugin), before, "still declined");
}

/// Staged files changed on disk: an integrity error, the staged copy is
/// dropped and the old version stays active.
#[test]
fn tampered_staged_files_are_refused_and_dropped() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = bundled_waiting(&mut manager, &with_notifications());
    let new = bundled_package(plugin.as_str(), "1.1.0", &with_notifications());
    manager.update(&new, &InstallSource::Bundled).unwrap();
    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    let dir = manager
        .layout()
        .resolve(&record.staged().unwrap().install_dir);
    let readme = dir.join("README.md");
    let mut permissions = std::fs::metadata(&readme).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&readme, permissions).unwrap();
    std::fs::write(&readme, b"tampered").unwrap();
    let result = manager.apply_bundled_update_unchanged(&plugin);
    assert!(
        matches!(result, Err(StoreError::Integrity { .. })),
        "{result:?}"
    );
    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.0.0");
    assert!(record.staged().is_none(), "dropped");
}

/// A registry update staged over a bundled install makes the copy a
/// registry one: it is never applied by the bundled rule.
#[test]
fn a_registry_update_staged_over_a_bundled_install_never_applies() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = bundled_waiting(&mut manager, &base_permissions());
    let before = grant_rows(&manager, &plugin);
    let new = bundled_package(plugin.as_str(), "1.1.0", &base_permissions());
    let source = InstallSource::Registry {
        registry: "https://registry.example".into(),
    };
    let outcome = manager.update(&new, &source).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::AwaitingConsent { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        manager.apply_bundled_update_unchanged(&plugin).unwrap(),
        None
    );
    let record = manager.store().plugin(&plugin).unwrap().unwrap();
    assert_eq!(record.active().unwrap().version.to_string(), "1.0.0");
    assert_eq!(record.staged().unwrap().version.to_string(), "1.1.0");
    assert_eq!(grant_rows(&manager, &plugin), before);
}

/// An enabled plugin that would lack a required grant after the apply
/// (its row was forgotten) is never switched by the bundled rule: the
/// update stays staged and the plugin keeps running its version.
#[test]
fn an_enabled_plugin_missing_a_required_grant_is_not_switched() {
    let env = Env::new();
    let mut manager = env.open();
    let plugin = PluginId::parse("deckpilot.github-prs").unwrap();
    let old = bundled_package(plugin.as_str(), "1.0.0", &base_permissions());
    let declared = grants_of(&old);
    let low: Vec<GrantKey> = declared
        .iter()
        .filter(|(_, scope)| scope.tier() == Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    let other: Vec<GrantKey> = declared
        .iter()
        .filter(|(_, scope)| scope.tier() != Tier::Low)
        .map(|(key, _)| key.clone())
        .collect();
    manager
        .install(
            &old,
            &InstallSource::Bundled,
            &Consent::of(low, "bundled:0.11.0"),
        )
        .unwrap();
    manager
        .grant(&plugin, &Consent::of(other.clone(), "user:migration:x"))
        .unwrap();
    manager.enable(&plugin).unwrap();
    // One required grant is declined and then forgotten (Retry): no row.
    manager
        .revoke(&plugin, &other[0], "user:migration:x")
        .unwrap();
    manager
        .forget_declines(&plugin, "user:migration:x")
        .unwrap();
    assert_eq!(state_of(&manager, &plugin), PluginState::Enabled);
    assert!(
        !grant_rows(&manager, &plugin)
            .iter()
            .any(|(key, _, _)| *key == other[0].to_string())
    );
    stays_staged(&mut manager, &plugin, &base_permissions());
    assert_eq!(state_of(&manager, &plugin), PluginState::Enabled);
}

fn state_of(manager: &PluginManager, plugin: &PluginId) -> PluginState {
    manager.store().plugin(plugin).unwrap().unwrap().state
}
