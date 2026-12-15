use deckpilot_core::script::Script;
use deckpilot_core::script_grants::ScriptGrants;
use deckpilot_core::{
    MachineConfig, MachineResourceBinding, Os, Profile, Project, ProjectKey, Repository,
    RepositoryId, RepositoryKey, RepositoryRemote, ResourceKey, ResourceKind,
};
use deckpilot_plugin_abi::scripts::codes;
use deckpilot_storage::{ConfigStore, SqliteStore};

use deckpilot_core::script::source_sha256;

use super::{AgentScripts, captured_project_of, grants_in, load_of, run_project_of, view_in};
use crate::plugins::script_host::ScriptHost;

fn store() -> (SqliteStore, Profile) {
    let store = SqliteStore::open_in_memory().unwrap();
    let profile = Profile::new("Work");
    store.save_profile(&profile).unwrap();
    (store, profile)
}

#[test]
fn only_a_trusted_script_of_the_profile_loads_and_gets_grants() {
    let (store, profile) = store();
    let script = store
        .create_script(profile.id, &Script::new("Deploy", "deckpilot.log(1)"))
        .unwrap();
    let granted = ScriptGrants {
        projects_read: true,
        ..ScriptGrants::default()
    };
    store
        .set_script_grants(profile.id, script.id, &granted)
        .unwrap();
    let id = script.id.to_string();
    let loaded = load_of(view_in(&store, profile.id, &id)).unwrap();
    assert_eq!(loaded.source, "deckpilot.log(1)");
    assert_eq!(loaded.settings.timeout_ms, 60_000);
    assert_eq!(loaded.settings.memory_mib, 64);
    let hash = source_sha256("deckpilot.log(1)");
    assert_eq!(
        grants_in(&store, profile.id, &id, &hash),
        Some(granted.clone())
    );
    // Grants are the loaded source's only: another source gets none.
    assert_eq!(
        grants_in(&store, profile.id, &id, &source_sha256("x")),
        None
    );
    // Imported over: it must not run and gets nothing.
    store.put_untrusted_script(profile.id, &script).unwrap();
    let refused = load_of(view_in(&store, profile.id, &id)).unwrap_err();
    assert_eq!(refused.code, codes::SCRIPT_NEEDS_REVIEW);
    assert_eq!(grants_in(&store, profile.id, &id, &hash), None);
    // Another profile's, an unknown id and a malformed one are missing.
    let other = Profile::new("Other");
    store.save_profile(&other).unwrap();
    for (profile, id) in [
        (other.id, id.as_str()),
        (profile.id, &deckpilot_core::ScriptId::new().to_string()),
        (profile.id, "../x"),
    ] {
        let refused = load_of(view_in(&store, profile, id)).unwrap_err();
        assert_eq!(refused.code, codes::SCRIPT_MISSING, "{id}");
        assert_eq!(grants_in(&store, profile, id, &hash), None);
    }
}

#[test]
fn a_repository_has_its_folder_here_and_all_its_remotes_with_their_ids() {
    let folder = tempfile::tempdir().unwrap();
    let mut project = Project::new(ProjectKey::new("SHOP").unwrap(), "Shop");
    let remote = |name: &str, primary: bool| RepositoryRemote {
        name: name.into(),
        primary,
        connection_id: primary.then(|| "conn-1".to_owned()),
        remote_repository_id: Some(format!("gh:{name}")),
        remote_url: Some(format!("https://example.com/{name}.git")),
        default_branch: Some("main".into()),
    };
    let repository = |key: &str, resource: &str| Repository {
        id: RepositoryId::new(),
        key: RepositoryKey::new(key).unwrap(),
        name: key.to_uppercase(),
        resource: ResourceKey::new(resource).unwrap(),
        description: None,
        remotes: vec![remote("origin", true), remote("upstream", false)],
        ide: None,
        working_directory: None,
        commands: Vec::new(),
    };
    project.repositories = vec![
        repository("web", "shop.web"),
        repository("api", "shop.api"),
        repository("ops", "shop.ops"),
    ];
    let mut machine = MachineConfig::new(Os::current());
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("shop.web").unwrap(),
        kind: ResourceKind::Directory,
        value: folder.path().display().to_string(),
    });
    // A missing folder is not a repository's folder, nor is a file.
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("shop.api").unwrap(),
        kind: ResourceKind::Directory,
        value: folder.path().join("missing").display().to_string(),
    });
    std::fs::write(folder.path().join("a-file"), b"x").unwrap();
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("shop.ops").unwrap(),
        kind: ResourceKind::Directory,
        value: folder.path().join("a-file").display().to_string(),
    });
    let run = run_project_of(&project, &machine);
    assert_eq!(run.key, "SHOP");
    let web = &run.repositories[0];
    assert_eq!(
        web.folder.as_deref(),
        Some(
            crate::plugins::script_host::canonical(folder.path())
                .unwrap()
                .as_path()
        )
    );
    assert_eq!(run.repositories[1].folder, None);
    assert_eq!(run.repositories[2].folder, None);
    // K4: every remote, with the connection and the provider's id.
    assert_eq!(web.remotes.len(), 2);
    assert_eq!(web.remotes[0].connection_id.as_deref(), Some("conn-1"));
    assert_eq!(
        web.remotes[0].remote_repository_id.as_deref(),
        Some("gh:origin")
    );
    assert!(web.remotes[0].primary);
    assert_eq!(web.remotes[1].connection_id, None);
    assert_eq!(
        web.remote.as_ref().and_then(|r| r.url.as_deref()),
        Some("https://example.com/origin.git")
    );
}

/// A lane thread's question nobody answers (the agent is gone or busy past
/// the wait): no grants, and the load and the projects are refused.
#[test]
fn an_unanswered_question_fails_closed() {
    let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
    let host = AgentScripts::new(commands);
    // Nobody receives: every question goes unanswered.
    drop(receiver);
    assert_eq!(host.grants("s", "h"), None);
    assert_eq!(host.load("s").unwrap_err().code, codes::UNAVAILABLE);
    assert_eq!(host.projects().unwrap_err().code, codes::UNAVAILABLE);
    assert_eq!(host.project(None).unwrap_err().code, codes::UNAVAILABLE);
}

/// #708 (decision OD-5): a workflow run's project is the one the run holds,
/// with the repositories and folders it captured, whatever changed since;
/// a run without a capture (snapshot 1) sees today's.
#[test]
fn a_run_s_project_comes_from_what_the_run_captured() {
    let folders = tempfile::tempdir().unwrap();
    for dir in ["frg-cms", "frg-moved", "plg-cms"] {
        std::fs::create_dir(folders.path().join(dir)).unwrap();
    }
    let bind = |machine: &mut MachineConfig, key: &str, dir: &str| {
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new(key).unwrap(),
            kind: ResourceKind::Directory,
            value: folders.path().join(dir).display().to_string(),
        });
    };
    let mut profile = Profile::new("Work");
    for code in ["FRG", "PLG"] {
        let mut project = Project::new(ProjectKey::new(code).unwrap(), code);
        project.repositories.push(Repository {
            id: RepositoryId::new(),
            key: RepositoryKey::new("cms").unwrap(),
            name: "CMS".into(),
            resource: ResourceKey::new(format!("{}.cms", code.to_lowercase())).unwrap(),
            description: None,
            remotes: Vec::new(),
            ide: None,
            working_directory: None,
            commands: Vec::new(),
        });
        profile.projects.push(project);
    }
    let frg = profile.projects[0].id.to_string();
    let mut machine = MachineConfig::new(Os::current());
    bind(&mut machine, "frg.cms", "frg-cms");
    bind(&mut machine, "plg.cms", "plg-cms");
    let captured = deckpilot_core::graph::CapturedContext::capture(&profile, &machine, 0);
    // Since the run started: FRG's folder moved, its repository renamed.
    bind(&mut machine, "frg.cms", "frg-moved");
    let mut today = profile.clone();
    today.projects[0].repositories[0].name = "Renamed".into();
    let folder = |dir: &str| {
        Some(crate::plugins::script_host::canonical(&folders.path().join(dir)).unwrap())
    };

    let held = captured_project_of(&today, Some(&captured), &machine, &frg).unwrap();
    assert_eq!(held.key, "FRG");
    assert_eq!(held.repositories[0].name, "CMS");
    assert_eq!(held.repositories[0].folder, folder("frg-cms"));
    // Without a capture: today's.
    let now = captured_project_of(&today, None, &machine, &frg).unwrap();
    assert_eq!(now.repositories[0].name, "Renamed");
    assert_eq!(now.repositories[0].folder, folder("frg-moved"));
    // A project the run's profile does not have is none.
    assert_eq!(
        captured_project_of(&today, Some(&captured), &machine, "unknown"),
        None
    );
}
