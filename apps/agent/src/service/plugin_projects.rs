//! The agent's side of plugin API 1.9's project context (X6 in
//! `docs/marketplace/module-migration.md` §7: `project.current`,
//! `project.list`, `project.select`, `project.cycle`) and the profile read
//! (X9, `profile.read`).
//!
//! The broker allowed the call and the executor checked the run again
//! (`plugins/executor/project.rs`); the executor then asks the agent's
//! thread ([`AgentProjects`]), which answers from the runtime's active
//! profile and its [`ActiveProjectContext`](deckpilot_core::ActiveProjectContext):
//!
//! * Only the **active profile**: ids, keys and names of its projects, no
//!   bindings, no paths, never another profile's.
//! * Only while a **project context provider** is active
//!   ([`Agent::project_context_active`]): otherwise `projects-off`.
//! * `project.select` and `project.cycle` switch the active project as a
//!   request from the app does (persisted, keys redrawn), and the
//!   `projectChanged` event names the plugin. The lifecycle trigger
//!   `projectChanged` then fires as for every switch; a run it starts is
//!   not one the user started, so it cannot switch again (no loop).
//! * In a **workflow run** the executor asks [`ProjectCall::InRun`] with
//!   the run's project: `current` and `profile.read` answer that project,
//!   and `select` and `cycle` only say where the run goes, switching
//!   nothing. The executor keeps the target for the action, whose result
//!   carries it as the built-in project actions' `ContextEffect`; the
//!   engine applies it to the run's project, and the workflow's project
//!   scope decides at its end whether the active project follows
//!   (`docs/workflow-graphs.md`).
//! * `profile.read` answers the profile's name and the active project
//!   (`None` without one, and while no provider is active); the executor
//!   passes on only the granted scopes.
//! * `repository.open` (plugin API 1.13, [`ProjectCall::Repository`])
//!   finds the project (the one named, which must be the active
//!   profile's, else the run's or the active one) and the repository by
//!   its key or id **in that project only**, and answers what the
//!   executor needs to plan the launch: the folder of the repository's
//!   machine binding (`None`: unbound here), its effective IDE settings
//!   and working directory. The plugin receives none of it; the executor
//!   (`plugins/executor/repository.rs`) checks and launches.

use std::sync::mpsc::sync_channel;
use std::time::Duration;

use std::path::PathBuf;

use deckpilot_core::ide::IdeSettings;
use deckpilot_core::{CycleDirection, Project, ProjectId};
use tokio::sync::mpsc::UnboundedSender;
use tracing::info;

use super::{Agent, Command, SecurityState};

/// How long an executor waits for the agent's thread.
const ANSWER_WAIT: Duration = Duration::from_secs(2);

/// What a plugin asks of the project context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectCall {
    Current,
    List,
    Select {
        id: String,
    },
    Cycle {
        direction: CycleDirection,
        /// Past either end, start again at the other.
        wrap: bool,
    },
    /// `profile.read`: the profile's name and the active project.
    Profile,
    /// `repository.open` (plugin API 1.13): the repository `repository`
    /// of project `project_id` (of the active profile), else of the
    /// call's project (the active one, or the run's in
    /// [`ProjectCall::InRun`]).
    Repository {
        project_id: Option<String>,
        repository: RepositoryRef,
    },
    /// `call` in a workflow run whose project is `project` (its id;
    /// `None`: the run has none): answered for that project, and a
    /// `select` or `cycle` switches nothing, it says where the run goes.
    InRun {
        project: Option<String>,
        call: Box<ProjectCall>,
    },
}

/// How `repository.open` names a repository: by its key in the project
/// or by its stable id, in that project only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RepositoryRef {
    Key(String),
    Id(String),
}

/// What the executor needs to open a repository: who it is (which the
/// plugin receives) and where and with what it opens (which it never
/// does).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepositoryTarget {
    pub project: ProjectEntry,
    pub id: String,
    pub key: String,
    pub name: String,
    /// The path of the repository's machine binding; `None` when it is not
    /// bound on this computer.
    pub folder: Option<PathBuf>,
    /// The repository's IDE, else the project's default, else the
    /// system's handler.
    pub ide: IdeSettings,
    pub working_directory: Option<String>,
}

/// A project as plugins see it: no bindings, no paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectEntry {
    pub id: String,
    pub key: String,
    pub name: String,
}

impl From<&Project> for ProjectEntry {
    fn from(project: &Project) -> Self {
        Self {
            id: project.id.to_string(),
            key: project.key.to_string(),
            name: project.name.clone(),
        }
    }
}

/// The agent's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectAnswer {
    Current(Option<ProjectEntry>),
    List(Vec<ProjectEntry>),
    /// `select` or `cycle` made `to` the active project.
    Switched {
        from: Option<String>,
        to: ProjectEntry,
    },
    Profile {
        name: String,
        project: Option<ProjectEntry>,
    },
    /// `repository.open`'s repository, for the executor only.
    Repository(Box<RepositoryTarget>),
}

/// Why the agent refused: a stable reason code and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectRefusal {
    pub code: &'static str,
    pub message: String,
}

impl ProjectRefusal {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub(crate) type ProjectReply = Result<ProjectAnswer, ProjectRefusal>;

/// Whose project a call is about.
#[derive(Debug, Clone, Copy)]
enum Scope<'a> {
    /// The active project, which a switch changes.
    Active,
    /// A workflow run's (its id; `None`: the run has none), which a switch
    /// only plans.
    Run(Option<&'a str>),
}

/// The project context as the executors reach it.
pub(crate) trait ProjectHost: Send + Sync + std::fmt::Debug {
    /// Carries out `call` for `plugin` (already allowed by the broker and
    /// checked by the executor).
    fn call(&self, plugin: &str, call: ProjectCall) -> ProjectReply;
}

/// [`ProjectHost`] through the agent's command channel, answered on the
/// agent's thread. Called on a plugin's lane thread, never on the agent's.
#[derive(Debug, Clone)]
pub(crate) struct AgentProjects(UnboundedSender<Command>);

impl AgentProjects {
    pub fn new(commands: UnboundedSender<Command>) -> Self {
        Self(commands)
    }
}

impl ProjectHost for AgentProjects {
    fn call(&self, plugin: &str, call: ProjectCall) -> ProjectReply {
        let unavailable = || ProjectRefusal::new("unavailable", "the agent is not answering");
        let (reply, answer) = sync_channel(1);
        self.0
            .send(Command::PluginProject {
                plugin: plugin.to_owned(),
                call,
                reply,
            })
            .map_err(|_| unavailable())?;
        answer
            .recv_timeout(ANSWER_WAIT)
            .map_err(|_| unavailable())?
    }
}

impl Agent {
    /// A plugin's project operation or profile read, on the agent's
    /// thread.
    pub(super) fn plugin_project(&mut self, plugin: &str, call: ProjectCall) -> ProjectReply {
        match call {
            ProjectCall::InRun { project, call } => match *call {
                ProjectCall::InRun { .. } => Err(ProjectRefusal::new(
                    "unavailable",
                    "a run's call names one run",
                )),
                call => self.project_call(plugin, call, Scope::Run(project.as_deref())),
            },
            call => self.project_call(plugin, call, Scope::Active),
        }
    }

    /// `call` for the active project or for a workflow run's project,
    /// which a switch only plans.
    fn project_call(&mut self, plugin: &str, call: ProjectCall, scope: Scope<'_>) -> ProjectReply {
        if self.security != SecurityState::Unlocked {
            return Err(ProjectRefusal::new("locked", "DeckPilot is locked"));
        }
        let active = self.project_context_active();
        let profile = self
            .runtime
            .profile()
            .ok_or_else(|| ProjectRefusal::new("no-active-profile", "no profile is active"))?;
        let current = match scope {
            // Never another profile's: an id the active profile does not
            // have is no project.
            Scope::Run(project) => {
                project.and_then(|id| profile.projects.iter().find(|p| p.id.to_string() == id))
            }
            Scope::Active => self
                .runtime
                .active_project_id()
                .and_then(|id| profile.project(id)),
        };
        if call == ProjectCall::Profile {
            return Ok(ProjectAnswer::Profile {
                name: profile.name.clone(),
                project: current.filter(|_| active).map(ProjectEntry::from),
            });
        }
        if let ProjectCall::Repository {
            project_id,
            repository,
        } = &call
        {
            return self.repository_call(active, project_id.as_deref(), repository, current);
        }
        if !active {
            return Err(ProjectRefusal::new(
                "projects-off",
                "no project context is available: the Projects feature is off",
            ));
        }
        let target = match call {
            ProjectCall::Current => {
                return Ok(ProjectAnswer::Current(current.map(ProjectEntry::from)));
            }
            ProjectCall::List => {
                return Ok(ProjectAnswer::List(
                    profile.projects.iter().map(ProjectEntry::from).collect(),
                ));
            }
            ProjectCall::Profile | ProjectCall::Repository { .. } => {
                unreachable!("answered above")
            }
            ProjectCall::InRun { .. } => {
                return Err(ProjectRefusal::new(
                    "unavailable",
                    "a run's call names one run",
                ));
            }
            ProjectCall::Select { id } => profile
                .projects
                .iter()
                .find(|p| p.id.to_string() == id)
                .map(|p| p.id)
                .ok_or_else(|| {
                    ProjectRefusal::new("not-found", "the active profile has no such project")
                })?,
            ProjectCall::Cycle { direction, wrap } => deckpilot_core::ProjectSwitcher::step(
                &profile.projects,
                current.map(|p| p.id),
                direction,
                wrap,
            )
            .map_err(|e| ProjectRefusal::new(e.code(), e.to_string()))?,
        };
        if let Scope::Run(_) = scope {
            // The run's switch, which the action's result carries: the
            // active project stays as it is.
            let from = current.map(|p| p.id.to_string());
            let to = profile
                .project(target)
                .map(ProjectEntry::from)
                .ok_or_else(|| ProjectRefusal::new("not-found", "the project is gone"))?;
            info!(plugin, from = ?from, to = %to.id, "a plugin selected the run's project");
            return Ok(ProjectAnswer::Switched { from, to });
        }
        self.switch_project_for(plugin, target)
    }

    /// `repository.open`'s lookup: the project named (of the active
    /// profile), else `current`, and the repository in it.
    fn repository_call(
        &self,
        active: bool,
        project_id: Option<&str>,
        repository: &RepositoryRef,
        current: Option<&Project>,
    ) -> ProjectReply {
        if !active {
            return Err(ProjectRefusal::new(
                "no-active-project",
                "no project is active: the Projects feature is off",
            ));
        }
        let profile = self
            .runtime
            .profile()
            .ok_or_else(|| ProjectRefusal::new("no-active-profile", "no profile is active"))?;
        let project = match project_id {
            Some(id) => profile
                .projects
                .iter()
                .find(|p| p.id.to_string().eq_ignore_ascii_case(id))
                .ok_or_else(|| {
                    ProjectRefusal::new(
                        "project-not-in-profile",
                        "the project is not one of the active profile's",
                    )
                })?,
            None => current
                .ok_or_else(|| ProjectRefusal::new("no-active-project", "no project is active"))?,
        };
        repository_target(project, repository, self.runtime.machine())
            .map(|target| ProjectAnswer::Repository(Box::new(target)))
    }

    /// Makes `target` (a project of the active profile) the active project
    /// for `plugin`, as a request from the app would.
    fn switch_project_for(&mut self, plugin: &str, target: ProjectId) -> ProjectReply {
        let from = self.runtime.active_project_id();
        self.runtime
            .select_project(target)
            .map_err(|e| ProjectRefusal::new("not-found", e.to_string()))?;
        self.context_watch.changed_by(plugin);
        self.after_change();
        let to = self
            .runtime
            .profile()
            .and_then(|profile| profile.project(target))
            .map(ProjectEntry::from)
            .ok_or_else(|| ProjectRefusal::new("not-found", "the project is gone"))?;
        info!(plugin, from = ?from, to = %to.id, "a plugin switched the active project");
        Ok(ProjectAnswer::Switched {
            from: from.map(|id| id.to_string()),
            to,
        })
    }
}

/// Repository `by` of `project` (never of another project) with its folder
/// on this computer and its effective IDE.
fn repository_target(
    project: &Project,
    by: &RepositoryRef,
    machine: &deckpilot_core::MachineConfig,
) -> Result<RepositoryTarget, ProjectRefusal> {
    let repositories = project.effective_repositories();
    let found = repositories.iter().find(|r| match by {
        RepositoryRef::Key(key) => r.key.as_str() == key,
        RepositoryRef::Id(id) => r.id.to_string().eq_ignore_ascii_case(id),
    });
    let Some(repository) = found else {
        let named = match by {
            RepositoryRef::Key(key) => format!("`{key}`"),
            RepositoryRef::Id(_) => "with this id".to_owned(),
        };
        return Err(ProjectRefusal::new(
            "repository-not-in-project",
            format!("{} has no repository {named}", project.name),
        ));
    };
    let folder = match machine.binding(&repository.resource) {
        None => None,
        Some(binding) if binding.kind == deckpilot_core::ResourceKind::Directory => {
            Some(PathBuf::from(&binding.value))
        }
        Some(_) => {
            return Err(ProjectRefusal::new(
                "invalid-path",
                format!(
                    "the repository `{}` is not bound to a folder",
                    repository.key
                ),
            ));
        }
    };
    Ok(RepositoryTarget {
        project: ProjectEntry::from(project),
        id: repository.id.to_string(),
        key: repository.key.as_str().to_owned(),
        name: repository.name.clone(),
        folder,
        ide: project.effective_ide(repository),
        working_directory: repository.working_directory.clone(),
    })
}

#[cfg(test)]
mod tests {
    use deckpilot_core::ide::IdeKind;
    use deckpilot_core::{
        MachineConfig, MachineResourceBinding, Os, ProjectKey, Repository, RepositoryId,
        RepositoryKey, ResourceKey, ResourceKind,
    };

    use super::*;

    fn repository(project: &str, key: &str) -> Repository {
        Repository {
            id: RepositoryId::new(),
            key: RepositoryKey::new(key).unwrap(),
            name: key.to_uppercase(),
            resource: ResourceKey::new(format!("{project}.{key}")).unwrap(),
            description: None,
            remotes: Vec::new(),
            ide: None,
            working_directory: None,
            commands: Vec::new(),
        }
    }

    /// A repository is found by its key or id in its project only; its
    /// folder is its binding's, and its IDE the repository's, else the
    /// project's default, else the system's handler.
    #[test]
    fn a_repository_is_found_in_its_own_project_only() {
        let mut plg = Project::new(ProjectKey::new("PLG").unwrap(), "PLG");
        plg.repositories = vec![repository("plg", "cms"), repository("plg", "www")];
        plg.default_ide = Some(IdeSettings::new(IdeKind::PhpStorm));
        let mut shared = Project::new(ProjectKey::new("Shared").unwrap(), "Shared");
        shared.repositories = vec![repository("shared", "cms")];
        shared.repositories[0].ide = Some(IdeSettings::new(IdeKind::VsCode));
        shared.repositories[0].working_directory = Some("web".into());
        let mut machine = MachineConfig::new(Os::current());
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("plg.www").unwrap(),
            kind: ResourceKind::Directory,
            value: "/work/PLG/www".into(),
        });
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("shared.cms").unwrap(),
            kind: ResourceKind::Application,
            value: "/Applications/Editor.app".into(),
        });

        let www = repository_target(&plg, &RepositoryRef::Key("www".into()), &machine).unwrap();
        assert_eq!(www.project.key, "PLG");
        assert_eq!(www.key, "www");
        assert_eq!(www.folder, Some(PathBuf::from("/work/PLG/www")));
        assert_eq!(www.ide.kind, IdeKind::PhpStorm);
        let by_id =
            repository_target(&plg, &RepositoryRef::Id(www.id.to_uppercase()), &machine).unwrap();
        assert_eq!(by_id.key, "www");
        // Unbound here.
        let cms = repository_target(&plg, &RepositoryRef::Key("cms".into()), &machine).unwrap();
        assert_eq!(cms.folder, None);
        // Shared has no www, and PLG's ids are not Shared's.
        let missing =
            repository_target(&shared, &RepositoryRef::Key("www".into()), &machine).unwrap_err();
        assert_eq!(missing.code, "repository-not-in-project");
        assert!(missing.message.contains("Shared"), "{}", missing.message);
        let other =
            repository_target(&shared, &RepositoryRef::Id(www.id.clone()), &machine).unwrap_err();
        assert_eq!(other.code, "repository-not-in-project");
        // Bound to something that is not a folder.
        let file =
            repository_target(&shared, &RepositoryRef::Key("cms".into()), &machine).unwrap_err();
        assert_eq!(file.code, "invalid-path");
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("shared.cms").unwrap(),
            kind: ResourceKind::Directory,
            value: "/work/Shared/cms".into(),
        });
        let cms = repository_target(&shared, &RepositoryRef::Key("cms".into()), &machine).unwrap();
        assert_eq!(cms.ide.kind, IdeKind::VsCode);
        assert_eq!(cms.working_directory.as_deref(), Some("web"));
    }
}
