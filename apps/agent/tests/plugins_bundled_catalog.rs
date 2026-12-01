//! DeckPilot's bundled plugins as a catalog (`listBundledPlugins`,
//! `installBundledPlugin`, feature `bundledCatalog`) through the real
//! agent, the real sandboxed host and the verified `deckpilot.projects`
//! release artifact bundled as the release bundles it (class `migration`):
//!
//! * `a_fresh_computer_lists_projects_and_installs_it_on_request`: on a
//!   fresh data directory nothing installs Projects (no migration is
//!   eligible), yet it is listed as available; the user's install puts the
//!   pinned bundled copy in place with the low-tier permissions only, the
//!   rest waiting for consent; once enabled it loads and runs, and a
//!   restart neither removes nor repeats it. Before the feature the agent
//!   listed nothing and had no way to install it;
//! * `a_migration_that_becomes_eligible_keeps_the_manual_install`: the
//!   data later uses projects (a profile with projects and a stored
//!   `projects.current` key); the migration finds the user's copy, installs
//!   nothing twice, keeps the user's grants and cuts over;
//! * `a_migration_that_becomes_eligible_asks_for_the_consent_still_pending`:
//!   installed manually and never enabled (its `projectContext:select`
//!   still waits for consent); the migration that becomes eligible later
//!   keeps the copy, asks for exactly that consent, and cuts over once the
//!   user gives it;
//! * `the_users_disable_holds_off_a_later_migration`: the user turned the
//!   manually installed copy off; the migration that becomes eligible
//!   later respects it, and the catalog shows the plugin as held.
#![cfg(feature = "plugins")]

#[path = "support/first_party.rs"]
mod first_party;
mod support;

use std::time::{Duration, Instant};

use deckpilot_core::{
    ActionInstanceId, ActionParameters, ActionTypeId, Profile, Project, ProjectId, ProjectKey,
};
use deckpilot_ipc::plugins::{
    BundledClass, BundledPlugin, BundledStatus, MigrationPhase, PermissionStatus, PluginState,
    reason,
};
use deckpilot_ipc::{ClientError, Request, Response};
use deckpilot_plugin_bundled::BundleClass;
use deckpilot_plugin_manifest::PluginId;
use deckpilot_plugin_store::InstallSource;
use deckpilot_storage::ConfigStore as _;
use first_party::{Agent, Env, PROJECTS, SETTLE};

async fn bundled(agent: &Agent) -> BundledPlugin {
    match agent.ok(Request::ListBundledPlugins).await {
        Response::BundledPlugins { plugins } => plugins
            .into_iter()
            .find(|p| p.id == PROJECTS.id)
            .unwrap_or_else(|| panic!("{} is not listed\n{}", PROJECTS.id, agent.log())),
        other => panic!("unexpected {other:?}"),
    }
}

async fn installed(agent: &Agent) -> Vec<String> {
    match agent.ok(Request::ListPlugins).await {
        Response::Plugins { plugins } => plugins.into_iter().map(|p| p.id).collect(),
        other => panic!("unexpected {other:?}"),
    }
}

/// The user's install from the catalog; the plugin's details.
async fn install(agent: &Agent) -> deckpilot_ipc::plugins::PluginDetails {
    match agent
        .ok(Request::InstallBundledPlugin {
            plugin: PROJECTS.id.into(),
        })
        .await
    {
        Response::Plugin { plugin } => *plugin,
        other => panic!("unexpected {other:?}"),
    }
}

/// A fresh install: no profile, nothing that uses projects.
fn fresh(name: &str) -> Env {
    Env::new(name, PROJECTS, BundleClass::Migration, None, None)
}

/// Installs Projects from the catalog and enables it with the user's
/// consent to everything it declares.
async fn install_and_enable(agent: &Agent) {
    let details = install(agent).await;
    assert_eq!(details.summary.state, PluginState::Disabled);
    agent.enable().await;
}

/// A profile with projects and a stored `projects.current` key, as the
/// configuration of a user who started using projects later.
fn use_projects(env: &Env) -> (ActionInstanceId, ProjectId) {
    let mut profile = Profile::new("Work");
    profile
        .projects
        .push(Project::new(ProjectKey::new("SHOP").unwrap(), "Shop"));
    let project = profile.projects[0].id;
    let key = ActionInstanceId::new();
    profile.actions.push(deckpilot_core::ActionInstance {
        id: key,
        name: "projects.current".into(),
        action_type: ActionTypeId::new("projects.current").unwrap(),
        parameters: ActionParameters::new(),
        description: String::new(),
        icon: None,
        label: None,
    });
    let store = support::open_store(&env.paths, &env.key);
    store.save_profile(&profile).unwrap();
    store.set_active_profile(Some(profile.id)).unwrap();
    store.set_active_project(profile.id, Some(project)).unwrap();
    (key, project)
}

async fn migration_phase(agent: &Agent, done: impl Fn(MigrationPhase) -> bool) -> MigrationPhase {
    let deadline = Instant::now() + SETTLE;
    loop {
        if let Response::ModuleMigrations { migrations } =
            agent.ok(Request::ListModuleMigrations).await
            && let Some(m) = migrations.iter().find(|m| m.module == "projects")
            && done(m.phase)
        {
            return m.phase;
        }
        assert!(Instant::now() < deadline, "{}", agent.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_computer_lists_projects_and_installs_it_on_request() {
    let env = fresh("plugins-bundled-catalog-fresh");
    let agent = env.start().await;
    let runtime = match agent.ok(Request::GetPluginRuntime).await {
        Response::PluginRuntime { status } => status,
        other => panic!("unexpected {other:?}"),
    };
    assert!(
        runtime
            .features
            .iter()
            .any(|f| f == deckpilot_ipc::plugins::feature::BUNDLED_CATALOG),
        "{:?}",
        runtime.features
    );

    // ---- nothing installs it; the catalog lists it as available.
    assert!(!installed(&agent).await.iter().any(|id| id == PROJECTS.id));
    let entry = bundled(&agent).await;
    assert_eq!(entry.class, BundledClass::Migration);
    assert_eq!(entry.status, BundledStatus::Available, "{entry:?}");
    assert!(entry.installable);
    assert_eq!(entry.installed_version, None);
    let listing = entry.listing.expect("the verified bundled manifest");
    assert_eq!(listing.name, "Projects", "localized, never a `t:` key");
    assert!(listing.official && listing.bundled_only);
    let version = &listing.versions[0];
    assert_eq!(version.version, entry.version);
    assert!(version.incompatible.is_empty(), "{version:?}");
    assert!(
        version
            .permissions
            .iter()
            .any(|p| p["kind"] == "projectContext"),
        "{:?}",
        version.permissions
    );

    // ---- the user's install: the pinned copy, privileged grants waiting.
    let details = install(&agent).await;
    assert_eq!(details.summary.state, PluginState::Disabled);
    assert_eq!(details.summary.version, entry.version);
    let select = details
        .permissions
        .iter()
        .find(|p| p.key == "projectContext:select")
        .unwrap_or_else(|| panic!("{:?}", details.permissions));
    assert_ne!(select.status, PermissionStatus::Granted, "never automatic");
    assert_eq!(bundled(&agent).await.status, BundledStatus::Disabled);
    let again = agent
        .request(Request::InstallBundledPlugin {
            plugin: PROJECTS.id.into(),
        })
        .await;
    match again {
        Err(ClientError::Agent(e)) => {
            assert_eq!(
                e.reason.as_deref(),
                Some(reason::ALREADY_INSTALLED),
                "{e:?}"
            );
        }
        other => panic!("a second install must be refused: {other:?}"),
    }

    // ---- enabled with the user's consent, it loads and runs.
    agent.enable().await;
    let entry = bundled(&agent).await;
    assert_eq!(entry.status, BundledStatus::Enabled);
    assert!(!entry.installable);
    // No profile on a fresh computer: the plugin's own answer, from its
    // module running in the host.
    let outcome = agent.invoke("active", &serde_json::json!({})).await;
    assert_eq!(
        outcome.code.as_deref(),
        Some("no-active-profile"),
        "{outcome:?}\n{}",
        agent.log()
    );
    agent.stop().await;
    let record = env
        .plugin_store()
        .plugin(&PluginId::parse(PROJECTS.id).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(record.source, InstallSource::Bundled, "the app's own copy");

    // ---- a restart keeps it: seeding and migration leave it alone.
    let agent = env.start().await;
    let entry = bundled(&agent).await;
    assert_eq!(entry.status, BundledStatus::Enabled, "{entry:?}");
    assert_eq!(
        installed(&agent)
            .await
            .iter()
            .filter(|id| *id == PROJECTS.id)
            .count(),
        1
    );
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_migration_that_becomes_eligible_keeps_the_manual_install() {
    let env = fresh("plugins-bundled-catalog-migration");
    let agent = env.start().await;
    install_and_enable(&agent).await;
    let before = agent.details().await;
    agent.stop().await;
    let id = PluginId::parse(PROJECTS.id).unwrap();
    let installed_at = env
        .plugin_store()
        .plugin(&id)
        .unwrap()
        .unwrap()
        .installed_at;

    let (key, _) = use_projects(&env);
    let agent = env.start().await;
    migration_phase(&agent, |p| p == MigrationPhase::CutOver).await;
    let after = agent.details().await;
    assert_eq!(after.summary.version, before.summary.version);
    assert_eq!(after.summary.state, PluginState::Enabled);
    for permission in &before.permissions {
        let now = after
            .permissions
            .iter()
            .find(|p| p.key == permission.key)
            .unwrap();
        assert_eq!(now.status, permission.status, "{}", permission.key);
    }
    // The stored key runs through the plugin; the project is still there.
    let deadline = Instant::now() + SETTLE;
    loop {
        let outcome = agent.run_action(key).await;
        if outcome.ok {
            assert_eq!(outcome.message, "SHOP (Shop)");
            break;
        }
        assert!(Instant::now() < deadline, "{outcome:?}\n{}", agent.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    agent.stop().await;
    assert_eq!(
        env.plugin_store()
            .plugin(&id)
            .unwrap()
            .unwrap()
            .installed_at,
        installed_at,
        "not installed twice"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_users_disable_holds_off_a_later_migration() {
    let env = fresh("plugins-bundled-catalog-held");
    let agent = env.start().await;
    install_and_enable(&agent).await;
    agent.disable().await;
    agent.stop().await;

    use_projects(&env);
    let agent = env.start().await;
    migration_phase(&agent, |p| p == MigrationPhase::NotEligible).await;
    assert_eq!(agent.details().await.summary.state, PluginState::Disabled);
    let entry = bundled(&agent).await;
    assert_eq!(entry.status, BundledStatus::Held, "{entry:?}");
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_migration_that_becomes_eligible_asks_for_the_consent_still_pending() {
    let env = fresh("plugins-bundled-catalog-pending");
    let agent = env.start().await;
    let details = install(&agent).await;
    assert_eq!(details.summary.state, PluginState::Disabled);
    agent.stop().await;
    let id = PluginId::parse(PROJECTS.id).unwrap();
    let installed_at = env
        .plugin_store()
        .plugin(&id)
        .unwrap()
        .unwrap()
        .installed_at;

    let (key, _) = use_projects(&env);
    let agent = env.start().await;
    migration_phase(&agent, |p| p == MigrationPhase::AwaitingConsent).await;
    let Response::ModuleMigrations { migrations } = agent.ok(Request::ListModuleMigrations).await
    else {
        panic!("migrations expected");
    };
    let info = migrations
        .into_iter()
        .find(|m| m.module == "projects")
        .unwrap();
    let pending: Vec<String> = info
        .consent
        .iter()
        .filter(|item| item.decision == deckpilot_ipc::plugins::ConsentDecision::Pending)
        .map(|item| item.key.clone())
        .collect();
    assert!(
        pending.iter().any(|k| k == "projectContext:select"),
        "{pending:?}"
    );
    assert_eq!(agent.details().await.summary.state, PluginState::Disabled);
    agent
        .ok(Request::DecideModuleMigration {
            module: "projects".into(),
            approve: pending,
            decline: Vec::new(),
        })
        .await;
    migration_phase(&agent, |p| p == MigrationPhase::CutOver).await;
    let deadline = Instant::now() + SETTLE;
    loop {
        let outcome = agent.run_action(key).await;
        if outcome.ok {
            assert_eq!(outcome.message, "SHOP (Shop)");
            break;
        }
        assert!(Instant::now() < deadline, "{outcome:?}\n{}", agent.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    agent.stop().await;
    assert_eq!(
        env.plugin_store()
            .plugin(&id)
            .unwrap()
            .unwrap()
            .installed_at,
        installed_at,
        "not installed twice"
    );
}

/// An agent whose plugin API is below the bundled copy's (here 1.12 for
/// Projects 0.3.0's `^1.13`, set with the test-only `DECKPILOT_TEST_PLUGIN_API`):
/// the catalog lists it `incompatible` and not installable, and a direct
/// `installBundledPlugin` is refused with the reason `incompatible` (not a
/// verification failure); nothing is installed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_install_needing_a_higher_plugin_api_is_refused_as_incompatible() {
    let mut env = fresh("plugins-bundled-catalog-api");
    env.extra_env
        .push(("DECKPILOT_TEST_PLUGIN_API".into(), "1.12".into()));
    let agent = env.start().await;
    let entry = bundled(&agent).await;
    assert_eq!(entry.status, BundledStatus::Incompatible, "{entry:?}");
    assert!(!entry.installable);
    match agent
        .request(Request::InstallBundledPlugin {
            plugin: PROJECTS.id.into(),
        })
        .await
    {
        Err(ClientError::Agent(e)) => {
            assert_eq!(e.reason.as_deref(), Some(reason::INCOMPATIBLE), "{e:?}");
            assert!(e.message.contains("needs plugin API ^1.13"), "{e:?}");
        }
        other => panic!("the install must be refused: {other:?}"),
    }
    assert!(!installed(&agent).await.iter().any(|id| id == PROJECTS.id));
    agent.stop().await;
}

/// Projects installed from the catalog at the earlier bundled version
/// (0.2.0, as v0.17.0 bundled it) and enabled with the user's consent; the
/// app update bundles the released 0.3.0, whose only change in permissions
/// widens the granted `resources` with `open` (high tier). At the next
/// start the copy follows the app: 0.3.0 is active and enabled with exactly
/// the grants the user gave, nothing new granted; `resources:open` is
/// listed as not granted, waiting for the user. Granted later, it is the
/// only permission that changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_catalog_install_follows_the_app_to_the_next_bundled_version() {
    let env = fresh("plugins-bundled-catalog-update");
    let released = support::official::locked_version(PROJECTS.id);
    env.restage(BundleClass::Migration, &|_, manifest| as_0_2_0(manifest));
    let agent = env.start().await;
    install_and_enable(&agent).await;
    let before = agent.details().await;
    assert_eq!(before.summary.version, "0.2.0");
    agent.stop().await;

    env.restage(BundleClass::Migration, &|_, _| {});
    let agent = env.start().await;
    let after = updated(&agent, &released).await;
    assert_eq!(after.summary.state, PluginState::Enabled, "{}", agent.log());
    assert_eq!(after.summary.staged_version, None);
    for permission in &before.permissions {
        let now = after
            .permissions
            .iter()
            .find(|p| p.key == permission.key)
            .unwrap_or_else(|| panic!("{} is gone", permission.key));
        assert_eq!(now.status, permission.status, "{}", permission.key);
    }
    let open = after
        .permissions
        .iter()
        .find(|p| p.key == "resources:open")
        .unwrap_or_else(|| panic!("{:?}", after.permissions));
    assert_eq!(
        open.status,
        PermissionStatus::NotGranted,
        "never granted by an update, and not reported as revoked"
    );
    let entry = bundled(&agent).await;
    assert_eq!(entry.status, BundledStatus::Enabled, "{entry:?}");
    assert_eq!(entry.installed_version, Some(released));
    // It runs: the plugin's own answer from its module.
    let outcome = agent.invoke("active", &serde_json::json!({})).await;
    assert_eq!(
        outcome.code.as_deref(),
        Some("no-active-profile"),
        "{outcome:?}"
    );

    // The user allows exactly the widened scope: nothing else changes.
    agent
        .ok(Request::GrantPluginPermissions {
            plugin: PROJECTS.id.into(),
            permissions: vec!["resources:open".into()],
        })
        .await;
    let granted = agent.details().await;
    for permission in &granted.permissions {
        let was = after.permissions.iter().find(|p| p.key == permission.key);
        let expected = if permission.key == "resources:open" {
            PermissionStatus::Granted
        } else {
            was.unwrap().status
        };
        assert_eq!(permission.status, expected, "{}", permission.key);
    }
    agent.stop().await;
}

/// R1's probe: Projects 0.2.0 installed from the catalog and turned off by
/// the user; the app update bundles 0.3.0. At the next start the copy
/// follows the app to 0.3.0, still off, the user's `disabled` tombstone
/// kept (and nothing enabled it). Turned on again, it loads at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_the_user_turned_off_is_updated_and_loads_when_turned_on() {
    let env = fresh("plugins-bundled-catalog-off-update");
    let released = support::official::locked_version(PROJECTS.id);
    env.restage(BundleClass::Migration, &|_, manifest| as_0_2_0(manifest));
    let agent = env.start().await;
    install_and_enable(&agent).await;
    agent.disable().await;
    agent.stop().await;
    let id = PluginId::parse(PROJECTS.id).unwrap();
    let decision = |env: &Env| {
        env.plugin_store()
            .tombstone(&id)
            .unwrap()
            .map(|t| t.decision)
    };
    assert_eq!(
        decision(&env),
        Some(deckpilot_plugin_store::TombstoneDecision::Disabled)
    );

    env.restage(BundleClass::Migration, &|_, _| {});
    let agent = env.start().await;
    let after = updated(&agent, &released).await;
    assert_eq!(after.summary.state, PluginState::Disabled, "still off");
    let entry = bundled(&agent).await;
    assert_eq!(entry.status, BundledStatus::Held, "{entry:?}");
    agent.stop().await;
    assert_eq!(
        decision(&env),
        Some(deckpilot_plugin_store::TombstoneDecision::Disabled),
        "the user's decision stays"
    );

    // Turned on again: the pinned version, loaded at once.
    let agent = env.start().await;
    agent.enable().await;
    let outcome = agent.invoke("active", &serde_json::json!({})).await;
    assert_eq!(
        outcome.code.as_deref(),
        Some("no-active-profile"),
        "{outcome:?}\n{}",
        agent.log()
    );
    agent.stop().await;
}

/// The plugin's details once its active version is `released`.
async fn updated(agent: &Agent, released: &str) -> deckpilot_ipc::plugins::PluginDetails {
    let deadline = Instant::now() + SETTLE;
    loop {
        let details = agent.details().await;
        if details.summary.version == released {
            return details;
        }
        assert!(Instant::now() < deadline, "{details:?}\n{}", agent.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Projects 0.2.0, as v0.17.0 bundled it, from the contract of the bundled
/// 0.3.0: without `open-repository` (plugin API 1.13) and its error codes,
/// `resources` without `open`.
fn as_0_2_0(manifest: &mut serde_json::Value) {
    manifest["version"] = "0.2.0".into();
    manifest["engines"]["pluginApi"] = "^1.12".into();
    if let Some(actions) = manifest["contributes"]["actions"].as_array_mut() {
        actions.retain(|a| a["id"] != "open-repository");
    }
    if let Some(codes) = manifest["contributes"]["errorCodes"].as_object_mut() {
        for code in [
            "ide-not-found",
            "invalid-path",
            "not-found",
            "repository-not-in-project",
            "repository-unbound",
        ] {
            codes.remove(code);
        }
    }
    if let Some(permissions) = manifest["permissions"].as_array_mut() {
        for permission in permissions.iter_mut().filter(|p| p["kind"] == "resources") {
            if let Some(resources) = permission.as_object_mut() {
                resources.remove("open");
                resources.insert("justification".into(), "t:permissions.resources".into());
            }
        }
    }
}
