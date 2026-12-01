//! Plugin API 1.12 in the host (`docs/variables.md` §2.8,
//! `docs/compatibility.md` "Plugin API 1.12") with Projects 0.2.0 exactly as
//! reviewed (`crates/deckpilot-plugin-registry/publisher/reviewed/
//! deckpilot.projects-0.2.0/`: its manifest and locales, which declare the
//! typed repository variables `current.repositories` and
//! `current.repository` with the host sources `host:project.repositories`
//! and `host:project.repository`) over the released 0.1.1 module (0.2.0
//! changes no code), through the real agent and the real sandboxed host.
//!
//! The agent provides plugin API 1.12; the refusal by an agent of 1.11 is
//! run with the test-only `DECKPILOT_TEST_PLUGIN_API` (feature
//! `test-hooks`):
//!
//! * `the_repository_variables_resolve_through_the_plugin_at_1_12`: the
//!   plugin installs and enables; its typed variables and their legacy
//!   spellings (`projects.current.repositories`, `….repository`) resolve
//!   member by member for the context's project, the default repository by
//!   decision OD-3; a folder reaches the app's preview but never a key
//!   title; a whole map previews as `structured`, never as text;
//! * `an_agent_of_1_11_refuses_the_reviewed_0_2_0`: at 1.11 the same copy
//!   is not seeded (`^1.12` is incompatible) and the legacy
//!   spellings resolve as unavailable, as the documentation says.
#![cfg(feature = "plugins")]

#[path = "support/first_party.rs"]
mod first_party;
mod support;

use deckpilot_core::variables::{ReferenceStatus, ResolutionContext, VariableValue};
use deckpilot_core::{
    MachineConfig, MachineResourceBinding, Os, Profile, Project, ProjectId, ProjectKey, Repository,
    RepositoryId, RepositoryKey, ResourceKey, ResourceKind,
};
use deckpilot_ipc::plugins::PluginState;
use deckpilot_ipc::{Request, Response};
use deckpilot_plugin_bundled::BundleClass;
use first_party::{Env, PROJECTS};

/// The reviewed files of Projects 0.2.0.
fn reviewed() -> std::path::PathBuf {
    first_party::repo()
        .join("crates/deckpilot-plugin-registry/publisher/reviewed/deckpilot.projects-0.2.0")
}

struct Fixture {
    env: Env,
    profile: Profile,
    folder: String,
}

/// A profile whose project `SHOP` has the repositories `cms` (bound to a
/// folder on this computer, the default) and `api` (unbound).
fn fixture(name: &str, api: Option<&str>) -> Fixture {
    let mut profile = Profile::new("Work");
    let mut shop = Project::new(ProjectKey::new("SHOP").unwrap(), "Shop");
    let repository = |key: &str, name: &str| Repository {
        id: RepositoryId::new(),
        key: RepositoryKey::new(key).unwrap(),
        name: name.into(),
        resource: ResourceKey::new(format!("shop.{key}")).unwrap(),
        description: None,
        remotes: Vec::new(),
    };
    shop.repositories = vec![repository("cms", "Content"), repository("api", "API")];
    shop.default_repository = Some(shop.repositories[0].id);
    profile.projects.push(shop);
    let project: ProjectId = profile.projects[0].id;
    let mut machine = MachineConfig::new(Os::current());
    let folder = std::env::temp_dir().to_string_lossy().into_owned();
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("shop.cms").unwrap(),
        kind: ResourceKind::Directory,
        value: folder.clone(),
    });
    let mut env = Env::new(
        name,
        PROJECTS,
        BundleClass::Default,
        Some((&profile, Some(project))),
        Some(&machine),
    );
    env.overlays.push((PROJECTS.id, reviewed()));
    env.restage(BundleClass::Default, &|_, _| {});
    if let Some(level) = api {
        env.extra_env
            .push(("DECKPILOT_TEST_PLUGIN_API".into(), level.into()));
    }
    Fixture {
        env,
        profile,
        folder,
    }
}

fn text(status: &ReferenceStatus) -> Option<String> {
    match status {
        ReferenceStatus::Resolved {
            value: VariableValue::String(text),
            ..
        } => Some(text.clone()),
        ReferenceStatus::Resolved {
            value: VariableValue::Boolean(flag),
            ..
        } => Some(flag.to_string()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_repository_variables_resolve_through_the_plugin_at_1_12() {
    let f = fixture("plugins-projects-repositories", None);
    let agent = f.env.start().await;
    let summary = agent.seeded().await;
    assert_eq!(summary.version, "0.2.0", "{}", agent.log());
    agent.enable().await;
    assert_eq!(agent.summary().await.unwrap().state, PluginState::Enabled);

    let references = [
        "plugins.deckpilot.projects.current.repository.name",
        "plugins.deckpilot.projects.current.repository.key",
        "plugins.deckpilot.projects.current.repositories.api.name",
        "projects.current.repository.name",
        "projects.current.repositories.cms.path",
        "projects.current.repositories.cms.exists",
        "projects.current.repositories.cms.isDefault",
        "projects.current.repositories.api.path",
        "projects.current.repositories.web.name",
        "projects.current.repositories",
    ];
    let statuses = agent.preview(f.profile.id, &references).await;
    let shown: Vec<Option<String>> = statuses.iter().map(text).collect();
    assert_eq!(
        shown[..7],
        [
            Some("Content".to_owned()),
            Some("cms".to_owned()),
            Some("API".to_owned()),
            Some("Content".to_owned()),
            Some(f.folder.clone()),
            Some("true".to_owned()),
            Some("true".to_owned()),
        ],
        "{statuses:#?}\n{}",
        agent.log()
    );
    // `api` is not bound on this computer: no folder.
    assert!(
        matches!(statuses[7], ReferenceStatus::Missing { .. }),
        "{:?}",
        statuses[7]
    );
    // A key the project does not have.
    assert!(
        matches!(
            &statuses[8],
            ReferenceStatus::Missing { reason } if format!("{reason:?}").contains("RepositoryNotInProject")
        ),
        "{:?}",
        statuses[8]
    );
    // The whole map: a summary, never its members.
    assert!(
        matches!(statuses[9], ReferenceStatus::Structured { entries: 2, .. }),
        "{:?}",
        statuses[9]
    );

    // A key title never shows a folder, and never a whole value.
    let path = "{{ projects.current.repositories.cms.path }}";
    let name = "{{ projects.current.repository.name }}";
    let Response::DisplayTemplates { texts } = agent
        .ok(Request::ResolveDisplayTemplates {
            context: Box::new(ResolutionContext::preview(f.profile.id)),
            templates: vec![path.into(), name.into()],
        })
        .await
    else {
        panic!("display templates expected");
    };
    // Searched in the texts themselves and in the JSON with the folder
    // encoded as JSON (on Windows its backslashes are escaped there).
    let json = serde_json::to_string(&texts).unwrap();
    let encoded = serde_json::to_string(&f.folder).unwrap();
    let encoded = encoded.trim_matches('"');
    assert!(
        !json.contains(encoded) && texts.iter().all(|t| !t.display.text.contains(&f.folder)),
        "a folder reached a key title: {json}"
    );
    let by = |template: &str| {
        texts
            .iter()
            .find(|t| t.template == template)
            .unwrap()
            .display
            .clone()
    };
    assert!(!by(path).unresolved.is_empty(), "{:?}", by(path));
    assert_eq!(by(name).text, "Content");
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_of_1_11_refuses_the_reviewed_0_2_0() {
    let f = fixture("plugins-projects-repositories-1-11", Some("1.11"));
    let agent = f.env.start().await;
    // Seeding refused it: nothing installed.
    let deadline = std::time::Instant::now() + first_party::SETTLE;
    while !agent
        .log()
        .contains("needs plugin API ^1.12; this DeckPilot provides 1.11")
    {
        assert!(std::time::Instant::now() < deadline, "{}", agent.log());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let Response::Plugins { plugins } = agent.ok(Request::ListPlugins).await else {
        panic!("plugins expected");
    };
    assert!(
        !plugins.iter().any(|p| p.id == PROJECTS.id),
        "{plugins:?}\n{}",
        agent.log()
    );
    let statuses = agent
        .preview(f.profile.id, &["projects.current.repository.name"])
        .await;
    // Unavailable with the plugin, as `docs/variables.md` §2.8 says.
    assert!(
        matches!(&statuses[0], ReferenceStatus::Unavailable { owner } if owner == "projects"),
        "{:?}",
        statuses[0]
    );
    agent.stop().await;
}
