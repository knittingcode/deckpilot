//! The Projects acceptance at agent level (plugin API 1.13,
//! `repository.open`), through the real agent and the real sandboxed host
//! (feature `plugins`). The owner's scenario is the fixture, never
//! production data: PLG → CMS, SCRIPTS, WWW · FRG → SCRIPTS, WWW · Shared
//! → CMS, the same repository keys in several projects, each repository
//! with its own folder on this computer (paths with spaces and non-ASCII
//! letters), a remote typed by hand and, for some, its own IDE.
//!
//! Most of it runs twice over: with the test fixture
//! `plugins/first-party/test-fixtures/projects-open`, bundled as
//! `deckpilot.projects` (the project context provider), whose manifest the
//! refusal tests change (no `resources.open`, `^1.12`) and whose
//! `open-repository` passes `projectId` and `path` through; and with the
//! released Projects 0.3.0 as the release bundles it (below).
//!
//! No IDE is ever started: the IDEs are fake executables in the test's
//! folder, and every program the agent would start goes to a file
//! (`DECKPILOT_TEST_PLUGIN_LAUNCH`, feature `test-hooks`).
//!
//! * `plg_frg_and_shared_open_their_own_repositories`: open "www" in PLG
//!   (`PhpStorm`, PLG's folder), next to FRG (VS Code with its arguments,
//!   FRG's folder), next to Shared ("www" is not configured there:
//!   `repository-not-in-project`; its "cms", stored as 0.17.0 stored
//!   repositories, opens with the system's handler), next wraps to PLG,
//!   previous goes back; a project named by id; an unbound repository and
//!   a missing folder; the active project survives a restart of the agent;
//!   disabling and uninstalling the plugin keep every project, and project
//!   switching is unavailable while it is off;
//! * `a_plugin_without_resources_open_is_refused` and
//!   `a_manifest_below_1_13_cannot_open_a_repository`: refused with
//!   `not-permitted`, nothing launched.
//!
//! With the released Projects 0.3.0, bundled as the release bundles it
//! (`migration` class: never enabled without the user's consent):
//!
//! * `the_released_plugin_opens_plg_frg_and_shared`: its own
//!   `open-repository` key opens PLG's www in `PhpStorm` and FRG's in VS
//!   Code, each with its own project's folder; Shared has no www
//!   (`repository-not-in-project`, naming Shared); its `next` and
//!   `previous` keys wrap; the active project survives a restart;
//! * `the_released_plugin_s_view_and_variables_follow_its_state`: while it
//!   is off, the Projects view is not listed and its project variables do
//!   not resolve, and every project stays; turned on again, both are back;
//! * `an_update_from_0_2_0_keeps_projects_working`: 0.2.0 enabled, then the
//!   app update bundles 0.3.0: it follows at the next start, enabled with
//!   exactly the grants given before; `next` works, `open-repository` is
//!   refused (`not-permitted`) and opens nothing until the user allows
//!   `resources:open`, then it opens.
#![cfg(feature = "plugins")]

#[path = "support/first_party.rs"]
mod first_party;
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use deckpilot_core::ide::{IdeKind, IdeSettings};
use deckpilot_core::launch::{self, OpenTarget};
use deckpilot_core::{
    CycleDirection, MachineConfig, MachineResourceBinding, Os, Profile, Project, ProjectId,
    ProjectKey, Repository, RepositoryId, RepositoryKey, RepositoryRemote, ResourceKey,
    ResourceKind,
};
use deckpilot_ipc::plugins::{PluginRetention, PluginState};
use deckpilot_ipc::{Request, Response};
use deckpilot_plugin_bundled::BundleClass;
use deckpilot_storage::ConfigStore;
use first_party::{Env, FirstParty, Outcome};
use serde_json::{Value, json};

/// The fixture, staged where the Projects plugin is bundled.
const PROJECTS: FirstParty = FirstParty {
    id: "deckpilot.projects",
    released: "migration",
};

fn runtime() -> PathBuf {
    first_party::repo().join("plugins/runtime")
}

fn fixture_dir() -> PathBuf {
    first_party::repo().join("plugins/first-party/test-fixtures/projects-open")
}

/// The fixture's module, built with the `guest` profile (or taken from
/// `DECKPILOT_E2E_WASM_DIR`).
fn module() -> &'static Path {
    static MODULE: OnceLock<PathBuf> = OnceLock::new();
    MODULE.get_or_init(|| {
        const FILE: &str = "deckpilot_projects_open_fixture.wasm";
        if let Some(dir) = std::env::var_os("DECKPILOT_E2E_WASM_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.join(FILE).is_file())
        {
            return dir.join(FILE);
        }
        let status = Command::new(option_env!("CARGO").unwrap_or("cargo"))
            .current_dir(runtime())
            .args([
                "build",
                "--locked",
                "-p",
                "deckpilot-projects-open-fixture",
                "--target",
                "wasm32-unknown-unknown",
                "--profile",
                "guest",
            ])
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .status()
            .expect("cargo runs");
        assert!(status.success(), "the fixture did not build");
        runtime()
            .join("target/wasm32-unknown-unknown/guest")
            .join(FILE)
    })
}

/// The fixture's bundle (manifest, LICENSE, icon, module) under `dir`.
fn bundle(dir: &Path) -> PathBuf {
    let bundle = dir.join("fixture-bundle");
    std::fs::create_dir_all(bundle.join("assets")).unwrap();
    for file in ["manifest.json", "LICENSE", "assets/icon-128.png"] {
        std::fs::copy(fixture_dir().join(file), bundle.join(file)).unwrap();
    }
    std::fs::copy(module(), bundle.join("plugin.wasm")).unwrap();
    bundle
}

/// A fake IDE: an executable that is never run.
fn fake_ide(path: &Path) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    plain(path.canonicalize().unwrap())
}

/// `path` as a person picks it: on Windows `canonicalize` answers a
/// verbatim `\\?\C:\…` path, which the IDE settings refuse (`:` after
/// the drive) and no file picker returns, so the prefix is dropped.
fn plain(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.display().to_string();
        let drive = |rest: &&str| rest.as_bytes().get(1) == Some(&b':');
        if let Some(rest) = text.strip_prefix(r"\\?\").filter(drive) {
            return PathBuf::from(rest);
        }
    }
    path
}

struct Scenario {
    profile: Profile,
    machine: MachineConfig,
    plg: ProjectId,
    frg: ProjectId,
    shared: ProjectId,
    /// The folders by `<project>/<repository>`.
    folders: std::collections::BTreeMap<&'static str, PathBuf>,
    phpstorm: PathBuf,
    vscode: PathBuf,
}

/// PLG → cms, scripts, www · FRG → scripts, www · Shared → cms. PLG's
/// default IDE is `PhpStorm`; FRG's www has VS Code with an argument; PLG's
/// scripts is not bound on this computer; FRG's scripts is bound to a
/// folder that is gone; Shared's cms has no IDE fields at all (as 0.17.0
/// stored it) and opens with the system's handler.
fn scenario(root: &Path) -> Scenario {
    let base = root.join("Projekty źródła");
    let phpstorm = fake_ide(&root.join("IDE tools/phpstorm.sh"));
    let vscode = fake_ide(&root.join("IDE tools/code"));
    let mut machine = MachineConfig::new(Os::current());
    let mut folders = std::collections::BTreeMap::new();
    let mut repository = |project: &str, key: &str, name: &str, bound: Option<&'static str>| {
        let resource = format!("{}.{key}", project.to_lowercase());
        if let Some(label) = bound {
            let folder = base.join(project).join(name);
            std::fs::create_dir_all(folder.join("public")).unwrap();
            let folder = plain(folder.canonicalize().unwrap());
            machine.set_binding(MachineResourceBinding {
                key: ResourceKey::new(&resource).unwrap(),
                kind: ResourceKind::Directory,
                value: folder.display().to_string(),
            });
            folders.insert(label, folder);
        }
        let mut repository = Repository {
            id: RepositoryId::new(),
            key: RepositoryKey::new(key).unwrap(),
            name: name.into(),
            resource: ResourceKey::new(resource).unwrap(),
            description: None,
            remotes: Vec::new(),
            ide: None,
            working_directory: None,
            commands: Vec::new(),
        };
        repository.remotes.push(RepositoryRemote::manual(
            "origin",
            format!("git@git.example.test:{}/{key}.git", project.to_lowercase()),
            true,
        ));
        repository
    };
    let mut plg = Project::new(ProjectKey::new("PLG").unwrap(), "PLG");
    plg.repositories = vec![
        repository("PLG", "cms", "CMS", Some("PLG/cms")),
        repository("PLG", "scripts", "SCRIPTS", None),
        repository("PLG", "www", "WWW", Some("PLG/www")),
    ];
    plg.default_ide = Some(IdeSettings {
        kind: IdeKind::PhpStorm,
        executable: Some(phpstorm.display().to_string()),
        args: Vec::new(),
    });
    let mut frg = Project::new(ProjectKey::new("FRG").unwrap(), "FRG");
    frg.repositories = vec![
        repository("FRG", "scripts", "SCRIPTS", Some("FRG/scripts")),
        repository("FRG", "www", "WWW", Some("FRG/www")),
    ];
    frg.repositories[1].ide = Some(IdeSettings {
        kind: IdeKind::VsCode,
        executable: Some(vscode.display().to_string()),
        args: vec!["--new-window".into()],
    });
    let mut shared = Project::new(ProjectKey::new("Shared").unwrap(), "Shared");
    shared.repositories = vec![repository("Shared", "cms", "CMS", Some("Shared/cms"))];
    // FRG's scripts: bound, then the folder is gone.
    std::fs::remove_dir_all(&folders["FRG/scripts"]).unwrap();
    let mut profile = Profile::new("Work");
    let (plg_id, frg_id, shared_id) = (plg.id, frg.id, shared.id);
    profile.projects = vec![plg, frg, shared];
    Scenario {
        profile,
        machine,
        plg: plg_id,
        frg: frg_id,
        shared: shared_id,
        folders,
        phpstorm,
        vscode,
    }
}

fn env(name: &str, edit: Option<&dyn Fn(&mut Value)>) -> (Env, Scenario) {
    let root = support::TempDir::new(&format!("{name}-root"));
    let scenario = scenario(root.path());
    let bundle = bundle(root.path());
    if let Some(edit) = edit {
        let path = bundle.join("manifest.json");
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        edit(&mut manifest);
        std::fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    }
    let env = Env::fixture(
        name,
        PROJECTS,
        &bundle,
        BundleClass::Default,
        Some((&scenario.profile, Some(scenario.plg))),
        Some(&scenario.machine),
    );
    // The scenario's folders live as long as the test.
    std::mem::forget(root);
    (env, scenario)
}

/// One press of an "Open repository" key. The broker allows `resource.open`
/// and `repository.open` a burst of 5, then 1 a second; a press refused as
/// throttled opened nothing and is pressed again.
async fn open(agent: &first_party::Agent, params: Value) -> Outcome {
    let deadline = std::time::Instant::now() + first_party::SETTLE;
    loop {
        let outcome = agent.invoke("open-repository", &params).await;
        if outcome.code.as_deref() != Some("throttled") || std::time::Instant::now() >= deadline {
            return outcome;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

fn ok(outcome: &Outcome, project: &str, repository: &str, ide: &str) {
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(outcome.data["projectKey"], project, "{outcome:?}");
    assert_eq!(outcome.data["repositoryKey"], repository, "{outcome:?}");
    assert_eq!(outcome.data["ide"], ide, "{outcome:?}");
    // The plugin learns no path.
    assert!(
        outcome
            .data
            .values()
            .all(|v| !v.contains('/') && !v.contains('\\')),
        "{outcome:?}"
    );
}

fn refused(outcome: &Outcome, code: &str) {
    assert!(!outcome.ok, "{outcome:?}");
    assert_eq!(outcome.code.as_deref(), Some(code), "{outcome:?}");
}

async fn active(agent: &first_party::Agent) -> Option<ProjectId> {
    match agent.ok(Request::GetActiveProject).await {
        Response::ActiveProject { project } => project.map(|p| p.id),
        other => panic!("unexpected {other:?}"),
    }
}

/// One press of a "next" or "previous" key. The broker allows 2 project
/// switches a second; a press refused as throttled switched nothing and is
/// pressed again.
async fn cycle(agent: &first_party::Agent, direction: &str) -> String {
    let deadline = std::time::Instant::now() + first_party::SETTLE;
    loop {
        let outcome = agent
            .invoke("cycle", &json!({"direction": direction}))
            .await;
        if outcome.code.as_deref() == Some("throttled") && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            continue;
        }
        assert!(outcome.ok, "{outcome:?}");
        return outcome.data["projectKey"].clone();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // One scenario, step by step, as the owner runs it.
async fn plg_frg_and_shared_open_their_own_repositories() {
    let (env, s) = env("projects-acceptance", None);
    let agent = env.start().await;
    agent.seeded().await;
    let consent = agent.enable().await;
    assert!(consent.iter().any(|k| k == "resources:open"), "{consent:?}");

    // PLG: www in PhpStorm (the project's default), PLG's folder.
    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "PLG",
        "www",
        "phpstorm",
    );
    let mut expected = vec![(
        s.phpstorm.display().to_string(),
        vec![s.folders["PLG/www"].display().to_string()],
    )];
    assert_eq!(env.launched(), expected);

    // Next: FRG, whose www has VS Code with its argument.
    assert_eq!(cycle(&agent, "next").await, "FRG");
    assert_eq!(active(&agent).await, Some(s.frg));
    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "FRG",
        "www",
        "vscode",
    );
    expected.push((
        s.vscode.display().to_string(),
        vec![
            "--new-window".into(),
            s.folders["FRG/www"].display().to_string(),
        ],
    ));
    assert_eq!(env.launched(), expected);

    // Next: Shared, which has no www; its cms (no IDE fields, as 0.17.0
    // stored it) opens with the system's handler.
    assert_eq!(cycle(&agent, "next").await, "Shared");
    let outcome = open(&agent, json!({"repository": "www"})).await;
    refused(&outcome, "repository-not-in-project");
    assert!(outcome.message.contains("Shared"), "{outcome:?}");
    ok(
        &open(&agent, json!({"repository": "cms"})).await,
        "Shared",
        "cms",
        "system",
    );
    let system = launch::plan(
        Os::current(),
        &OpenTarget::Path(s.folders["Shared/cms"].clone()),
    )
    .unwrap();
    expected.push((system.program, system.args));
    assert_eq!(env.launched(), expected);

    // Next wraps to PLG; previous goes back the other way.
    assert_eq!(cycle(&agent, "next").await, "PLG");
    assert_eq!(cycle(&agent, "previous").await, "Shared");
    assert_eq!(cycle(&agent, "previous").await, "FRG");
    assert_eq!(cycle(&agent, "previous").await, "PLG");
    assert_eq!(active(&agent).await, Some(s.plg));

    // A project named by id: FRG's www while PLG is active; never another
    // profile's project.
    ok(
        &open(
            &agent,
            json!({"repository": "www", "projectId": s.frg.to_string()}),
        )
        .await,
        "FRG",
        "www",
        "vscode",
    );
    refused(
        &open(
            &agent,
            json!({"repository": "www", "projectId": ProjectId::new().to_string()}),
        )
        .await,
        "project-not-in-profile",
    );
    // By id, in the project's own repositories only.
    let shared_cms = s.profile.projects[2].repositories[0].id.to_string();
    refused(
        &open(&agent, json!({"repositoryId": shared_cms})).await,
        "repository-not-in-project",
    );
    ok(
        &open(
            &agent,
            json!({"repositoryId": shared_cms, "projectId": s.shared.to_string()}),
        )
        .await,
        "Shared",
        "cms",
        "system",
    );
    // Not bound here, and bound to a folder that is gone.
    refused(
        &open(&agent, json!({"repository": "scripts"})).await,
        "repository-unbound",
    );
    refused(
        &open(
            &agent,
            json!({"repository": "scripts", "projectId": s.frg.to_string()}),
        )
        .await,
        "not-found",
    );
    // A folder inside the repository's, and nothing outside it.
    ok(
        &open(&agent, json!({"repository": "www", "path": "public"})).await,
        "PLG",
        "www",
        "phpstorm",
    );
    refused(
        &open(&agent, json!({"repository": "www", "path": "absent"})).await,
        "not-found",
    );
    assert_eq!(env.launched().len(), 6, "{:?}", env.launched());
    assert_eq!(
        env.launched().last().unwrap().1,
        [s.folders["PLG/www"].join("public").display().to_string()]
    );

    // The active project survives a restart of the agent.
    assert_eq!(cycle(&agent, "next").await, "FRG");
    drop(agent);
    let agent = env.start().await;
    agent.wait_state(PluginState::Enabled).await;
    assert_eq!(active(&agent).await, Some(s.frg));
    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "FRG",
        "www",
        "vscode",
    );

    // Off: project switching is unavailable, and every project stays.
    agent.disable().await;
    assert!(
        agent
            .request(Request::CycleProject {
                direction: CycleDirection::Next,
            })
            .await
            .is_err()
    );
    agent
        .ok(Request::UninstallPlugin {
            plugin: PROJECTS.id.into(),
            keep: PluginRetention::default(),
        })
        .await;
    drop(agent);
    let store = support::open_store(&env.paths, &env.key);
    let stored = store.load_profile(s.profile.id).unwrap().unwrap();
    assert_eq!(stored.projects, s.profile.projects);
    assert_eq!(store.active_project(s.profile.id).unwrap(), Some(s.frg));
    assert_eq!(
        store.load_machine_config().unwrap(),
        Some(s.machine.clone())
    );
    let _ = s.shared;
}

/// The fixture with `resources` but without `open`: `repository.open` is
/// refused, and nothing is launched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_without_resources_open_is_refused() {
    let without_open = |manifest: &mut Value| {
        let permissions = manifest["permissions"].as_array_mut().unwrap();
        let resources = permissions
            .iter_mut()
            .find(|p| p["kind"] == "resources")
            .unwrap();
        resources.as_object_mut().unwrap().remove("open");
        resources["paths"] = json!(true);
    };
    let (env, _) = env("projects-acceptance-no-open", Some(&without_open));
    let agent = env.start().await;
    agent.seeded().await;
    let consent = agent.enable().await;
    assert!(
        !consent.iter().any(|k| k == "resources:open"),
        "{consent:?}"
    );
    refused(
        &open(&agent, json!({"repository": "www"})).await,
        "not-permitted",
    );
    assert_eq!(env.launched(), Vec::new());
}

/// A manifest of `^1.12` that holds `resources:open`: `repository.open`
/// needs `^1.13`, so it is refused and nothing is launched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manifest_below_1_13_cannot_open_a_repository() {
    let at_1_12 = |manifest: &mut Value| {
        manifest["engines"]["pluginApi"] = json!("^1.12");
    };
    let (env, _) = env("projects-acceptance-1-12", Some(&at_1_12));
    let agent = env.start().await;
    agent.seeded().await;
    let consent = agent.enable().await;
    assert!(consent.iter().any(|k| k == "resources:open"), "{consent:?}");
    refused(
        &open(&agent, json!({"repository": "www"})).await,
        "not-permitted",
    );
    assert_eq!(env.launched(), Vec::new());
}

// ------------------------------------------- the released Projects 0.3.0

/// The scenario with the released Projects bundled as the release bundles
/// it (`migration` class).
fn released(name: &str) -> (Env, Scenario) {
    let root = support::TempDir::new(&format!("{name}-root"));
    let scenario = scenario(root.path());
    let env = Env::new(
        name,
        first_party::PROJECTS,
        BundleClass::Migration,
        Some((&scenario.profile, Some(scenario.plg))),
        Some(&scenario.machine),
    );
    // The scenario's folders live as long as the test.
    std::mem::forget(root);
    (env, scenario)
}

/// The plugin enabled with the user's consent to every permission it
/// declares (`resources:open` among them). Data that already uses projects
/// makes its migration eligible, which installs the bundled copy waiting
/// for that consent (never enabled without it); otherwise the user
/// installs it from the catalog.
async fn install_and_consent(agent: &first_party::Agent) {
    let released = support::official::locked_version(first_party::PROJECTS.id);
    match agent.summary().await {
        Some(summary) => {
            assert_ne!(summary.state, PluginState::Enabled, "not without consent");
            assert_eq!(summary.version, released);
        }
        None => match agent
            .ok(Request::InstallBundledPlugin {
                plugin: first_party::PROJECTS.id.into(),
            })
            .await
        {
            Response::Plugin { plugin } => assert_eq!(plugin.summary.version, released),
            other => panic!("unexpected {other:?}"),
        },
    }
    let consent = agent.enable().await;
    assert!(consent.iter().any(|k| k == "resources:open"), "{consent:?}");
}

/// One press of a key bound to the plugin's `next` or `previous`: the
/// project it switched to. A press refused as throttled (2 switches a
/// second) switched nothing and is pressed again.
async fn press(agent: &first_party::Agent, action: &str) -> String {
    let deadline = std::time::Instant::now() + first_party::SETTLE;
    loop {
        let outcome = agent.invoke(action, &json!({})).await;
        if outcome.code.as_deref() == Some("throttled") && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            continue;
        }
        assert!(outcome.ok, "{outcome:?}\n{}", agent.log());
        return outcome.data["projectKey"].clone();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_released_plugin_opens_plg_frg_and_shared() {
    let (env, s) = released("projects-acceptance-released");
    let agent = env.start().await;
    install_and_consent(&agent).await;

    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "PLG",
        "www",
        "phpstorm",
    );
    let mut expected = vec![(
        s.phpstorm.display().to_string(),
        vec![s.folders["PLG/www"].display().to_string()],
    )];
    assert_eq!(env.launched(), expected);

    assert_eq!(press(&agent, "next").await, "FRG");
    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "FRG",
        "www",
        "vscode",
    );
    expected.push((
        s.vscode.display().to_string(),
        vec![
            "--new-window".into(),
            s.folders["FRG/www"].display().to_string(),
        ],
    ));
    assert_eq!(env.launched(), expected);

    assert_eq!(press(&agent, "next").await, "Shared");
    let outcome = open(&agent, json!({"repository": "www"})).await;
    refused(&outcome, "repository-not-in-project");
    assert!(outcome.message.contains("Shared"), "{outcome:?}");
    assert_eq!(env.launched(), expected, "nothing opened");

    // Next wraps to PLG; previous goes back the other way.
    assert_eq!(press(&agent, "next").await, "PLG");
    assert_eq!(press(&agent, "previous").await, "Shared");
    assert_eq!(press(&agent, "previous").await, "FRG");
    assert_eq!(active(&agent).await, Some(s.frg));

    // The active project survives a restart of the agent.
    agent.stop().await;
    let agent = env.start().await;
    agent.wait_state(PluginState::Enabled).await;
    assert_eq!(active(&agent).await, Some(s.frg));
    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "FRG",
        "www",
        "vscode",
    );
    assert_eq!(env.launched().len(), 3);
    agent.stop().await;
}

const VARIABLES: [&str; 2] = [
    "plugins.deckpilot.projects.current.key",
    "plugins.deckpilot.projects.current.name",
];

fn resolved(statuses: &[deckpilot_core::variables::ReferenceStatus]) -> Vec<Option<String>> {
    use deckpilot_core::variables::{ReferenceStatus, VariableValue};
    statuses
        .iter()
        .map(|status| match status {
            ReferenceStatus::Resolved {
                value: VariableValue::String(text),
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn views(summary: &deckpilot_ipc::plugins::PluginSummary) -> Vec<String> {
    summary
        .navigation
        .iter()
        .map(|entry| entry.view.kind.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_released_plugin_s_view_and_variables_follow_its_state() {
    let (env, s) = released("projects-acceptance-released-off");
    let agent = env.start().await;
    install_and_consent(&agent).await;
    let profile = s.profile.id;

    // On: the Projects view is listed, the variables are the active
    // project's.
    let summary = agent.wait_state(PluginState::Enabled).await;
    assert_eq!(views(&summary), ["projects"]);
    let on = [Some("PLG".to_owned()), Some("PLG".to_owned())];
    assert_eq!(resolved(&agent.preview(profile, &VARIABLES).await), on);

    // Off: neither, and switching is unavailable.
    agent.disable().await;
    let summary = agent.summary().await.unwrap();
    assert_eq!(views(&summary), Vec::<String>::new(), "{summary:?}");
    assert_eq!(
        resolved(&agent.preview(profile, &VARIABLES).await),
        [None, None]
    );
    assert!(
        agent
            .request(Request::CycleProject {
                direction: CycleDirection::Next,
            })
            .await
            .is_err()
    );
    agent.stop().await;

    // Every project is kept while it is off.
    {
        let store = support::open_store(&env.paths, &env.key);
        let stored = store.load_profile(profile).unwrap().unwrap();
        assert_eq!(stored.projects, s.profile.projects);
        assert_eq!(store.active_project(profile).unwrap(), Some(s.plg));
    }

    // On again: the view and the variables are back, and it opens.
    let agent = env.start().await;
    agent.enable().await;
    let summary = agent.wait_state(PluginState::Enabled).await;
    assert_eq!(views(&summary), ["projects"]);
    assert_eq!(resolved(&agent.preview(profile, &VARIABLES).await), on);
    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "PLG",
        "www",
        "phpstorm",
    );
    agent.stop().await;
}

/// Projects 0.2.0, as v0.17.0 bundled it, from the contract of the bundled
/// 0.3.0: without `open-repository` and its error codes, `resources`
/// without `open`.
fn as_0_2_0(manifest: &mut Value) {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_from_0_2_0_keeps_projects_working() {
    let (env, s) = released("projects-acceptance-update");
    env.restage(BundleClass::Migration, &|_, manifest| as_0_2_0(manifest));
    let agent = env.start().await;
    if agent.summary().await.is_none() {
        agent
            .ok(Request::InstallBundledPlugin {
                plugin: first_party::PROJECTS.id.into(),
            })
            .await;
    }
    let consent = agent.enable().await;
    assert!(
        !consent.iter().any(|k| k == "resources:open"),
        "{consent:?}"
    );
    assert_eq!(agent.details().await.summary.version, "0.2.0");
    agent.stop().await;

    // The app update bundles 0.3.0.
    env.restage(BundleClass::Migration, &|_, _| {});
    let agent = env.start().await;
    let released = support::official::locked_version(first_party::PROJECTS.id);
    let deadline = std::time::Instant::now() + first_party::SETTLE;
    let details = loop {
        let details = agent.details().await;
        if details.summary.version == released {
            break details;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{details:?}\n{}",
            agent.log()
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(
        details.summary.state,
        PluginState::Enabled,
        "{}",
        agent.log()
    );
    let pending: Vec<&str> = details
        .permissions
        .iter()
        .filter(|p| p.status != deckpilot_ipc::plugins::PermissionStatus::Granted)
        .map(|p| p.key.as_str())
        .collect();
    assert_eq!(pending, ["resources:open"], "nothing new granted");
    assert!(
        details
            .permissions
            .iter()
            .filter(|p| p.key == "resources:open")
            .all(|p| p.status == deckpilot_ipc::plugins::PermissionStatus::NotGranted),
        "pending, not revoked: {:?}",
        details.permissions
    );

    // Once its project context is up again (the plugin's own variable
    // resolves), switching works; opening waits for the user.
    let deadline = std::time::Instant::now() + first_party::SETTLE;
    while resolved(&agent.preview(s.profile.id, &VARIABLES[..1]).await) != [Some("PLG".to_owned())]
    {
        assert!(std::time::Instant::now() < deadline, "{}", agent.log());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(press(&agent, "next").await, "FRG");
    refused(
        &open(&agent, json!({"repository": "www"})).await,
        "not-permitted",
    );
    assert_eq!(env.launched(), Vec::new(), "nothing opened");

    // Allowed: it opens.
    agent
        .ok(Request::GrantPluginPermissions {
            plugin: first_party::PROJECTS.id.into(),
            permissions: vec!["resources:open".into()],
        })
        .await;
    ok(
        &open(&agent, json!({"repository": "www"})).await,
        "FRG",
        "www",
        "vscode",
    );
    assert_eq!(
        env.launched(),
        [(
            s.vscode.display().to_string(),
            vec![
                "--new-window".to_owned(),
                s.folders["FRG/www"].display().to_string(),
            ],
        )]
    );
    agent.stop().await;
}
