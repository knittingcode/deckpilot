//! TEST FIXTURE, never shipped: a stand-in for the Projects plugin
//! (`deckpilot.projects`) for the agent's Projects acceptance test
//! (`apps/agent/tests/projects_acceptance.rs`) until Projects 0.3.0, which
//! opens repositories through plugin API 1.13's `repository.open`, is
//! released and bundled.
//!
//! Three actions: `open-repository` (the request's fields as parameters;
//! a refusal fails with its code), `cycle` (`next` or `previous`, wrapping)
//! and `current`. Each outputs the project it ends on.
#![deny(unsafe_code)]

use deckpilot_plugin_sdk::prelude::*;
use deckpilot_plugin_sdk::{CycleDirection, IdeKind, REPOSITORY_OPEN_API_LEVEL, RepositoryOpen};

/// The codes `repository.open` refuses with, which the action fails with.
const CODES: [&str; 8] = [
    "no-active-project",
    "project-not-in-profile",
    "repository-not-in-project",
    "repository-unbound",
    "not-found",
    "invalid-path",
    "ide-not-found",
    "not-permitted",
];

/// The plugin definition; must equal `manifest.json`.
pub fn plugin() -> Plugin {
    Plugin::new("deckpilot.projects", "0.3.0")
        .requires_api(REPOSITORY_OPEN_API_LEVEL)
        .action(
            Action::new("open-repository", open_repository)
                .param(Param::text("repository").max_length(32))
                .param(Param::text("repositoryId").max_length(36))
                .param(Param::text("projectId").max_length(64))
                .param(Param::text("path").max_length(1024)),
        )
        .action(
            Action::new("cycle", cycle)
                .param(Param::choice("direction", &["next", "previous"]).required()),
        )
        .action(Action::new("current", current))
}

deckpilot_plugin_sdk::plugin!(plugin);

fn text(args: &Args<'_>, key: &str) -> Result<Option<String>, PluginError> {
    let value: Option<String> = args.get(key)?;
    Ok(value.filter(|v| !v.trim().is_empty()))
}

/// The refusal's code, as the agent put it at the start of its message.
fn refused(error: &CapabilityError) -> PluginError {
    let message = error.to_string();
    let code = CODES
        .into_iter()
        .find(|code| message.contains(&format!("{code}: ")))
        .unwrap_or(match error.kind() {
            // The broker's refusal names no code of its own.
            CapabilityErrorKind::NotPermitted => "not-permitted",
            CapabilityErrorKind::Throttled => "throttled",
            _ => "failed",
        });
    PluginError::new(code, message)
}

fn open_repository(ctx: &mut Context<'_>, args: &Args<'_>) -> ActionResult {
    let opened = ctx
        .open_repository(RepositoryOpen {
            project_id: text(args, "projectId")?,
            repository: text(args, "repository")?,
            repository_id: text(args, "repositoryId")?,
            path: text(args, "path")?,
        })
        .map_err(|e| refused(&e))?;
    let ide = match opened.ide {
        IdeKind::Phpstorm => "phpstorm",
        IdeKind::Vscode => "vscode",
        IdeKind::System => "system",
        IdeKind::Other => "other",
    };
    Ok(Output::message(format!(
        "{} of {} opened",
        opened.repository_name, opened.project_name
    ))
    .with("projectId", opened.project_id)
    .with("projectKey", opened.project_key)
    .with("projectName", opened.project_name)
    .with("repositoryId", opened.repository_id)
    .with("repositoryKey", opened.repository_key)
    .with("repositoryName", opened.repository_name)
    .with("ide", ide))
}

fn cycle(ctx: &mut Context<'_>, args: &Args<'_>) -> ActionResult {
    let direction: String = args.get("direction")?;
    let direction = if direction == "previous" {
        CycleDirection::Previous
    } else {
        CycleDirection::Next
    };
    ctx.cycle_project(direction, None)?;
    current(ctx, args)
}

fn current(ctx: &mut Context<'_>, _args: &Args<'_>) -> ActionResult {
    let project = ctx.current_project()?;
    let key = project.map(|p| p.key).unwrap_or_default();
    Ok(Output::message(key.clone()).with("projectKey", key))
}

#[cfg(test)]
mod tests {
    use deckpilot_plugin_sdk::testing::{MockHost, manifest_mismatches};
    use deckpilot_plugin_sdk::{ActionOutcome, CallErrorCode, CallResult, CapabilityRequest};
    use serde_json::{Value, json};

    use super::*;

    const MANIFEST: &str = include_str!("../manifest.json");
    const SCHEMA: &str = include_str!("../../../../schemas/plugin-manifest.schema.json");

    #[test]
    fn definition_is_valid_and_matches_the_manifest() {
        plugin().validate().unwrap();
        let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
        assert_eq!(
            manifest_mismatches(&plugin(), &manifest),
            Vec::<String>::new()
        );
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        let validator = jsonschema::draft202012::new(&schema).unwrap();
        let errors: Vec<String> = validator
            .iter_errors(&manifest)
            .map(|e| format!("{e} at {}", e.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
    }

    #[test]
    fn a_refusal_fails_with_its_code() {
        let mut host = MockHost::new(|req| match req {
            CapabilityRequest::RepositoryOpen(_) => CallResult::error(
                CallErrorCode::Failed,
                "repository-not-in-project: Shared has no repository `www`",
            ),
            _ => CallResult::Ok(Value::Null),
        });
        let out = host.invoke(&plugin(), "open-repository", json!({"repository": "www"}));
        let ActionOutcome::Failed { code, .. } = out else {
            panic!("{out:?}")
        };
        assert_eq!(code, "repository-not-in-project");
        let mut host = MockHost::allow_all();
        let out = host.invoke(&plugin(), "open-repository", json!({"repository": "www"}));
        assert!(matches!(out, ActionOutcome::Ok { .. }), "{out:?}");
    }
}
