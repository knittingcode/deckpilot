//! `repository.open` of plugin API 1.13: opens a repository of a project
//! in the IDE the user chose for it.
//!
//! The broker allowed the call (`resources:open` of a manifest of `^1.13`
//! or later, a run the user started, the rate of `resource.open`). The
//! executor checks the run again, then asks the agent's thread
//! (`service/plugin_projects.rs`, [`ProjectCall::Repository`]) for the
//! project and the repository:
//!
//! * the project is the request's `projectId`, which must be a project of
//!   the active profile (`project-not-in-profile`), else the run's project
//!   in a workflow run, else the active one (`no-active-project` without
//!   one, and while the Projects feature is off);
//! * the repository is found by its key or its id **in that project
//!   only** (`repository-not-in-project`), never in another project of
//!   the profile, even one with a repository of the same key.
//!
//! The folder is the repository's machine binding (`repository-unbound`
//! when it has none here, `not-found` when it does not exist), the IDE the
//! repository's, else the project's default, else the system's handler
//! for folders, and the folder opened the request's `path` or else the
//! repository's working directory inside it, which must exist and, by
//! where links lead, stay inside the folder (`invalid-path`). The core
//! plans the launch ([`deckpilot_core::ide::plan`]): a program and an
//! argument array, never a shell; `ide-not-found` when the IDE is not
//! installed where DeckPilot looks, or the executable that was set does
//! not exist (also when it cannot be started; any other launch failure is
//! `open-failed`, its details in the agent's log only). The launch goes
//! through the same launcher as
//! `resource.open` (and the same test hook), and counts against its 5 per
//! invocation.
//!
//! The plugin receives the project's and the repository's ids, keys and
//! names and the IDE's kind: never the folder, the program or the
//! arguments. Refusals start with their code (`code: message`). Every call
//! is audited ([`super::PrivilegedRecord`]): the project's and the
//! repository's keys, the IDE's kind and the outcome, never a path.

use std::time::Instant;

use deckpilot_core::ide::{self, IdeEnvironment};
use deckpilot_plugin_abi::privileged::{IdeKind, RepositoryOpen, RepositoryOpened};
use deckpilot_plugin_abi::{CallErrorCode, CallResult};
use deckpilot_plugin_broker::{DenyReason, PluginId};

use super::open::{Refused, canonical};
use super::{Executor, PrivilegedRecord};
use crate::service::plugin_projects::{
    ProjectAnswer, ProjectCall, ProjectRefusal, RepositoryRef, RepositoryTarget,
};

/// The ABI code of a refusal's reason code.
fn call_code(code: &str) -> CallErrorCode {
    match code {
        "not-permitted" => CallErrorCode::NotPermitted,
        "no-active-project"
        | "project-not-in-profile"
        | "repository-not-in-project"
        | "repository-unbound"
        | "not-found"
        | "invalid-path"
        | "ide-not-found"
        | "open-failed" => CallErrorCode::Failed,
        _ => CallErrorCode::Unavailable,
    }
}

fn refused(refusal: ProjectRefusal) -> Refused {
    Refused::new(refusal.code, call_code(refusal.code), refusal.message)
}

fn ide_kind(kind: &ide::IdeKind) -> IdeKind {
    // A kind this build does not know opens like the system's handler.
    if kind.opens_like_system() {
        return IdeKind::System;
    }
    match kind {
        ide::IdeKind::PhpStorm => IdeKind::Phpstorm,
        ide::IdeKind::VsCode => IdeKind::Vscode,
        ide::IdeKind::System | ide::IdeKind::Unknown(_) => IdeKind::System,
    }
}

impl Executor {
    /// `repository.open`, which the broker allowed.
    pub(super) fn open_repository(
        &self,
        plugin: &PluginId,
        request: &RepositoryOpen,
    ) -> CallResult {
        let started = Instant::now();
        let mut details = Vec::new();
        let outcome = self.try_open_repository(plugin, request, &mut details);
        self.audit_privileged(&PrivilegedRecord {
            plugin: plugin.to_string(),
            op: "repository.open",
            grant: "resources:open",
            outcome: outcome.as_ref().err().map(|r| r.code),
            elapsed: started.elapsed(),
            details,
        });
        match outcome {
            Ok(opened) => serde_json::to_value(opened).map_or_else(
                |e| CallResult::error(CallErrorCode::Failed, e.to_string()),
                CallResult::Ok,
            ),
            Err(refusal) => refusal.result(),
        }
    }

    fn try_open_repository(
        &self,
        plugin: &PluginId,
        request: &RepositoryOpen,
        details: &mut Vec<(&'static str, String)>,
    ) -> Result<RepositoryOpened, Refused> {
        // The broker refuses it already; checked again, as `resource.open`.
        if !self.run.is_user_initiated() {
            return Err(Refused::new(
                "not-permitted",
                CallErrorCode::NotPermitted,
                DenyReason::PrivilegedNotUserInitiated.to_string(),
            ));
        }
        let repository = match (&request.repository, &request.repository_id) {
            (Some(key), None) => RepositoryRef::Key(key.clone()),
            (None, Some(id)) => RepositoryRef::Id(id.clone()),
            _ => {
                return Err(Refused::new(
                    "bad-request",
                    CallErrorCode::BadRequest,
                    "name the repository by exactly one of its key and its id",
                ));
            }
        };
        let call = ProjectCall::Repository {
            project_id: request.project_id.clone(),
            repository,
        };
        // In a workflow run: the run's project, not the active one.
        let call = match self.in_run() {
            Some((_, project)) if request.project_id.is_none() => ProjectCall::InRun {
                project,
                call: Box::new(call),
            },
            _ => call,
        };
        let Some(host) = &self.projects else {
            return Err(Refused::new(
                "unavailable",
                CallErrorCode::Unavailable,
                "the project context is not available in this agent",
            ));
        };
        let target = match host.call(plugin.as_str(), call).map_err(refused)? {
            ProjectAnswer::Repository(target) => *target,
            _ => {
                return Err(Refused::new(
                    "unavailable",
                    CallErrorCode::Unavailable,
                    "the agent answered something else",
                ));
            }
        };
        details.push(("project", target.project.key.clone()));
        details.push(("repository", target.key.clone()));
        details.push(("ide", target.ide.kind.as_str().to_owned()));
        if request.path.is_some() {
            details.push(("path", "relative".into()));
        }
        let working_directory = request
            .path
            .as_deref()
            .or(target.working_directory.as_deref());
        inside(&target, working_directory)?;
        let mut environment = IdeEnvironment::current();
        environment.os = self.open_os();
        let plan = ide::plan(
            &target.ide,
            target.folder.as_deref(),
            working_directory,
            &environment,
        )
        .map_err(|e| {
            let code = e.code();
            Refused::new(code, call_code(code), describe(&target, &e))
        })?;
        self.count_resource_open()?;
        self.launch_plan(&plan)
            .map_err(|e| launch_refused(plugin, &target, &e))?;
        Ok(RepositoryOpened {
            project_id: target.project.id,
            project_key: target.project.key,
            project_name: target.project.name,
            repository_id: target.id,
            repository_key: target.key,
            repository_name: target.name,
            ide: ide_kind(&target.ide.kind),
        })
    }
}

/// The working directory, when it exists, stays inside the repository's
/// folder by where links lead (by name the core's plan checks it).
fn inside(target: &RepositoryTarget, working_directory: Option<&str>) -> Result<(), Refused> {
    let (Some(folder), Some(relative)) = (target.folder.as_deref(), working_directory) else {
        return Ok(());
    };
    let Ok(joined) = ide::join_working_directory(folder, relative) else {
        return Err(Refused::new(
            "invalid-path",
            CallErrorCode::Failed,
            format!(
                "the working directory of `{}` is not a relative path inside it",
                target.key
            ),
        ));
    };
    match (canonical(folder), canonical(&joined)) {
        (Some(root), Some(real)) if !real.starts_with(&root) => Err(Refused::new(
            "invalid-path",
            CallErrorCode::Failed,
            format!(
                "the working directory of `{}` leads outside its folder",
                target.key
            ),
        )),
        // Missing ones are the plan's to report (`not-found`).
        _ => Ok(()),
    }
}

/// A launch that failed: `ide-not-found` when the program is missing or
/// cannot be run, `open-failed` otherwise. The message names the
/// repository and the project only; the program, its arguments and the
/// folder go to the agent's log, never to the plugin.
fn launch_refused(
    plugin: &PluginId,
    target: &RepositoryTarget,
    error: &deckpilot_core::launch::LaunchError,
) -> Refused {
    use deckpilot_core::launch::LaunchError;
    tracing::warn!(plugin = %plugin, project = %target.project.key, repository = %target.key,
        %error, "repository.open could not start the IDE");
    let missing = matches!(
        error,
        LaunchError::Spawn { source, .. }
            if matches!(
                source.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            )
    );
    let (repository, project) = (&target.key, &target.project.name);
    if missing {
        Refused::new(
            "ide-not-found",
            CallErrorCode::Failed,
            format!(
                "the IDE of `{repository}` ({}) could not be started on this computer",
                target.ide.kind.as_str()
            ),
        )
    } else {
        Refused::new(
            "open-failed",
            CallErrorCode::Failed,
            format!("`{repository}` of {project} could not be opened in its IDE"),
        )
    }
}

/// A refusal's message: by the repository's key and the project's name,
/// never a path (the core's messages name the folder).
fn describe(target: &RepositoryTarget, error: &ide::IdeError) -> String {
    let repository = &target.key;
    let project = &target.project.name;
    match error.code() {
        "repository-unbound" => {
            format!("`{repository}` of {project} has no folder on this computer")
        }
        "not-found" => format!("the folder of `{repository}` of {project} does not exist"),
        "invalid-path" => format!(
            "the folder or IDE settings of `{repository}` of {project} are not valid: {}",
            match error {
                ide::IdeError::InvalidPath { reason, .. } => (*reason).to_owned(),
                ide::IdeError::IdeNotFound { .. } | ide::IdeError::FolderMissing(_) => {
                    String::new()
                }
                other => other.to_string(),
            }
        ),
        "ide-not-found" => format!(
            "the IDE of `{repository}` ({}) was not found on this computer",
            target.ide.kind.as_str()
        ),
        _ => format!("`{repository}` could not be opened"),
    }
}

#[cfg(test)]
mod tests;
