//! Contract tests over every built-in module and action type, and of the
//! first-party plugins against the built-ins they replaced.
//!
//! The built-ins that moved to plugins (`github`, `gitlab`, `jira`, `git`,
//! `docker`, `workspace`, `projects`) are removed (`module-migration.md`
//! §11 D1, D2). Their contracts, as 0.9.0 declared them, are frozen in
//! `crates/deckpilot-modules/legacy/<id>.json` (written from the crates
//! before they were removed); [`first_party`] holds each plugin to its
//! frozen contract, so the legacy action types keep meaning what they did.
//!
//! The checks are generic: they read manifests, action type definitions and
//! parameter schemas, and run every action twice on a fixture profile that
//! has no machine resources bound — once without any capability and once
//! with the module's own. Nothing real is started: modules that open things
//! get a recording launcher, program settings point to a file that does not
//! exist, and every address is a closed port on this computer that the
//! network policy refuses anyway.
//!
//! A finding is either fixed or listed in [`KNOWN`] with the reason it is
//! accepted. A listed finding that no longer occurs fails the test too, so
//! the list stays current.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deckpilot_core::graph::{ActionEffect, MAX_TIMEOUT_MS};
use deckpilot_core::launch::{Launcher, RecordingLauncher};
use deckpilot_core::{
    ActionContext, ActionHandler, ActionParameters, ActionResult, ActionType, ActionTypeId,
    CancellationToken, Capability, CredentialId, ExecutionContext, ExecutionControl, FeatureModule,
    MachineConfig, MemoryCredentials, ModuleId, ModuleManifest, Os, ParameterKind, ParameterSpec,
    ParameterValue, Profile, Progress, Project, ProjectId, ProjectKey, ResourceKey, ResourceRef,
    Secret, SettingScope,
};
use deckpilot_modules::{
    builtin, deck, general, http, key_effects, notifications, system, terminal, work_session,
};

/// The planted secret: no result may ever contain it.
const SECRET: &str = "contract-PLANTED-s3cret-7f3a9c";
/// The credential every action that takes one is given.
const CREDENTIAL: &str = "contract.token";
/// A closed port on this computer, refused by the network policies.
const CLOSED_URL: &str = "http://127.0.0.1:9/";
/// A program that does not exist.
const MISSING_PROGRAM: &str = "/nonexistent/deckpilot-contract/program";
/// The workspace version every module reports.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Accepted findings: subject (module or action type id), check, reason.
const KNOWN: &[(&str, &str, &str)] = &[
    // Heuristic limits.
    (
        "general.wait",
        "run-denied-succeeds",
        "waiting needs no capability",
    ),
    (
        "general.delay",
        "run-denied-succeeds",
        "waiting needs no capability",
    ),
    (
        "terminal.run",
        "action-cancellable",
        "starts a terminal session and returns at once; the session is the agent's and is \
         stopped with Terminate, not by cancelling the run that started it",
    ),
    (
        "system.process-status",
        "action-cancellable",
        "reads the process list in-process; it starts no program and has nothing to cancel",
    ),
    (
        "system.memory",
        "action-cancellable",
        "reads the memory figures in-process; it starts no program and has nothing to cancel",
    ),
    (
        "system.disk",
        "action-cancellable",
        "reads the volume sizes in-process; it starts no program and has nothing to cancel",
    ),
    (
        "system.cpu",
        "run-denied-succeeds",
        "reads only this computer's total CPU use, which needs no capability",
    ),
    (
        "system.memory",
        "run-denied-succeeds",
        "reads only this computer's total memory use, which needs no capability",
    ),
    (
        "system.network",
        "run-denied-succeeds",
        "reads only byte counts of the network interfaces, which needs no capability",
    ),
    (
        "system.disk",
        "run-denied-succeeds",
        "without a folder resource it reads the home folder's volume size, which needs no \
         capability; a folder resource needs machine resources",
    ),
    // Findings in modules outside the integration modules, kept until their
    // owners decide.
    (
        "notifications.show",
        "run-denied-succeeds",
        "by design a notification that cannot be shown does not fail the node (`shown` is \
         false) unless it is critical, even when the capability is missing",
    ),
    (
        "notifications.workflow-summary",
        "run-denied-succeeds",
        "as notifications.show",
    ),
];

/// Findings of one test, compared with [`KNOWN`] for the checks it owns.
struct Report {
    checks: &'static [&'static str],
    found: BTreeSet<(String, &'static str)>,
    details: Vec<String>,
}

impl Report {
    fn new(checks: &'static [&'static str]) -> Self {
        Self {
            checks,
            found: BTreeSet::new(),
            details: Vec::new(),
        }
    }

    fn add(&mut self, subject: &str, check: &'static str, detail: impl Into<String>) {
        assert!(self.checks.contains(&check), "{check} is not declared");
        if self.found.insert((subject.to_owned(), check)) {
            self.details
                .push(format!("{subject}: {check}: {}", detail.into()));
        } else {
            self.details
                .push(format!("{subject}: {check} (again): {}", detail.into()));
        }
    }

    fn finish(self) {
        let known: BTreeSet<(String, &str)> = KNOWN
            .iter()
            .filter(|(_, check, _)| self.checks.contains(check))
            .map(|(subject, check, _)| ((*subject).to_owned(), *check))
            .collect();
        let unexpected: Vec<&String> = self
            .details
            .iter()
            .filter(|detail| {
                !known
                    .iter()
                    .any(|(s, c)| detail.starts_with(&format!("{s}: {c}")))
            })
            .collect();
        let stale: Vec<_> = known
            .iter()
            .filter(|(s, c)| !self.found.contains(&(s.clone(), *c)))
            .collect();
        assert!(
            unexpected.is_empty() && stale.is_empty(),
            "contract violations:\n  {}\nknown findings that no longer occur: {stale:?}",
            unexpected
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join("\n  ")
        );
    }
}

/// Every built-in module, with a recording launcher where it opens things.
fn modules(launcher: &Arc<RecordingLauncher>) -> Vec<Box<dyn FeatureModule>> {
    let opener: Arc<dyn Launcher> = launcher.clone();
    vec![
        Box::new(deck::DeckModule::new()),
        Box::new(general::GeneralModule::new()),
        Box::new(http::HttpModule::new()),
        Box::new(key_effects::KeyEffectsModule::new()),
        Box::new(notifications::NotificationsModule::new()),
        Box::new(system::SystemModule::with_launcher(opener)),
        Box::new(terminal::TerminalModule::new()),
        Box::new(work_session::WorkSessionModule::new()),
    ]
}

fn schema(id: &str, parameters: Vec<ParameterSpec>) -> ActionType {
    ActionType {
        contexts: None,
        editor_navigation: None,
        title: None,
        id: ActionTypeId::new(format!("{id}.config")).unwrap(),
        name: id.into(),
        description: String::new(),
        category: String::new(),
        parameters,
        requires_project: false,
        deprecated: false,
        controls: None,
        node: deckpilot_core::graph::NodeSpec::default(),
    }
}

/// The module's settings with every program missing and every address a
/// closed local port. Permissions stay at their defaults (off).
fn safe_config(manifest: &ModuleManifest) -> ActionParameters {
    let mut config = ActionParameters::new();
    for spec in &manifest.config {
        let key = spec.key.to_ascii_lowercase();
        if key.contains("executable") || key.contains("program") {
            config = config.with(&spec.key, ParameterValue::Text(MISSING_PROGRAM.into()));
        } else if key.ends_with("url") {
            config = config.with(&spec.key, ParameterValue::Text(CLOSED_URL.into()));
        }
    }
    schema(manifest.id.as_str(), manifest.config.clone())
        .normalize(&config)
        .unwrap_or_else(|e| panic!("{}: the safe settings do not validate: {e:?}", manifest.id))
}

/// A value for a required parameter without a default.
fn sample(spec: &ParameterSpec) -> ParameterValue {
    let key = spec.key.to_ascii_lowercase();
    match &spec.kind {
        ParameterKind::Text { .. } | ParameterKind::Lines { .. } => ParameterValue::Text(
            if key.contains("url") {
                CLOSED_URL
            } else {
                match key.as_str() {
                    "repository" => "octo/site",
                    "project" => "group/site",
                    "issue" => "ABC-1",
                    "path" => "README.md",
                    _ => "contract",
                }
            }
            .into(),
        ),
        ParameterKind::Integer { min, max } => {
            ParameterValue::Integer(min.unwrap_or(1).max(1).min(max.unwrap_or(i64::MAX)))
        }
        ParameterKind::Boolean => ParameterValue::Boolean(false),
        ParameterKind::Choice { options } => ParameterValue::Choice(options[0].clone()),
        ParameterKind::Resource { .. } => ParameterValue::Resource(ResourceRef::Fixed {
            key: ResourceKey::new("contract.unbound").unwrap(),
        }),
        // A project that is not in the profile.
        ParameterKind::Project => ParameterValue::Project(ProjectId::new()),
        ParameterKind::Pairs { separator, .. } => {
            ParameterValue::Text(format!("contract{separator}value"))
        }
        ParameterKind::Code { language, .. } => {
            ParameterValue::Text(if language == "json" { "{}" } else { "" }.into())
        }
        ParameterKind::Credential => ParameterValue::Text(CREDENTIAL.into()),
        ParameterKind::Script => ParameterValue::Text(deckpilot_core::ScriptId::new().to_string()),
    }
}

/// Required parameters filled in, waits as short as possible, and the
/// planted credential wherever one is taken.
fn minimal(action: &ActionType) -> ActionParameters {
    let mut parameters = ActionParameters::new();
    for spec in &action.parameters {
        if spec.required && spec.default.is_none() {
            parameters = parameters.with(&spec.key, sample(spec));
        }
        if spec.key == "seconds" {
            parameters = parameters.with(&spec.key, sample(spec));
        }
        if spec.key == "credential" {
            parameters = parameters.with(&spec.key, ParameterValue::Text(CREDENTIAL.into()));
        }
    }
    parameters
}

/// A profile with one active project whose resources are bound nowhere,
/// and credentials that all hold the planted secret.
struct World {
    profile: Profile,
    machine: MachineConfig,
    credentials: MemoryCredentials,
}

fn world() -> World {
    let mut profile = Profile::new("Contract");
    let mut project = Project::new(ProjectKey::new("CONTRACT").unwrap(), "Contract");
    for role in ["repository", "docs", "editor", "compose"] {
        project.resources.insert(
            role.into(),
            ResourceKey::new(format!("contract.{role}")).unwrap(),
        );
    }
    profile.projects.push(project);
    let mut credentials = MemoryCredentials::new();
    for (id, secret) in [
        (CREDENTIAL, SECRET.to_owned()),
        ("github.token", SECRET.to_owned()),
        ("gitlab.token", SECRET.to_owned()),
        // Jira Cloud expects email:api-token.
        ("jira.token", format!("contract@example.com:{SECRET}")),
    ] {
        credentials.insert(CredentialId::new(id).unwrap(), Secret::new(secret));
    }
    World {
        profile,
        machine: MachineConfig::new(Os::current()),
        credentials,
    }
}

/// Runs `handler` with `capabilities` only, stopping it after a few
/// seconds; `None` when it panicked.
fn execute(
    handler: &dyn ActionHandler,
    parameters: &ActionParameters,
    world: &World,
    capabilities: &BTreeSet<Capability>,
) -> Option<ActionResult> {
    let token =
        CancellationToken::new().child_with_deadline(Instant::now() + Duration::from_secs(5));
    let progress = |_: Progress| {};
    let control = ExecutionControl::new(&token, &progress);
    let context = ExecutionContext::new(
        &world.profile,
        Some(&world.profile.projects[0]),
        &world.machine,
    )
    .with_credentials(&world.credentials)
    .with_control(&control)
    .restricted(capabilities);
    std::panic::catch_unwind(AssertUnwindSafe(|| handler.execute(parameters, &context))).ok()
}

/// The frontend's parameter kinds; a kind it cannot draw is a violation.
const FRONTEND_TYPES: &str = include_str!("../../../apps/desktop/src/lib/types.ts");

fn frontend_kind(kind: &ParameterKind) -> &'static str {
    // Exhaustive on purpose: a new kind must be added here and in the app.
    match kind {
        ParameterKind::Text { .. } => "text",
        ParameterKind::Integer { .. } => "integer",
        ParameterKind::Boolean => "boolean",
        ParameterKind::Choice { .. } => "choice",
        ParameterKind::Resource { .. } => "resource",
        ParameterKind::Project => "project",
        ParameterKind::Lines { .. } => "lines",
        ParameterKind::Pairs { .. } => "pairs",
        ParameterKind::Code { .. } => "code",
        ParameterKind::Credential => "credential",
        ParameterKind::Script => "script",
    }
}

fn renderable(kind: &ParameterKind) -> bool {
    let union = FRONTEND_TYPES
        .split("export type ParameterKind =")
        .nth(1)
        .and_then(|rest| rest.split("export type").next())
        .unwrap_or_default();
    union.contains(&format!("type: \"{}\"", frontend_kind(kind)))
}

/// The app's icon set for actions; an icon outside it is drawn as the
/// default icon.
const FRONTEND_ICONS: &str = include_str!("../../../apps/desktop/src/lib/icons.ts");

/// The names in the app's `ACTION_ICONS` map.
fn action_icons() -> BTreeSet<String> {
    let map = FRONTEND_ICONS
        .split("export const ACTION_ICONS")
        .nth(1)
        .and_then(|rest| rest.split_once('{'))
        .and_then(|(_, body)| body.split_once('}'))
        .map(|(body, _)| body)
        .unwrap_or_default();
    map.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, _)| name.trim().trim_matches('"').to_owned())
        .filter(|name| !name.is_empty() && !name.starts_with("//"))
        .collect()
}

/// What is wrong with a parameter kind's own settings.
fn kind_problem(spec: &ParameterSpec) -> Option<String> {
    let key = &spec.key;
    match &spec.kind {
        ParameterKind::Choice { options } => {
            let unique: BTreeSet<_> = options.iter().collect();
            (options.is_empty() || unique.len() != options.len())
                .then(|| format!("{key}: choice options are empty or repeated"))
        }
        ParameterKind::Integer {
            min: Some(min),
            max: Some(max),
        } if min > max => Some(format!("{key}: min {min} is above max {max}")),
        ParameterKind::Text {
            max_length: Some(0),
            ..
        }
        | ParameterKind::Code {
            max_length: Some(0),
            ..
        } => Some(format!("{key}: max length 0")),
        ParameterKind::Lines {
            max_items,
            max_length,
            ..
        } if *max_items == Some(0) || *max_length == Some(0) => {
            Some(format!("{key}: a list of no items or empty items"))
        }
        ParameterKind::Pairs { separator, .. } if separator != ":" && separator != "=" => {
            Some(format!("{key}: pairs separated by “{separator}”"))
        }
        ParameterKind::Code { language, .. } if language.trim().is_empty() => {
            Some(format!("{key}: code without a language"))
        }
        _ => None,
    }
}

/// Problems with a parameter's schema and default.
fn schema_problems(spec: &ParameterSpec) -> Vec<(&'static str, String)> {
    let mut problems = Vec::new();
    if spec.key.is_empty() || spec.label.trim().is_empty() {
        problems.push(("parameter-label", format!("{} has no label", spec.key)));
    }
    if !renderable(&spec.kind) {
        problems.push((
            "parameter-kind-renderable",
            format!("{} has a kind the app cannot draw", spec.key),
        ));
    }
    if let Some(problem) = kind_problem(spec) {
        problems.push(("parameter-schema", problem));
    }
    if let Some(default) = &spec.default {
        let fits = match (&spec.kind, default) {
            (ParameterKind::Text { max_length, .. }, ParameterValue::Text(text)) => {
                max_length.is_none_or(|max| text.chars().count() <= max)
                    && !(spec.required && text.trim().is_empty())
            }
            (ParameterKind::Integer { min, max }, ParameterValue::Integer(value)) => {
                min.is_none_or(|min| *value >= min) && max.is_none_or(|max| *value <= max)
            }
            (ParameterKind::Code { max_length, .. }, ParameterValue::Text(text)) => {
                max_length.is_none_or(|max| text.chars().count() <= max)
            }
            (
                ParameterKind::Lines { .. }
                | ParameterKind::Pairs { .. }
                | ParameterKind::Credential,
                ParameterValue::Text(_),
            )
            | (ParameterKind::Boolean, ParameterValue::Boolean(_))
            | (ParameterKind::Resource { .. }, ParameterValue::Resource(_)) => true,
            (ParameterKind::Choice { options }, ParameterValue::Choice(choice)) => {
                options.contains(choice)
            }
            _ => false,
        };
        if !fits {
            problems.push((
                "parameter-default",
                format!(
                    "{}: the default {default:?} does not fit its kind",
                    spec.key
                ),
            ));
        }
    }
    let key = spec.key.to_ascii_lowercase();
    if [
        "secret",
        "token",
        "password",
        "apikey",
        "api_key",
        "passphrase",
    ]
    .iter()
    .any(|word| key.contains(word))
    {
        problems.push((
            "secret-parameter",
            format!(
                "{} looks like it holds a secret; secrets go through a stored credential",
                spec.key
            ),
        ));
    }
    if key.contains("credential") && spec.kind != ParameterKind::Credential {
        problems.push((
            "credential-parameter",
            format!(
                "{} must be a credential parameter (ParameterKind::Credential)",
                spec.key
            ),
        ));
    }
    problems
}

#[test]
fn the_contract_covers_every_builtin_module() {
    let launcher = Arc::new(RecordingLauncher::new());
    let listed: Vec<String> = modules(&launcher)
        .iter()
        .map(|m| m.manifest().id.to_string())
        .collect();
    let registered: Vec<String> = builtin(Os::current())
        .modules()
        .iter()
        .map(|m| m.manifest.id.to_string())
        .collect();
    assert_eq!(listed, registered, "add new modules to `modules()`");
    // Same action types as the registry builds.
    for module in modules(&launcher) {
        let ours: Vec<_> = module
            .action_handlers(&safe_config(module.manifest()))
            .iter()
            .map(|h| h.definition().id.clone())
            .collect();
        let info = builtin(Os::current())
            .modules()
            .into_iter()
            .find(|m| m.manifest.id == module.manifest().id)
            .unwrap();
        let theirs: Vec<_> = info.action_types.iter().map(|t| t.id.clone()).collect();
        assert_eq!(ours, theirs, "{}", module.manifest().id);
    }
    // Every known finding names a real module or action type.
    let subjects: BTreeSet<String> = builtin(Os::current())
        .modules()
        .iter()
        .flat_map(|m| {
            std::iter::once(m.manifest.id.to_string())
                .chain(m.action_types.iter().map(|t| t.id.to_string()))
        })
        .collect();
    for (subject, _, reason) in KNOWN {
        assert!(subjects.contains(*subject), "unknown subject {subject}");
        assert!(!reason.is_empty(), "{subject} needs a reason");
    }
}

const AUDIT_MANIFESTS_CHECKS: &[&str] = &[
    "manifest-fields",
    "manifest-version",
    "manifest-platforms",
    "manifest-capabilities",
];

#[test]
fn manifests_are_complete() {
    let launcher = Arc::new(RecordingLauncher::new());
    let mut report = Report::new(AUDIT_MANIFESTS_CHECKS);
    audit_manifests(&modules(&launcher), &mut report);
    report.finish();
}

fn audit_manifests(subjects: &[Box<dyn FeatureModule>], report: &mut Report) {
    for module in subjects {
        let manifest = module.manifest();
        let id = manifest.id.as_str();
        if manifest.name.trim().is_empty() || manifest.description.trim().is_empty() {
            report.add(id, "manifest-fields", "name or description is empty");
        }
        if manifest.version != VERSION {
            report.add(
                id,
                "manifest-version",
                format!("version {} is not {VERSION}", manifest.version),
            );
        }
        let repeated = manifest
            .platforms
            .iter()
            .enumerate()
            .any(|(i, os)| manifest.platforms[..i].contains(os));
        if repeated {
            report.add(id, "manifest-platforms", "platforms are repeated");
        }
        let capabilities: BTreeSet<_> = manifest.capabilities.iter().collect();
        if capabilities.len() != manifest.capabilities.len() {
            report.add(id, "manifest-capabilities", "capabilities are repeated");
        }
        let actions = module.action_handlers(&safe_config(manifest));
        if !actions.is_empty() && manifest.capabilities.is_empty() {
            report.add(
                id,
                "manifest-capabilities",
                "has action types but declares no capability",
            );
        }
    }
}

fn local_name(id: &ActionTypeId) -> &str {
    id.as_str().split_once('.').map_or("", |(_, name)| name)
}

/// What the action's name says about its effect.
fn effect_problem(action: &ActionType) -> Option<String> {
    let name = local_name(&action.id);
    let segments: Vec<&str> = name.split('-').collect();
    let description = action.description.to_ascii_lowercase();
    let effect = action.node.effect;
    if name.starts_with("open") && effect != ActionEffect::Opens {
        return Some(format!("“{name}” opens something but is {effect:?}"));
    }
    let changing = [
        "up", "down", "restart", "run", "request", "delete", "merge", "create", "set", "write",
        "kill", "stop", "start",
    ];
    if effect == ActionEffect::ReadOnly && segments.iter().any(|s| changing.contains(s)) {
        return Some(format!("“{name}” sounds like a change but is read-only"));
    }
    let says_it = ["open", "show", "start"]
        .iter()
        .any(|word| description.contains(word));
    if effect == ActionEffect::Opens && !says_it {
        return Some("opens, but its description does not say what it opens or shows".into());
    }
    None
}

const AUDIT_ACTION_TYPES_CHECKS: &[&str] = &[
    "action-namespace",
    "action-fields",
    "action-icon",
    "action-outputs",
    "action-timeout",
    "action-effect",
    "action-cancellable",
    "action-retry",
    "parameter-label",
    "parameter-kind-renderable",
    "parameter-schema",
    "parameter-default",
    "parameter-keys",
    "secret-parameter",
    "credential-parameter",
    "minimal-parameters",
];

#[test]
fn action_types_are_described() {
    let launcher = Arc::new(RecordingLauncher::new());
    let mut report = Report::new(AUDIT_ACTION_TYPES_CHECKS);
    audit_action_types(&modules(&launcher), &mut report);
    report.finish();
}

fn audit_action_types(subjects: &[Box<dyn FeatureModule>], report: &mut Report) {
    let icons = action_icons();
    assert!(
        icons.len() > 10 && icons.contains("zap"),
        "the icon set could not be read: {icons:?}"
    );
    for module in subjects {
        let manifest = module.manifest();
        let processes = manifest
            .capabilities
            .contains(&Capability::ProcessExecution)
            || manifest.capabilities.contains(&Capability::Network);
        for handler in module.action_handlers(&safe_config(manifest)) {
            let action = handler.definition();
            let id = action.id.as_str();
            if ModuleId::owner_of(&action.id).as_ref() != Some(&manifest.id) {
                report.add(id, "action-namespace", "not in its module's namespace");
            }
            if action.name.trim().is_empty()
                || action.description.trim().is_empty()
                || action.category.trim().is_empty()
            {
                report.add(
                    id,
                    "action-fields",
                    "name, description or category is empty",
                );
            }
            if action
                .node
                .icon
                .as_deref()
                .is_none_or(|i| i.trim().is_empty())
            {
                report.add(id, "action-icon", "no icon");
            } else if let Some(icon) = &action.node.icon
                && !icons.contains(icon.as_str())
            {
                report.add(
                    id,
                    "action-icon",
                    format!("icon “{icon}” is not in the app's icon set"),
                );
            }
            let keys: BTreeSet<_> = action.node.outputs.iter().map(|o| &o.key).collect();
            if keys.len() != action.node.outputs.len()
                || action
                    .node
                    .outputs
                    .iter()
                    .any(|o| o.key.is_empty() || o.label.trim().is_empty())
            {
                report.add(id, "action-outputs", "outputs are repeated or unlabelled");
            }
            if action.node.timeout_ms == 0 || action.node.timeout_ms > MAX_TIMEOUT_MS {
                report.add(
                    id,
                    "action-timeout",
                    format!(
                        "timeout {} ms is outside 1..={MAX_TIMEOUT_MS}",
                        action.node.timeout_ms
                    ),
                );
            }
            if let Some(problem) = effect_problem(action) {
                report.add(id, "action-effect", problem);
            }
            if processes && action.node.effect != ActionEffect::Opens && !action.node.cancellable {
                report.add(
                    id,
                    "action-cancellable",
                    "runs programs or uses the network but cannot be cancelled",
                );
            }
            if action.node.effect == ActionEffect::ReadOnly
                && !(action.node.retry_safe && action.node.idempotent)
            {
                report.add(
                    id,
                    "action-retry",
                    "read-only but not retry-safe and idempotent",
                );
            }
            let keys: BTreeSet<_> = action.parameters.iter().map(|p| &p.key).collect();
            if keys.len() != action.parameters.len() {
                report.add(id, "parameter-keys", "parameter keys are repeated");
            }
            for spec in &action.parameters {
                for (check, problem) in schema_problems(spec) {
                    report.add(id, check, problem);
                }
            }
            if let Err(errors) = action.normalize(&minimal(action)) {
                report.add(
                    id,
                    "minimal-parameters",
                    format!("defaults and required values do not validate: {errors:?}"),
                );
            }
        }
    }
}

/// Names of settings that only make sense on one computer.
fn machine_specific_name(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("allow")
        || [
            "path",
            "executable",
            "program",
            "host",
            "url",
            "directory",
            "folder",
            "private",
            "context",
        ]
        .iter()
        .any(|word| key.contains(word))
}

const AUDIT_SETTINGS_CHECKS: &[&str] = &[
    "setting-scope",
    "setting-machine-specific",
    "setting-permission",
    "parameter-label",
    "parameter-kind-renderable",
    "parameter-schema",
    "parameter-default",
    "secret-parameter",
    "credential-parameter",
];

#[test]
fn module_settings_declare_portability() {
    let launcher = Arc::new(RecordingLauncher::new());
    let mut report = Report::new(AUDIT_SETTINGS_CHECKS);
    audit_settings(&modules(&launcher), &mut report);
    report.finish();
}

fn audit_settings(subjects: &[Box<dyn FeatureModule>], report: &mut Report) {
    for module in subjects {
        let manifest = module.manifest();
        let id = manifest.id.as_str();
        for spec in &manifest.config {
            let declared = manifest.portability.settings.get(&spec.key);
            if declared.is_none() {
                report.add(
                    id,
                    "setting-scope",
                    format!("{} has no declared portability", spec.key),
                );
            }
            if machine_specific_name(&spec.key) && declared == Some(&SettingScope::Portable) {
                report.add(
                    id,
                    "setting-machine-specific",
                    format!("{} sounds machine-specific but is portable", spec.key),
                );
            }
            if spec.key.to_ascii_lowercase().starts_with("allow")
                && (spec.kind != ParameterKind::Boolean
                    || spec.default != Some(ParameterValue::Boolean(false))
                    || declared != Some(&SettingScope::MachineSpecific))
            {
                report.add(
                    id,
                    "setting-permission",
                    format!(
                        "{} must be a boolean, off by default and machine-specific",
                        spec.key
                    ),
                );
            }
            for (check, problem) in schema_problems(spec) {
                report.add(id, check, problem);
            }
        }
        // Scopes for settings that do not exist are leftovers.
        let keys: BTreeSet<&String> = manifest.config.iter().map(|s| &s.key).collect();
        for key in manifest.portability.settings.keys() {
            if !keys.contains(key) {
                report.add(
                    id,
                    "setting-scope",
                    format!("scope for unknown setting {key}"),
                );
            }
        }
    }
}

const AUDIT_RUNS_CHECKS: &[&str] = &[
    "run-panics",
    "run-denied-succeeds",
    "run-denied-opens",
    "run-failure-without-code",
    "run-undeclared-output",
    "run-missing-output",
    "run-secret-in-result",
    "run-credential-name-unchecked",
];

#[test]
fn actions_hold_their_contract_at_run_time() {
    let launcher = Arc::new(RecordingLauncher::new());
    let mut report = Report::new(AUDIT_RUNS_CHECKS);
    audit_runs(&modules(&launcher), &launcher, &mut report);
    report.finish();
}

fn audit_runs(
    subjects: &[Box<dyn FeatureModule>],
    launcher: &RecordingLauncher,
    report: &mut Report,
) {
    let world = world();
    let nothing = BTreeSet::new();
    for module in subjects {
        let manifest = module.manifest();
        let granted: BTreeSet<Capability> = manifest.capabilities.iter().copied().collect();
        for handler in module.action_handlers(&safe_config(manifest)) {
            let action = handler.definition().clone();
            let id = action.id.as_str();
            let Ok(parameters) = action.normalize(&minimal(&action)) else {
                // Reported by `action_types_are_described`.
                continue;
            };

            let before = launcher.plans().len();
            let denied = execute(handler.as_ref(), &parameters, &world, &nothing);
            let after = launcher.plans().len();
            let full = execute(handler.as_ref(), &parameters, &world, &granted);

            for (when, result) in [
                ("without capabilities", &denied),
                ("with capabilities", &full),
            ] {
                let Some(result) = result else {
                    report.add(id, "run-panics", format!("panicked {when}"));
                    continue;
                };
                if !result.is_success()
                    && result.status != deckpilot_core::ActionStatus::Skipped
                    && result.code.as_deref().is_none_or(str::is_empty)
                {
                    report.add(
                        id,
                        "run-failure-without-code",
                        format!("failed {when} without a code: {}", result.message),
                    );
                }
                let shown = format!("{} {:?}", result.message, result.data);
                if shown.contains(SECRET) {
                    report.add(id, "run-secret-in-result", format!("{when}: {shown}"));
                }
            }
            if let Some(result) = &denied
                && result.is_success()
            {
                report.add(
                    id,
                    "run-denied-succeeds",
                    format!("succeeded without any capability: {}", result.message),
                );
            }
            if after != before {
                report.add(
                    id,
                    "run-denied-opens",
                    "opened something without any capability",
                );
            }
            if let Some(result) = &full
                && result.is_success()
            {
                let declared: BTreeMap<&str, bool> = action
                    .node
                    .outputs
                    .iter()
                    .map(|o| (o.key.as_str(), o.always))
                    .collect();
                for key in result.data.keys() {
                    if !declared.contains_key(key.as_str()) {
                        report.add(
                            id,
                            "run-undeclared-output",
                            format!("returns `{key}`, which is not a declared output"),
                        );
                    }
                }
                for (key, always) in &declared {
                    if *always && !result.data.contains_key(*key) {
                        report.add(
                            id,
                            "run-missing-output",
                            format!("`{key}` is declared always present but is missing"),
                        );
                    }
                }
            }
            check_credential_name(handler.as_ref(), &parameters, &world, &granted, report);
        }
    }
}

/// A credential parameter must refuse something that is not a credential
/// name, when saved or when run.
fn check_credential_name(
    handler: &dyn ActionHandler,
    parameters: &ActionParameters,
    world: &World,
    granted: &BTreeSet<Capability>,
    report: &mut Report,
) {
    let action = handler.definition();
    if !action.parameters.iter().any(|p| p.key == "credential") {
        return;
    }
    let id = action.id.as_str();
    let bad = parameters
        .clone()
        .with("credential", ParameterValue::Text("Not A Name".into()));
    let saved = handler.check(&bad, &world.profile);
    let run = execute(handler, &bad, world, granted);
    let refused_when_run =
        run.is_some_and(|r| !r.is_success() && r.code.as_deref() == Some("invalid-parameters"));
    if saved.is_empty() && !refused_when_run {
        report.add(
            id,
            "run-credential-name-unchecked",
            "accepts a credential name that is not valid",
        );
    }
}

/// A module that breaks the contracts on purpose, to show that the checks
/// find what they claim to find.
mod broken {
    use super::*;
    use deckpilot_core::graph::{NodeSpec, OutputSpec, ValueKind};

    #[derive(Debug, Clone, Copy)]
    pub enum Mode {
        /// Opens, leaks the secret and returns undeclared data, with or
        /// without capabilities.
        Leaks,
        Panics,
        FailsWithoutCode,
        /// Only a broken schema.
        Schema,
    }

    pub struct Handler {
        pub definition: ActionType,
        pub mode: Mode,
        pub launcher: Arc<RecordingLauncher>,
    }

    impl ActionHandler for Handler {
        fn definition(&self) -> &ActionType {
            &self.definition
        }

        fn execute(&self, _: &ActionParameters, context: &ExecutionContext<'_>) -> ActionResult {
            match self.mode {
                Mode::Leaks => {
                    let plan = deckpilot_core::launch::LaunchPlan {
                        program: "contract".into(),
                        args: Vec::new(),
                        wait: false,
                    };
                    let _ = self.launcher.launch(&plan);
                    let secret = context
                        .credential(&CredentialId::new(CREDENTIAL).unwrap())
                        .map(|s| s.expose().to_owned())
                        .unwrap_or_default();
                    ActionResult::success(format!("token {secret}")).with_data("leak", secret)
                }
                Mode::Panics => panic!("broken on purpose"),
                Mode::FailsWithoutCode | Mode::Schema => ActionResult::failure("no code"),
            }
        }
    }

    pub struct Module {
        pub manifest: ModuleManifest,
        pub launcher: Arc<RecordingLauncher>,
    }

    fn text(key: &str, label: &str, multiline: bool) -> ParameterSpec {
        ParameterSpec {
            key: key.into(),
            label: label.into(),
            description: None,
            kind: ParameterKind::Text {
                multiline,
                max_length: Some(100),
            },
            required: false,
            default: None,
        }
    }

    fn action(id: &str, mode: Mode) -> ActionType {
        let mut node = NodeSpec {
            icon: Some("x".into()),
            outputs: vec![OutputSpec::new("declared", "Declared", ValueKind::Text)],
            timeout_ms: 1000,
            ..NodeSpec::default()
        };
        let mut parameters = vec![text("credential", "Credential", false)];
        let mut category = "Broken".to_owned();
        let mut description = "Opens something.".to_owned();
        if let Mode::Schema = mode {
            node.icon = None;
            node.timeout_ms = 0;
            node.outputs
                .push(OutputSpec::new("declared", "", ValueKind::Text));
            node.effect = ActionEffect::ReadOnly;
            node.retry_safe = false;
            category.clear();
            description = "Does things.".into();
            parameters = vec![
                text("apiToken", "Token", false),
                text("credential", "Credential", true),
                text("same", "", false),
                text("same", "Same", false),
                ParameterSpec {
                    key: "count".into(),
                    label: "Count".into(),
                    description: None,
                    kind: ParameterKind::Integer {
                        min: Some(5),
                        max: Some(1),
                    },
                    required: true,
                    default: Some(ParameterValue::Integer(9)),
                },
            ];
        }
        ActionType {
            contexts: None,
            editor_navigation: None,
            title: None,
            id: ActionTypeId::new(id).unwrap(),
            name: "Broken".into(),
            description,
            category,
            parameters,
            requires_project: false,
            deprecated: false,
            controls: None,
            node,
        }
    }

    impl FeatureModule for Module {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }

        fn action_handlers(&self, _: &ActionParameters) -> Vec<Box<dyn ActionHandler>> {
            [
                ("broken.open-thing", Mode::Schema),
                ("elsewhere.thing", Mode::Leaks),
                ("broken.crash", Mode::Panics),
                ("broken.silent", Mode::FailsWithoutCode),
            ]
            .into_iter()
            .map(|(id, mode)| {
                Box::new(Handler {
                    definition: action(id, mode),
                    mode,
                    launcher: self.launcher.clone(),
                }) as Box<dyn ActionHandler>
            })
            .collect()
        }
    }

    pub fn module(launcher: &Arc<RecordingLauncher>) -> Box<dyn FeatureModule> {
        Box::new(Module {
            manifest: ModuleManifest {
                id: ModuleId::new("broken").unwrap(),
                version: "0.0.0".into(),
                name: "Broken".into(),
                description: String::new(),
                platforms: vec![Os::Linux, Os::Linux],
                pages: Vec::new(),
                capabilities: vec![
                    Capability::Network,
                    Capability::Network,
                    Capability::Credentials,
                ],
                config: vec![
                    ParameterSpec {
                        key: "allowEverything".into(),
                        label: "Allow everything".into(),
                        description: None,
                        kind: ParameterKind::Boolean,
                        required: true,
                        default: Some(ParameterValue::Boolean(true)),
                    },
                    text("serverHost", "Server", false),
                ],
                dependencies: Vec::new(),
                enabled_by_default: true,
                portability: deckpilot_core::Portability {
                    version: 1,
                    settings: BTreeMap::from([
                        ("allowEverything".to_owned(), SettingScope::Portable),
                        ("ghost".to_owned(), SettingScope::Portable),
                    ]),
                },
                migrations: Vec::new(),
                windows: Vec::new(),
                variables: Vec::new(),
            },
            launcher: launcher.clone(),
        })
    }
}

#[test]
fn the_checks_find_what_they_claim_to_find() {
    let launcher = Arc::new(RecordingLauncher::new());
    let subjects = vec![broken::module(&launcher)];
    let mut found: BTreeSet<&str> = BTreeSet::new();
    let mut run = |checks: &'static [&'static str], audit: &dyn Fn(&mut Report)| {
        let mut report = Report::new(checks);
        audit(&mut report);
        found.extend(report.found.iter().map(|(_, check)| *check));
    };
    run(AUDIT_MANIFESTS_CHECKS, &|r| audit_manifests(&subjects, r));
    run(AUDIT_ACTION_TYPES_CHECKS, &|r| {
        audit_action_types(&subjects, r);
    });
    run(AUDIT_SETTINGS_CHECKS, &|r| audit_settings(&subjects, r));
    run(AUDIT_RUNS_CHECKS, &|r| audit_runs(&subjects, &launcher, r));
    let every: BTreeSet<&str> = [
        AUDIT_MANIFESTS_CHECKS,
        AUDIT_ACTION_TYPES_CHECKS,
        AUDIT_SETTINGS_CHECKS,
        AUDIT_RUNS_CHECKS,
    ]
    .concat()
    .into_iter()
    .collect();
    // Every kind the app knows is drawable, so this one cannot be shown
    // with a real `ParameterKind`.
    let missed: Vec<_> = every
        .iter()
        .filter(|check| **check != "parameter-kind-renderable" && !found.contains(**check))
        .collect();
    assert!(missed.is_empty(), "checks that found nothing: {missed:?}");
}

/// Module ids and action type namespaces (design
/// `docs/marketplace/architecture.md` §2.3 items 1 and 2): built-in module
/// ids never contain a `.` and every built-in action type has exactly two
/// segments, so `ModuleId::owner_of` (everything before the last `.`)
/// names the module it always did. Plugin ids have exactly one `.`, their
/// action types three segments.
#[test]
fn builtin_action_types_have_two_segments_and_plugin_types_three() {
    let launcher = Arc::new(RecordingLauncher::new());
    let registry = builtin(Os::current());
    for module in modules(&launcher) {
        let manifest = module.manifest();
        assert!(!manifest.id.is_plugin(), "{}", manifest.id);
        assert!(!manifest.id.as_str().contains('.'), "{}", manifest.id);
        assert!(registry.contains(&manifest.id), "{}", manifest.id);
        let config = safe_config(manifest);
        for handler in module.action_handlers(&config) {
            let id = &handler.definition().id;
            assert_eq!(id.as_str().split('.').count(), 2, "{id}");
            assert!(!handler.runs_detached(), "{id}");
            assert_eq!(
                ModuleId::owner_of(id).as_ref(),
                Some(&manifest.id),
                "{id} must belong to {}",
                manifest.id
            );
        }
    }
    let plugin = ModuleId::new("acme.hello-weather").unwrap();
    assert!(plugin.is_plugin());
    for action in ["greet", "current-temperature"] {
        let id = ActionTypeId::new(format!("{plugin}.{action}")).unwrap();
        assert_eq!(id.as_str().split('.').count(), 3, "{id}");
        assert_eq!(ModuleId::owner_of(&id), Some(plugin.clone()));
    }
}

/// The variable grammar's plugin root (`docs/marketplace/architecture.md`
/// §2.3 item 3): no built-in module declares under `plugins`, every
/// built-in reference parses as before, and a plugin's references parse
/// on a computer that never had the plugin, resolving as unavailable with
/// the plugin's id as owner.
#[test]
fn plugin_variables_have_a_root_of_their_own() {
    use deckpilot_core::variables::{
        NoLiveState, PLUGIN_ROOT, RESERVED_ROOTS, Resolution, ResolutionContext,
        VariableEnvironment, VariableId, VariableRef, module_namespace,
    };
    let registry = builtin(Os::current());
    assert!(RESERVED_ROOTS.contains(&PLUGIN_ROOT));
    for variable in registry.variables().variables() {
        let id = &variable.declaration.id;
        assert_ne!(id.namespace(), PLUGIN_ROOT, "{id}");
        assert_eq!(id.plugin_owner(), None, "{id}");
        assert_eq!(id.owner_namespace(), id.namespace(), "{id}");
        assert_eq!(
            VariableRef::parse(id.as_str()).unwrap().registered_id(),
            Some(id.clone()),
            "{id}"
        );
    }
    for module in modules(&Arc::new(RecordingLauncher::default())) {
        let namespace = module_namespace(&module.manifest().id);
        assert!(!namespace.starts_with(PLUGIN_ROOT), "{namespace}");
    }
    let profile = Profile::new("Contract");
    let context = ResolutionContext::preview(profile.id);
    let environment = VariableEnvironment {
        context: &context,
        profile: &profile,
        os: Os::current(),
        live: &NoLiveState,
        machine: None,
        private_paths: true,
    };
    for (reference, owner) in [
        (
            "plugins.acme.helloWeather.temperature",
            "acme.hello-weather",
        ),
        (
            "plugins.acme.githubPrs.review.mine.count",
            "acme.github-prs",
        ),
    ] {
        let parsed = VariableRef::parse(reference).unwrap();
        assert_eq!(parsed.to_string(), reference);
        let id = VariableId::new(reference).unwrap();
        assert_eq!(
            registry.variables().resolve(&id, &environment),
            Resolution::Unavailable {
                owner: owner.into()
            },
            "{reference}"
        );
        assert_eq!(
            module_namespace(&ModuleId::new(owner).unwrap()),
            id.owner_namespace()
        );
    }
}

/// First-party plugins that replace a built-in module
/// (`docs/marketplace/module-migration.md` §5.3): each plugin's manifest
/// (`plugins/first-party/contracts/deckpilot.<name>/manifest.json`, the
/// manifest of the release the application bundles), converted to action types
/// the way the agent registers plugin actions, against the built-in's
/// definitions while the built-in is still compiled in.
mod first_party {
    use deckpilot_core::alias::{self, ACTION_ALIASES, ActionAlias, ParamRule};
    use deckpilot_core::graph::NodeSpec;
    use deckpilot_plugin_manifest::Manifest;
    use serde_json::Value;

    use super::*;

    /// A removed built-in as its frozen contract
    /// (`crates/deckpilot-modules/legacy/<id>.json`): its manifest and
    /// action types, served as a module whose handlers only describe
    /// (nothing of it runs any more).
    struct Frozen {
        manifest: ModuleManifest,
        action_types: Vec<ActionType>,
    }

    /// Describes a frozen action type; never runs.
    struct Described(ActionType);

    impl ActionHandler for Described {
        fn definition(&self) -> &ActionType {
            &self.0
        }

        fn execute(
            &self,
            _parameters: &ActionParameters,
            _context: &ExecutionContext<'_>,
        ) -> ActionResult {
            ActionResult::error("removed", "the built-in was removed")
        }
    }

    impl FeatureModule for Frozen {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }

        fn action_handlers(&self, _config: &ActionParameters) -> Vec<Box<dyn ActionHandler>> {
            self.action_types
                .iter()
                .map(|t| Box::new(Described(t.clone())) as Box<dyn ActionHandler>)
                .collect()
        }
    }

    macro_rules! frozen {
        ($id:literal) => {{
            let text = include_str!(concat!("../legacy/", $id, ".json"));
            let mut json: Value = serde_json::from_str(text).expect("a frozen contract parses");
            let frozen = Frozen {
                manifest: serde_json::from_value(json["manifest"].take())
                    .expect("the frozen manifest parses"),
                action_types: serde_json::from_value(json["actionTypes"].take())
                    .expect("the frozen action types parse"),
            };
            assert_eq!(frozen.manifest.id.as_str(), $id);
            frozen
        }};
    }

    /// The setting keys of the removed built-ins that these checks name.
    mod github {
        pub const CREDENTIAL: &str = "credential";
        pub const ALLOW_PRIVATE: &str = "allowPrivateHost";
    }
    mod gitlab {
        pub const CREDENTIAL: &str = "credential";
        pub const API_URL: &str = "apiUrl";
        pub const ALLOW_PRIVATE: &str = "allowPrivateHost";
    }
    mod jira {
        pub const CREDENTIAL: &str = "credential";
        pub const SITE_URL: &str = "siteUrl";
        pub const ALLOW_PRIVATE: &str = "allowPrivateHost";
    }
    mod git {
        pub const EXECUTABLE: &str = "gitExecutable";
    }
    mod docker {
        pub const EXECUTABLE: &str = "dockerExecutable";
        pub const CONTEXT: &str = "context";
        pub const ALLOW_STATE_CHANGES: &str = "allowStateChanges";
    }

    /// The `github` aliases the cut-over (P9) added to `ACTION_ALIASES`,
    /// written out again so a change to the shipped block shows here:
    /// the per-action `credential` override is dropped when it names the
    /// module's credential (the plugin uses its slot), and `github.open`
    /// has none.
    const GITHUB: &[ActionAlias] = &[
        github_alias("github.current-user", "deckpilot.github.current-user", true),
        github_alias("github.repository", "deckpilot.github.repository", true),
        github_alias(
            "github.pull-requests",
            "deckpilot.github.pull-requests",
            true,
        ),
        github_alias(
            "github.review-requests",
            "deckpilot.github.review-requests",
            true,
        ),
        github_alias("github.checks", "deckpilot.github.checks", true),
        github_alias("github.open", "deckpilot.github.open", false),
    ];
    const _: () = alias::assert_valid(GITHUB);

    const fn github_alias(
        legacy: &'static str,
        target: &'static str,
        credential: bool,
    ) -> ActionAlias {
        ActionAlias {
            legacy,
            target,
            module: "github",
            plugin: "deckpilot.github",
            since: "0.6.0",
            params: if credential {
                &[ParamRule::DropIfDefault("credential")]
            } else {
                &[]
            },
        }
    }

    const GITHUB_MANIFEST: &str =
        include_str!("../../../plugins/first-party/contracts/deckpilot.github/manifest.json");

    fn manifest(text: &str) -> Manifest {
        let manifest = Manifest::from_json(text).expect("the manifest parses");
        manifest
            .validate_first_party()
            .expect("the manifest is a valid first-party manifest");
        manifest
    }

    /// A plugin API 1.9 manifest, valid only as a bundled first-party
    /// plugin (the first-party publisher gate, X12).
    fn bundled_manifest(text: &str) -> Manifest {
        let manifest = Manifest::from_json(text).expect("the manifest parses");
        manifest
            .validate_bundled()
            .expect("the manifest is a valid bundled first-party manifest");
        assert!(
            manifest.validate_first_party().is_err(),
            "{} is valid only as a bundled plugin",
            manifest.id
        );
        manifest
    }

    fn snake_case(key: &str) -> String {
        let mut out = String::with_capacity(key.len() + 4);
        for c in key.chars() {
            if c.is_ascii_uppercase() {
                out.push('_');
                out.push(c.to_ascii_lowercase());
            } else {
                out.push(c);
            }
        }
        out
    }

    /// A manifest parameter or setting as the core's spec, as the agent
    /// converts it (`apps/agent/src/plugins/data.rs` `core_spec`): the
    /// kind's camel-case constraints renamed, and none of them lost.
    fn core_spec(mut json: Value) -> ParameterSpec {
        json.as_object_mut().unwrap().remove("portability");
        let key = json["key"].as_str().unwrap_or_default().to_owned();
        if let Some(Value::Object(kind)) = json.get_mut("kind") {
            *kind = std::mem::take(kind)
                .into_iter()
                .map(|(k, v)| (snake_case(&k), v))
                .collect();
        }
        let spec: ParameterSpec = serde_json::from_value(json.clone())
            .unwrap_or_else(|e| panic!("`{key}` does not convert: {e}"));
        let back = serde_json::to_value(&spec.kind).unwrap();
        for (name, value) in json["kind"].as_object().unwrap() {
            assert!(
                back.get(name).is_some() || *value == Value::Bool(false),
                "`{key}`: the constraint `{name}` is lost"
            );
        }
        spec
    }

    /// A manifest action as the agent registers it
    /// (`apps/agent/src/plugins/engine.rs` `action_type`): every plugin
    /// action is cancellable; it changes the run's project only when its
    /// node declares `changesContext` (plugin API 1.9, with
    /// `projectContext.select`); its controls are the manifest's.
    fn plugin_type(plugin: &str, action: &deckpilot_plugin_manifest::Action) -> ActionType {
        let parameters = action
            .parameters
            .iter()
            .map(|p| match &p.kind {
                deckpilot_plugin_manifest::ParameterKind::Resource { kinds } => {
                    resource_spec(p, kinds)
                }
                _ => core_spec(serde_json::to_value(p).unwrap()),
            })
            .collect();
        let mut node: NodeSpec = action.node.as_ref().map_or_else(NodeSpec::default, |n| {
            serde_json::from_value(serde_json::to_value(n).unwrap()).expect("the node converts")
        });
        node.cancellable = true;
        node.changes_context = action
            .node
            .as_ref()
            .and_then(|n| n.changes_context)
            .unwrap_or(false);
        node.timeout_ms = action
            .node
            .as_ref()
            .map_or(30_000, |n| u32::try_from(n.timeout_ms()).unwrap())
            .clamp(1, MAX_TIMEOUT_MS);
        ActionType {
            contexts: None,
            editor_navigation: None,
            title: None,
            id: ActionTypeId::new(format!("{plugin}.{}", action.id)).unwrap(),
            name: action.name.clone(),
            description: action.description.clone(),
            category: action.category.clone(),
            parameters,
            requires_project: action.requires_project.unwrap_or(false),
            deprecated: action.deprecated.unwrap_or(false),
            controls: action
                .controls
                .as_ref()
                .map(|controls| deckpilot_core::ActionControls {
                    bindings: controls.as_sets(),
                }),
            node,
        }
    }

    /// A `resource` parameter (plugin API 1.9) as the agent converts it
    /// (`apps/agent/src/plugins/engine.rs` `resource_spec`): one kind for
    /// the editor when the manifest accepts exactly one the core knows,
    /// else any; no default.
    fn resource_spec(
        parameter: &deckpilot_plugin_manifest::Parameter,
        kinds: &[deckpilot_plugin_manifest::ResourceKind],
    ) -> ParameterSpec {
        use deckpilot_core::ResourceKind as Core;
        use deckpilot_plugin_manifest::ResourceKind as Declared;
        let kind = match kinds {
            [Declared::Directory] => Some(Core::Directory),
            [Declared::Application] => Some(Core::Application),
            [Declared::DockerEnvironment] => Some(Core::DockerEnvironment),
            _ => None,
        };
        ParameterSpec {
            key: parameter.key.clone(),
            label: parameter.label.clone(),
            description: parameter.description.clone(),
            kind: ParameterKind::Resource {
                kind,
                local_path: false,
            },
            required: parameter.required,
            default: None,
        }
    }

    /// `builtin` as the plugin is expected to declare it: under the
    /// plugin's id, without the parameters the alias translates, with
    /// the differences a manifest must have. A parameter that is
    /// required *and* has a default is optional with that default in a
    /// manifest (only optional parameters have defaults there): the agent
    /// fills the default in either way. Every plugin action is
    /// cancellable (the agent can always stop it).
    fn expected(alias: &ActionAlias, builtin: &ActionType) -> ActionType {
        let mut expected = builtin.clone();
        expected.id = alias.target_id();
        expected.parameters.retain(|p| !alias.translates(&p.key));
        for parameter in &mut expected.parameters {
            if parameter.default.is_some() {
                parameter.required = false;
            }
        }
        expected.node.cancellable = true;
        // Manifests declare no controls before plugin API 1.3: the plugin's
        // type gets the legacy default, keys only, which must be what the
        // built-in declares.
        assert_eq!(
            *builtin.effective_controls(),
            deckpilot_core::ActionControls::legacy(),
            "{}",
            builtin.id
        );
        expected.controls = None;
        // Manifests cannot declare contexts yet (planned for plugin API
        // 1.11): the plugin's type keeps the legacy default, all five,
        // which covers whatever the built-in declares.
        expected.contexts = None;
        expected
    }

    fn builtin_types(module: &dyn FeatureModule) -> BTreeMap<String, ActionType> {
        let config = safe_config(module.manifest());
        module
            .action_handlers(&config)
            .iter()
            .map(|h| (h.definition().id.to_string(), h.definition().clone()))
            .collect()
    }

    /// `deckpilot.github` reproduces every action of the built-in
    /// `github` module: §5.3's compatibility rules hold for every alias
    /// (`alias::incompatibilities`, what the registry checks before it
    /// routes a legacy type to the plugin), and beyond them the
    /// definitions are identical but for the documented differences of
    /// [`expected`]. No variables on either side. The settings mirror the
    /// module's but for the two that stay with the built-in.
    #[test]
    fn the_github_plugin_honours_the_builtin_contract() {
        let manifest = manifest(GITHUB_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.github");
        let module = frozen!("github");
        let builtin = builtin_types(&module);

        // Every built-in action has its alias, and every plugin action is
        // the target of one: nothing missing, nothing extra.
        let legacy: BTreeSet<&str> = GITHUB.iter().map(|a| a.legacy).collect();
        assert_eq!(
            legacy,
            builtin.keys().map(String::as_str).collect::<BTreeSet<_>>()
        );
        let plugin: BTreeMap<String, ActionType> = manifest
            .contributes
            .actions()
            .iter()
            .map(|a| {
                let t = plugin_type(manifest.id.as_str(), a);
                (t.id.to_string(), t)
            })
            .collect();
        assert_eq!(
            GITHUB.iter().map(|a| a.target).collect::<BTreeSet<_>>(),
            plugin.keys().map(String::as_str).collect::<BTreeSet<_>>()
        );

        let mut problems = Vec::new();
        for alias in GITHUB {
            let old = &builtin[alias.legacy];
            let new = &plugin[alias.target];
            for problem in alias::incompatibilities(alias, old, new) {
                problems.push(format!("{}: {problem}", alias.legacy));
            }
            // Only the `credential` override is translated, and only where
            // the built-in has it.
            for rule in alias.params {
                let spec = old.parameters.iter().find(|p| p.key == rule.key());
                assert!(
                    matches!(
                        spec,
                        Some(ParameterSpec {
                            kind: ParameterKind::Credential,
                            ..
                        })
                    ),
                    "{}: the rule for `{}` names no credential parameter",
                    alias.legacy,
                    rule.key()
                );
            }
            if *new != expected(alias, old) {
                problems.push(format!(
                    "{}: the definitions differ beyond the documented differences\n  \
                     built-in (as expected of the plugin): {}\n  plugin: {}",
                    alias.legacy,
                    serde_json::to_string(&expected(alias, old)).unwrap(),
                    serde_json::to_string(new).unwrap()
                ));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));

        // Variables: none in the built-in, so none in the plugin (§5.4: a
        // moved variable would need an `ALIASES` entry).
        assert_eq!(module.manifest().variables.len(), 0);
        assert_eq!(manifest.contributes.variables().len(), 0);

        github_settings(&module, &manifest);

        // The cut-over (P9) ships exactly these aliases.
        let shipped: Vec<&ActionAlias> = ACTION_ALIASES
            .iter()
            .filter(|a| a.module == "github")
            .collect();
        assert_eq!(shipped.len(), GITHUB.len(), "the shipped github block");
        for alias in GITHUB {
            let found = shipped
                .iter()
                .find(|a| a.legacy == alias.legacy)
                .unwrap_or_else(|| panic!("{} has no alias", alias.legacy));
            assert_eq!(**found, *alias, "{}", alias.legacy);
        }
    }

    /// The plugin's settings are the module's, key for key, with the same
    /// kind, default and portability, except the credential (the plugin's
    /// credential slot `token`, filled by the migration's credential
    /// import) and the private-network switch (G3; a computer with it on
    /// keeps the built-in, `not_eligible`).
    fn github_settings(module: &Frozen, manifest: &Manifest) {
        let config = &module.manifest().config;
        let scopes = &module.manifest().portability.settings;
        let mut kept = Vec::new();
        for setting in manifest.contributes.settings() {
            let spec = core_spec(serde_json::to_value(setting).unwrap());
            let old = config
                .iter()
                .find(|c| c.key == spec.key)
                .unwrap_or_else(|| panic!("setting `{}` is not the module's", spec.key));
            assert_eq!(spec.kind, old.kind, "{}", spec.key);
            assert_eq!(spec.default, old.default, "{}", spec.key);
            assert_eq!(spec.required, old.required, "{}", spec.key);
            let portable = matches!(
                setting.portability,
                Some(deckpilot_plugin_manifest::Portability::Portable)
            );
            assert_eq!(
                portable,
                scopes[&spec.key] == SettingScope::Portable,
                "{}",
                spec.key
            );
            kept.push(spec.key);
        }
        let mut not_kept: Vec<&str> = config
            .iter()
            .map(|c| c.key.as_str())
            .filter(|k| !kept.iter().any(|kept| kept == k))
            .collect();
        not_kept.sort_unstable();
        assert_eq!(not_kept, [github::ALLOW_PRIVATE, github::CREDENTIAL]);
        let slots: Vec<&str> = manifest
            .contributes
            .credentials()
            .iter()
            .map(|c| c.key.as_str())
            .collect();
        assert_eq!(slots, ["token"]);
    }

    /// An alias of a module whose plugin talks to a server the user
    /// enters (`gitlab`, `jira`): as [`github_alias`].
    const fn server_alias(
        module: &'static str,
        plugin: &'static str,
        legacy: &'static str,
        target: &'static str,
        credential: bool,
    ) -> ActionAlias {
        ActionAlias {
            legacy,
            target,
            module,
            plugin,
            since: "0.6.0",
            params: if credential {
                &[ParamRule::DropIfDefault("credential")]
            } else {
                &[]
            },
        }
    }

    /// What [`the_github_plugin_honours_the_builtin_contract`] checks of
    /// the actions and variables, for any module and the aliases its
    /// cut-over will ship: every built-in action has its alias and every
    /// plugin action is the target of one; §5.3's rules hold
    /// (`alias::incompatibilities`); only a `credential` override is
    /// translated; and beyond that the definitions are identical but for
    /// the documented differences of [`expected`]. No variables on either
    /// side. And `ACTION_ALIASES` ships exactly this block.
    fn honours_the_contract(
        aliases: &[ActionAlias],
        manifest: &Manifest,
        module: &dyn FeatureModule,
    ) {
        let builtin = builtin_types(module);
        let legacy: BTreeSet<&str> = aliases.iter().map(|a| a.legacy).collect();
        assert_eq!(
            legacy,
            builtin.keys().map(String::as_str).collect::<BTreeSet<_>>()
        );
        let plugin: BTreeMap<String, ActionType> = manifest
            .contributes
            .actions()
            .iter()
            .map(|a| {
                let t = plugin_type(manifest.id.as_str(), a);
                (t.id.to_string(), t)
            })
            .collect();
        assert_eq!(
            aliases.iter().map(|a| a.target).collect::<BTreeSet<_>>(),
            plugin.keys().map(String::as_str).collect::<BTreeSet<_>>()
        );
        let mut problems = Vec::new();
        for alias in aliases {
            assert_eq!(alias.plugin, manifest.id.as_str());
            assert_eq!(alias.module, module.manifest().id.as_str());
            let old = &builtin[alias.legacy];
            let new = &plugin[alias.target];
            for problem in alias::incompatibilities(alias, old, new) {
                problems.push(format!("{}: {problem}", alias.legacy));
            }
            for rule in alias.params {
                let spec = old.parameters.iter().find(|p| p.key == rule.key());
                assert!(
                    matches!(
                        spec,
                        Some(ParameterSpec {
                            kind: ParameterKind::Credential,
                            ..
                        })
                    ),
                    "{}: the rule for `{}` names no credential parameter",
                    alias.legacy,
                    rule.key()
                );
            }
            // No credential parameter of the built-in is left untranslated.
            for parameter in &old.parameters {
                assert!(
                    parameter.kind != ParameterKind::Credential || alias.translates(&parameter.key),
                    "{}: `{}` is not translated",
                    alias.legacy,
                    parameter.key
                );
            }
            if *new != expected(alias, old) {
                problems.push(format!(
                    "{}: the definitions differ beyond the documented differences\n  \
                     built-in (as expected of the plugin): {}\n  plugin: {}",
                    alias.legacy,
                    serde_json::to_string(&expected(alias, old)).unwrap(),
                    serde_json::to_string(new).unwrap()
                ));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
        assert_eq!(module.manifest().variables.len(), 0);
        assert_eq!(manifest.contributes.variables().len(), 0);

        // The cut-over ships exactly these aliases.
        let name = module.manifest().id.to_string();
        let shipped: Vec<&ActionAlias> =
            ACTION_ALIASES.iter().filter(|a| a.module == name).collect();
        assert_eq!(shipped.len(), aliases.len(), "the shipped {name} block");
        for alias in aliases {
            let found = shipped
                .iter()
                .find(|a| a.legacy == alias.legacy)
                .unwrap_or_else(|| panic!("{} has no alias", alias.legacy));
            assert_eq!(**found, *alias, "{}", alias.legacy);
        }
    }

    /// The plugin's settings are the module's, key for key, with the same
    /// kind, default, `required` and portability, except `not_kept` (the
    /// module's settings the plugin has another form for), in order.
    fn mirrors_the_settings(module: &dyn FeatureModule, manifest: &Manifest, not_kept: &[&str]) {
        let config = &module.manifest().config;
        let scopes = &module.manifest().portability.settings;
        let mut kept = Vec::new();
        for setting in manifest.contributes.settings() {
            let spec = core_spec(serde_json::to_value(setting).unwrap());
            let old = config
                .iter()
                .find(|c| c.key == spec.key)
                .unwrap_or_else(|| panic!("setting `{}` is not the module's", spec.key));
            assert_eq!(spec.kind, old.kind, "{}", spec.key);
            assert_eq!(spec.default, old.default, "{}", spec.key);
            assert_eq!(spec.required, old.required, "{}", spec.key);
            assert_eq!(spec.label, old.label, "{}", spec.key);
            let portable = matches!(
                setting.portability,
                Some(deckpilot_plugin_manifest::Portability::Portable)
            );
            assert_eq!(
                portable,
                scopes[&spec.key] == SettingScope::Portable,
                "{}",
                spec.key
            );
            kept.push(spec.key);
        }
        let mut left: Vec<&str> = config
            .iter()
            .map(|c| c.key.as_str())
            .filter(|k| !kept.iter().any(|kept| kept == k))
            .collect();
        left.sort_unstable();
        assert_eq!(left, not_kept);
    }

    /// The aliases the GitLab cut-over (P11) added to `ACTION_ALIASES`,
    /// written out again so a change to the shipped block shows here: as
    /// GitHub's, the per-action
    /// `credential` override is dropped when it names the module's
    /// credential, and `gitlab.open` has none.
    const GITLAB: &[ActionAlias] = &[
        gitlab_alias("gitlab.current-user", "deckpilot.gitlab.current-user", true),
        gitlab_alias("gitlab.project", "deckpilot.gitlab.project", true),
        gitlab_alias(
            "gitlab.merge-requests",
            "deckpilot.gitlab.merge-requests",
            true,
        ),
        gitlab_alias(
            "gitlab.review-requests",
            "deckpilot.gitlab.review-requests",
            true,
        ),
        gitlab_alias("gitlab.pipeline", "deckpilot.gitlab.pipeline", true),
        gitlab_alias("gitlab.open", "deckpilot.gitlab.open", false),
    ];
    const _: () = alias::assert_valid(GITLAB);

    const fn gitlab_alias(
        legacy: &'static str,
        target: &'static str,
        credential: bool,
    ) -> ActionAlias {
        server_alias("gitlab", "deckpilot.gitlab", legacy, target, credential)
    }

    const GITLAB_MANIFEST: &str =
        include_str!("../../../plugins/first-party/contracts/deckpilot.gitlab/manifest.json");

    /// `deckpilot.gitlab` reproduces every action of the built-in `gitlab`
    /// module. Its settings mirror the module's but for the credential
    /// (the plugin's slot `token`) and the private-network switch (the
    /// user's consent to a private server, per server, instead). The API
    /// URL is a server the user enters: its setting is the plugin's one
    /// user-origin slot, the token is bound to it, and pages open on it.
    #[test]
    fn the_gitlab_plugin_honours_the_builtin_contract() {
        let manifest = manifest(GITLAB_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.gitlab");
        let module = frozen!("gitlab");
        honours_the_contract(GITLAB, &manifest, &module);
        mirrors_the_settings(
            &module,
            &manifest,
            &[gitlab::ALLOW_PRIVATE, gitlab::CREDENTIAL],
        );
        entered_server(&manifest, gitlab::API_URL, "token", &["gitlab.com"]);
    }

    /// The plugin reaches only `hosts` and the server the user enters in
    /// `setting` (with a path, possibly on a private network, each with
    /// the user's own consent), reads only (`GET`), sends its one
    /// credential `slot` only there, and opens pages only there.
    fn entered_server(manifest: &Manifest, setting: &str, slot: &str, hosts: &[&str]) {
        use deckpilot_plugin_manifest::{HttpMethod, Permission};
        let hosts: Vec<String> = hosts.iter().map(|h| (*h).to_owned()).collect();
        assert_eq!(
            manifest.permissions.len(),
            3,
            "network, credentials, openUrl"
        );
        for permission in &manifest.permissions {
            match permission {
                Permission::Network {
                    hosts: declared,
                    methods,
                    private_network,
                    user_origins,
                    ..
                } => {
                    assert_eq!(*declared, hosts);
                    assert_eq!(methods.as_deref(), Some(&[HttpMethod::Get][..]));
                    assert_eq!(*private_network, None);
                    let slots = user_origins.as_deref().unwrap_or_default();
                    assert_eq!(slots.len(), 1);
                    assert_eq!(slots[0].setting, setting);
                    assert_eq!(slots[0].methods, None);
                    assert!(slots[0].path_prefix() && slots[0].private_network());
                }
                Permission::Credentials { refs, .. } => assert_eq!(refs, &[slot.to_owned()]),
                Permission::OpenUrl {
                    hosts: declared,
                    user_origins,
                    ..
                } => {
                    assert_eq!(*declared, hosts);
                    assert_eq!(user_origins.as_deref(), Some(&[setting.to_owned()][..]));
                }
                other => panic!("an unexpected permission: {other:?}"),
            }
        }
        let slots = manifest.contributes.credentials();
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].key, slot);
        assert_eq!(slots[0].hosts, hosts);
        assert_eq!(slots[0].user_origin.as_deref(), Some(setting));
    }

    /// The aliases the Jira cut-over (P11) added to `ACTION_ALIASES`,
    /// written out again: the per-action `credential`
    /// override is dropped when it names the module's credential, and
    /// `jira.open` has none.
    const JIRA: &[ActionAlias] = &[
        jira_alias("jira.myself", "deckpilot.jira.myself", true),
        jira_alias("jira.issue", "deckpilot.jira.issue", true),
        jira_alias("jira.issues", "deckpilot.jira.issues", true),
        jira_alias("jira.open", "deckpilot.jira.open", false),
    ];
    const _: () = alias::assert_valid(JIRA);

    const fn jira_alias(
        legacy: &'static str,
        target: &'static str,
        credential: bool,
    ) -> ActionAlias {
        server_alias("jira", "deckpilot.jira", legacy, target, credential)
    }

    const JIRA_MANIFEST: &str =
        include_str!("../../../plugins/first-party/contracts/deckpilot.jira/manifest.json");

    /// `deckpilot.jira` reproduces every action of the built-in `jira`
    /// module. Its settings mirror the module's but for the credential
    /// (the plugin's slot `credential`) and the private-network switch
    /// (the user's consent to a private site instead). Jira has no fixed
    /// host: the site is a server the user enters, the plugin's one
    /// user-origin slot, the credential is bound to it and pages open on
    /// it; the plugin declares no host of its own.
    #[test]
    fn the_jira_plugin_honours_the_builtin_contract() {
        let manifest = manifest(JIRA_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.jira");
        let module = frozen!("jira");
        honours_the_contract(JIRA, &manifest, &module);
        mirrors_the_settings(&module, &manifest, &[jira::ALLOW_PRIVATE, jira::CREDENTIAL]);
        entered_server(&manifest, jira::SITE_URL, "credential", &[]);
    }

    const NOTIFICATIONS_MANIFEST: &str = include_str!(
        "../../../plugins/first-party/contracts/deckpilot.notifications/manifest.json"
    );

    /// `deckpilot.notifications` (P10, the first plugin of the default
    /// set) reproduces both actions of the built-in `notifications`
    /// module, from the shipped alias block: §5.3's rules hold, and beyond
    /// them the definitions are identical but for the documented
    /// differences of [`expected`]. No variables on either side; the
    /// settings are the module's, key for key, and the manifest's
    /// `notifications` permission routes by exactly them (G9). The only
    /// permission is the low-tier `notifications`, so seeding enables it
    /// (§4.2).
    #[test]
    fn the_notifications_plugin_honours_the_builtin_contract() {
        let manifest = manifest(NOTIFICATIONS_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.notifications");
        let module = notifications::NotificationsModule::new();
        let builtin = builtin_types(&module);
        let aliases: Vec<&ActionAlias> = ACTION_ALIASES
            .iter()
            .filter(|a| a.module == notifications::MODULE_ID)
            .collect();
        assert_eq!(
            aliases.iter().map(|a| a.legacy).collect::<BTreeSet<_>>(),
            builtin.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            "every built-in action has its alias"
        );
        let plugin: BTreeMap<String, ActionType> = manifest
            .contributes
            .actions()
            .iter()
            .map(|a| {
                let t = plugin_type(manifest.id.as_str(), a);
                (t.id.to_string(), t)
            })
            .collect();
        assert_eq!(
            aliases.iter().map(|a| a.target).collect::<BTreeSet<_>>(),
            plugin.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            "every plugin action is the target of an alias"
        );
        let mut problems = Vec::new();
        for alias in &aliases {
            assert_eq!(alias.plugin, "deckpilot.notifications");
            assert_eq!(alias.params, &[], "nothing needs a translation");
            let old = &builtin[alias.legacy];
            let new = &plugin[alias.target];
            for problem in alias::incompatibilities(alias, old, new) {
                problems.push(format!("{}: {problem}", alias.legacy));
            }
            // The legacy id keeps every context the built-in declares.
            for problem in alias::context_incompatibilities(old, new) {
                problems.push(format!("{}: {problem}", alias.legacy));
            }
            if *new != expected(alias, old) {
                problems.push(format!(
                    "{}: the definitions differ beyond the documented differences\n  \
                     built-in (as expected of the plugin): {}\n  plugin: {}",
                    alias.legacy,
                    serde_json::to_string(&expected(alias, old)).unwrap(),
                    serde_json::to_string(new).unwrap()
                ));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
        assert_eq!(module.manifest().variables.len(), 0);
        assert_eq!(manifest.contributes.variables().len(), 0);

        // The settings: the module's, key for key, kind, default and
        // portability.
        let config = &module.manifest().config;
        let scopes = &module.manifest().portability.settings;
        let declared = manifest.contributes.settings();
        assert_eq!(
            declared.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
            config.iter().map(|c| c.key.as_str()).collect::<Vec<_>>()
        );
        for setting in declared {
            let spec = core_spec(serde_json::to_value(setting).unwrap());
            let old = config.iter().find(|c| c.key == spec.key).unwrap();
            assert_eq!(spec, *old, "{}", spec.key);
            let portable = matches!(
                setting.portability,
                Some(deckpilot_plugin_manifest::Portability::Portable)
            );
            assert_eq!(
                portable,
                scopes[&spec.key] == SettingScope::Portable,
                "{}",
                spec.key
            );
        }
        // Routed by the agent through exactly these settings.
        let routing = manifest
            .notification_routing()
            .expect("the notifications permission routes");
        assert_eq!(
            routing.members(),
            [
                ("desktop", notifications::DESKTOP),
                ("statusBar", notifications::STATUS_BAR),
                ("minimumSeverity", notifications::MINIMUM_SEVERITY),
            ]
        );
        // One permission, the low-tier `notifications`, and nothing else.
        assert_eq!(
            manifest
                .permissions
                .iter()
                .map(deckpilot_plugin_manifest::Permission::kind)
                .collect::<Vec<_>>(),
            [deckpilot_plugin_manifest::PermissionKind::Notifications]
        );
    }

    const GIT_MANIFEST: &str =
        include_str!("../../../plugins/first-party/contracts/deckpilot.git/manifest.json");
    const DOCKER_MANIFEST: &str =
        include_str!("../../../plugins/first-party/contracts/deckpilot.docker/manifest.json");
    const WORKSPACE_MANIFEST: &str =
        include_str!("../../../plugins/first-party/contracts/deckpilot.workspace/manifest.json");
    const PROJECTS_MANIFEST: &str =
        include_str!("../../../plugins/first-party/contracts/deckpilot.projects/manifest.json");

    /// What the extraction's cut-over (WP-C1) checks of a module and its
    /// plugin, from the shipped block of `ACTION_ALIASES`: every built-in
    /// action has its alias and every plugin action is the target of one;
    /// §5.3's rules hold under the alias's parameter rules
    /// (`alias::incompatibilities`, which the agent's health check and the
    /// registry check before routing); each rule names what it claims (a
    /// `Keep` a resource on both sides, a `Rename` the built-in's key and
    /// the plugin's, an `Unsupported` a parameter both declare); no
    /// built-in parameter is lost, none is a credential; and the plugin's
    /// settings are the module's but for `not_kept` (the host's or a
    /// grant's now). `added` names the plugin's actions that came after
    /// the extraction (no built-in had them, so no alias targets them).
    #[allow(clippy::too_many_lines)] // One contract, check by check.
    fn honours_the_extraction_contract(
        manifest: &Manifest,
        module: &dyn FeatureModule,
        not_kept: &[&str],
        added: &[&str],
    ) -> Vec<&'static ActionAlias> {
        let name = module.manifest().id.to_string();
        let aliases: Vec<&'static ActionAlias> =
            ACTION_ALIASES.iter().filter(|a| a.module == name).collect();
        let builtin = builtin_types(module);
        assert_eq!(
            aliases.iter().map(|a| a.legacy).collect::<BTreeSet<_>>(),
            builtin.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            "every built-in action of {name} has its alias"
        );
        let plugin: BTreeMap<String, ActionType> = manifest
            .contributes
            .actions()
            .iter()
            .map(|a| {
                let t = plugin_type(manifest.id.as_str(), a);
                (t.id.to_string(), t)
            })
            .collect();
        for id in added {
            assert!(
                plugin.contains_key(*id),
                "{id} is not an action of {}",
                manifest.id
            );
        }
        assert_eq!(
            aliases.iter().map(|a| a.target).collect::<BTreeSet<_>>(),
            plugin
                .keys()
                .map(String::as_str)
                .filter(|id| !added.contains(id))
                .collect::<BTreeSet<_>>(),
            "every action of {} but the later ones is the target of an alias",
            manifest.id
        );
        let mut problems = Vec::new();
        for alias in &aliases {
            assert_eq!(alias.plugin, manifest.id.as_str());
            assert_eq!(alias.since, "0.10.0", "{}", alias.legacy);
            let old = &builtin[alias.legacy];
            let new = &plugin[alias.target];
            for problem in alias::incompatibilities(alias, old, new) {
                problems.push(format!("{}: {problem}", alias.legacy));
            }
            let find =
                |t: &ActionType, key: &str| t.parameters.iter().find(|p| p.key == key).cloned();
            for rule in alias.params {
                let (legacy, plugin_key) = (rule.key(), rule.plugin_key().unwrap());
                let (before, after) = (find(old, legacy), find(new, plugin_key));
                assert!(
                    before.is_some() && after.is_some(),
                    "{}: the rule {rule:?} names `{legacy}` of the built-in and `{plugin_key}` \
                     of the plugin",
                    alias.legacy
                );
                match rule {
                    ParamRule::Keep(_) => {
                        assert!(
                            matches!(
                                before.as_ref().unwrap().kind,
                                ParameterKind::Resource { .. }
                            ) && matches!(after.unwrap().kind, ParameterKind::Resource { .. }),
                            "{}: `{legacy}` is kept as a resource",
                            alias.legacy
                        );
                        // The manifest accepts the built-in's kind (the
                        // core sees several kinds as any).
                        if let ParameterKind::Resource {
                            kind: Some(kind), ..
                        } = before.unwrap().kind
                        {
                            let declared = declared_kinds(manifest, alias.target, plugin_key);
                            assert!(
                                declared.contains(&kind),
                                "{}: `{legacy}` accepts {kind:?} ({declared:?})",
                                alias.legacy
                            );
                        }
                    }
                    ParamRule::Rename(from, to) => {
                        assert_ne!(from, to);
                        assert!(
                            find(new, from).is_none(),
                            "{}: `{from}` is gone",
                            alias.legacy
                        );
                    }
                    ParamRule::Unsupported(_) => {}
                    // A bound narrower than the built-in's, which the
                    // plugin declares as its own maximum.
                    ParamRule::AtMost(_, most) => {
                        let (
                            ParameterKind::Integer { max: old_max, .. },
                            ParameterKind::Integer { max: new_max, .. },
                        ) = (
                            &before.as_ref().unwrap().kind,
                            &after.as_ref().unwrap().kind,
                        )
                        else {
                            panic!("{}: `{legacy}` is capped as an integer", alias.legacy);
                        };
                        assert!(
                            old_max.is_none_or(|max| max > *most),
                            "{}: `{legacy}` is narrower than the built-in's",
                            alias.legacy
                        );
                        assert_eq!(*new_max, Some(*most), "{}: `{legacy}`", alias.legacy);
                    }
                    ParamRule::DropIfDefault(_) => {
                        panic!("{}: the extraction drops nothing", alias.legacy)
                    }
                }
            }
            for parameter in &old.parameters {
                assert_ne!(
                    parameter.kind,
                    ParameterKind::Credential,
                    "{}: `{}`",
                    alias.legacy,
                    parameter.key
                );
                // Every resource parameter of the built-in is kept.
                if matches!(parameter.kind, ParameterKind::Resource { .. }) {
                    assert!(
                        matches!(alias.rule(&parameter.key), Some(ParamRule::Keep(_))),
                        "{}: the resource `{}` has a `Keep` rule",
                        alias.legacy,
                        parameter.key
                    );
                }
            }
            assert_eq!(new.deprecated, old.deprecated, "{}", alias.legacy);
        }
        mirrors_extracted_settings(module, manifest, not_kept, &mut problems);
        // No gap: the agent's health check before a cut-over finds none.
        assert_eq!(
            problems,
            Vec::<String>::new(),
            "the contract of {} differs from its built-in's",
            manifest.id
        );
        aliases
    }

    /// The plugin's settings are the module's but for `not_kept`, with the
    /// same kind, default, `required` and portability (labels may be the
    /// plugin's translations); what differs, in `problems`.
    fn mirrors_extracted_settings(
        module: &dyn FeatureModule,
        manifest: &Manifest,
        not_kept: &[&str],
        problems: &mut Vec<String>,
    ) {
        let config = &module.manifest().config;
        let scopes = &module.manifest().portability.settings;
        let mut kept = Vec::new();
        for setting in manifest.contributes.settings() {
            let spec = core_spec(serde_json::to_value(setting).unwrap());
            let old = config
                .iter()
                .find(|c| c.key == spec.key)
                .unwrap_or_else(|| panic!("setting `{}` is not the module's", spec.key));
            for (field, same) in [
                ("kind", spec.kind == old.kind),
                ("default", spec.default == old.default),
                ("required", spec.required == old.required),
            ] {
                if !same {
                    problems.push(format!("setting `{}`: the {field} differs", spec.key));
                }
            }
            let portable = matches!(
                setting.portability,
                Some(deckpilot_plugin_manifest::Portability::Portable)
            );
            assert_eq!(
                portable,
                scopes[&spec.key] == SettingScope::Portable,
                "{}",
                spec.key
            );
            kept.push(spec.key);
        }
        let mut left: Vec<&str> = config
            .iter()
            .map(|c| c.key.as_str())
            .filter(|k| !kept.iter().any(|kept| kept == k))
            .collect();
        left.sort_unstable();
        assert_eq!(left, not_kept, "{}", manifest.id);
    }

    /// `deckpilot.git` replaces the built-in `git`: `repository` kept as a
    /// resource handle, `project_id` its `projectId`, `application` of
    /// `open-repository` kept. `gitExecutable` is the host's (`tool.run`),
    /// not the plugin's.
    #[test]
    fn the_git_plugin_honours_the_builtin_contract() {
        let manifest = bundled_manifest(GIT_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.git");
        let aliases =
            honours_the_extraction_contract(&manifest, &frozen!("git"), &[git::EXECUTABLE], &[]);
        assert_eq!(aliases.len(), 6);
        assert_eq!(module_variables(&frozen!("git")), 0);
        assert_eq!(manifest.contributes.variables().len(), 0);
    }

    /// `deckpilot.docker` replaces the built-in `docker`: `compose` kept,
    /// `project_id` its `projectId`, `projectName` declared but never
    /// honoured (the host pins the Compose project; a value is refused,
    /// never dropped). `dockerExecutable` and `context` are the host's,
    /// `allowStateChanges` is the `tools:docker:modify` grant.
    #[test]
    fn the_docker_plugin_honours_the_builtin_contract() {
        let manifest = bundled_manifest(DOCKER_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.docker");
        let aliases = honours_the_extraction_contract(
            &manifest,
            &frozen!("docker"),
            &[
                docker::ALLOW_STATE_CHANGES,
                docker::CONTEXT,
                docker::EXECUTABLE,
            ],
            &[],
        );
        let refused: Vec<&str> = aliases
            .iter()
            .filter(|a| a.params.contains(&ParamRule::Unsupported("projectName")))
            .map(|a| a.legacy)
            .collect();
        assert_eq!(
            refused,
            [
                "docker.compose-status",
                "docker.compose-up",
                "docker.compose-down",
                "docker.compose-restart",
                "docker.logs",
            ]
        );
        assert_eq!(manifest.contributes.variables().len(), 0);
    }

    /// `deckpilot.workspace` replaces the built-in `workspace`: the
    /// editor, folder and browser resources kept; no settings.
    #[test]
    fn the_workspace_plugin_honours_the_builtin_contract() {
        let manifest = bundled_manifest(WORKSPACE_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.workspace");
        let aliases = honours_the_extraction_contract(&manifest, &frozen!("workspace"), &[], &[]);
        assert_eq!(aliases.len(), 3);
        assert_eq!(manifest.contributes.variables().len(), 0);
    }

    /// `deckpilot.projects` replaces the built-in `projects`: `project_id`
    /// its `projectId`, the deprecated `next`, `previous` and `active`
    /// same-name deprecated actions, `wrapAround` the plugin's; and its
    /// host-published variables are the module's `projects.current.*`
    /// (`MODULE_VARIABLE_ALIASES`, WP-C2).
    #[test]
    fn the_projects_plugin_honours_the_builtin_contract() {
        let manifest = bundled_manifest(PROJECTS_MANIFEST);
        assert_eq!(manifest.id.as_str(), "deckpilot.projects");
        let module = frozen!("projects");
        // 0.3.0's `open-repository` (plugin API 1.13) came after the
        // extraction: no built-in had it.
        let aliases = honours_the_extraction_contract(
            &manifest,
            &module,
            &[],
            &["deckpilot.projects.open-repository"],
        );
        assert_eq!(aliases.len(), 9);
        let declared: BTreeSet<String> = module
            .manifest()
            .variables
            .iter()
            .map(|v| v.id.to_string())
            .collect();
        let moved: BTreeSet<String> = deckpilot_core::variables::MODULE_VARIABLE_ALIASES
            .iter()
            .filter(|a| a.moved)
            .map(|a| a.legacy.to_owned())
            .collect();
        assert_eq!(declared, moved, "every variable of the module moved");
        let plugin: BTreeSet<String> = manifest
            .contributes
            .variables()
            .iter()
            .map(|v| format!("plugins.deckpilot.projects.{}", v.id))
            .collect();
        let canonical: BTreeSet<String> = deckpilot_core::variables::MODULE_VARIABLE_ALIASES
            .iter()
            .filter(|a| a.moved)
            .map(|a| {
                assert_eq!(a.plugin, "deckpilot.projects");
                a.canonical.to_owned()
            })
            .collect();
        assert!(
            plugin.is_superset(&canonical),
            "the plugin declares every moved variable"
        );
        // The short spellings of plugin API 1.12 (the repositories) name
        // what the plugin may declare from 0.2.0 on; nothing else.
        let every: BTreeSet<String> = deckpilot_core::variables::MODULE_VARIABLE_ALIASES
            .iter()
            .map(|a| a.canonical.to_owned())
            .collect();
        assert!(plugin.is_subset(&every), "{plugin:?}");
    }

    /// The core kinds a manifest's resource parameter accepts.
    fn declared_kinds(
        manifest: &Manifest,
        target: &str,
        key: &str,
    ) -> Vec<deckpilot_core::ResourceKind> {
        use deckpilot_core::ResourceKind as Core;
        use deckpilot_plugin_manifest::ResourceKind as Declared;
        let action = manifest
            .contributes
            .actions()
            .iter()
            .find(|a| format!("{}.{}", manifest.id, a.id) == target)
            .unwrap();
        let parameter = action.parameters.iter().find(|p| p.key == key).unwrap();
        let deckpilot_plugin_manifest::ParameterKind::Resource { kinds } = &parameter.kind else {
            return Vec::new();
        };
        kinds
            .iter()
            .filter_map(|kind| match kind {
                Declared::Directory => Some(Core::Directory),
                Declared::Application => Some(Core::Application),
                Declared::DockerEnvironment => Some(Core::DockerEnvironment),
                Declared::File => None,
            })
            .collect()
    }

    fn module_variables(module: &dyn FeatureModule) -> usize {
        module.manifest().variables.len()
    }

    /// The comparison finds what it claims to find.
    #[test]
    fn the_github_contract_check_finds_differences() {
        let manifest = manifest(GITHUB_MANIFEST);
        let module = frozen!("github");
        let builtin = builtin_types(&module);
        let action = manifest
            .contributes
            .actions()
            .iter()
            .find(|a| a.id == "pull-requests")
            .unwrap();
        let alias = &GITHUB[2];
        let old = &builtin[alias.legacy];
        let mut new = plugin_type(manifest.id.as_str(), action);
        assert_eq!(new, expected(alias, old));
        new.parameters.retain(|p| p.key != "filter");
        new.node.outputs[2].sensitive = false;
        new.node.timeout_ms = 1_000;
        assert_eq!(
            alias::incompatibilities(alias, old, &new),
            [
                "parameter `filter` is missing",
                "output `items` has another `sensitive` flag",
                "the node's timeout is shorter",
            ]
        );
        let mut relabeled = plugin_type(manifest.id.as_str(), action);
        relabeled.node.outputs[0].label = "Count".into();
        assert_eq!(
            alias::incompatibilities(alias, old, &relabeled),
            Vec::<String>::new()
        );
        assert_ne!(relabeled, expected(alias, old));
    }
}

/// The built-in action types that step once per event (a key, or a
/// dial's detent or press); every other built-in is keys only
/// (`docs/device-controls.md`).
const STEP_ACTIONS: &[&str] = &["deck.brightness", "deck.next-page", "deck.previous-page"];

/// Every built-in action type declares its controls: none relies on the
/// legacy default of types without a declaration. Every declaration is
/// valid and keeps every key input, so key bindings saved before
/// declarations stay compatible; encoders are declared only for the
/// actions that step once per event, touch zones for none.
#[test]
fn every_builtin_action_declares_its_controls() {
    use deckpilot_core::{ActionControls, KEY_INPUTS};
    use deckpilot_device::ControlKind;

    let launcher = Arc::new(RecordingLauncher::new());
    let mut table = BTreeMap::new();
    for module in modules(&launcher) {
        let config = safe_config(module.manifest());
        for handler in module.action_handlers(&config) {
            let definition = handler.definition();
            let id = definition.id.to_string();
            let controls = definition
                .controls
                .clone()
                .unwrap_or_else(|| panic!("{id} declares no controls"));
            assert_eq!(controls.issues(), Vec::<String>::new(), "{id}");
            let keys = controls.inputs(ControlKind::Key).expect("keys");
            assert!(KEY_INPUTS.iter().all(|i| keys.contains(i)), "{id}");
            assert!(controls.inputs(ControlKind::TouchZone).is_none(), "{id}");
            let expected = if STEP_ACTIONS.contains(&id.as_str()) {
                ActionControls::keys_and_steps()
            } else {
                ActionControls::keys()
            };
            assert_eq!(controls, expected, "{id}");
            table.insert(id, controls);
        }
    }
    // Every step action exists.
    for id in STEP_ACTIONS {
        assert!(table.contains_key(*id), "{id}");
    }
    // The registries the agent and the app build, on every platform, hold
    // only declared types.
    for os in [Os::Linux, Os::MacOs, Os::Windows, Os::Other] {
        let mut registry = builtin(os);
        for info in registry.modules() {
            let _ = registry.set_enabled(&info.manifest.id, true);
        }
        for definition in registry.action_registry().action_types() {
            assert!(
                definition.controls.is_some(),
                "{} on {os:?} declares no controls",
                definition.id
            );
        }
    }
    assert!(table.len() > 25, "{} built-in action types", table.len());
}

/// Where each built-in action makes sense (`docs/action-contexts.md`):
/// deck requests on keys and gestures, waits, logs and queries as steps
/// and nodes, monitors as displays and nodes, the run summary in graphs.
const CONTEXTS: &[(&str, &[ActionContext])] = {
    use ActionContext::{Display, Gesture, Key, Sequence, Workflow};
    const KEYS: &[ActionContext] = &[Key, Gesture];
    const STEPS: &[ActionContext] = &[Sequence, Workflow];
    const ANYWHERE: &[ActionContext] = &[Key, Gesture, Sequence, Workflow];
    const MONITOR: &[ActionContext] = &[Display, Workflow];
    &[
        ("general.log", STEPS),
        ("general.wait", STEPS),
        ("general.delay", STEPS),
        ("deck.next-page", KEYS),
        ("deck.previous-page", KEYS),
        ("deck.switch-profile", KEYS),
        ("deck.brightness", KEYS),
        ("deck.random", KEYS),
        ("deck.switch-layout", KEYS),
        ("deck.previous-layout", KEYS),
        ("deck.meeting-ended", KEYS),
        ("deck.multi-switch", &[Key, Gesture, Display]),
        ("deck.page-indicator", &[Display]),
        ("system.open-app", ANYWHERE),
        ("system.close-app", ANYWHERE),
        ("system.open-url", ANYWHERE),
        ("system.open-file", ANYWHERE),
        ("system.open-directory", ANYWHERE),
        ("system.run-command", ANYWHERE),
        ("terminal.run", ANYWHERE),
        ("key-effects.set", ANYWHERE),
        ("key-effects.clear", ANYWHERE),
        ("http.request", ANYWHERE),
        ("notifications.show", ANYWHERE),
        ("system.process-status", STEPS),
        ("http.health-check", STEPS),
        ("system.cpu", MONITOR),
        ("system.memory", MONITOR),
        ("system.network", MONITOR),
        ("system.disk", MONITOR),
        ("notifications.workflow-summary", &[Workflow]),
    ]
};

/// Built-ins whose live face the agent draws itself rather than through
/// `state_policy` or `decorate_face`: the Multi Action Switch's state
/// (`apps/agent/src/service/switch.rs`).
const AGENT_DRAWN_FACES: &[&str] = &["deck.multi-switch"];

#[test]
fn every_builtin_action_declares_its_contexts() {
    use deckpilot_core::KeyFace;

    let launcher = Arc::new(RecordingLauncher::new());
    let mut seen = Vec::new();
    for module in modules(&launcher) {
        let config = safe_config(module.manifest());
        for handler in module.action_handlers(&config) {
            let definition = handler.definition();
            let id = definition.id.to_string();
            let contexts = definition
                .contexts
                .clone()
                .unwrap_or_else(|| panic!("{id} declares no contexts"));
            // Valid with its controls, which contexts leave as they were.
            assert_eq!(definition.context_issues(), Vec::<String>::new(), "{id}");
            let expected = CONTEXTS
                .iter()
                .find(|(listed, _)| *listed == id)
                .unwrap_or_else(|| panic!("{id} is not in the table"))
                .1;
            assert_eq!(contexts.to_vec(), expected, "{id}");
            // `display` needs a live face.
            if contexts.contains(ActionContext::Display) {
                let parameters = definition
                    .normalize(&ActionParameters::new())
                    .unwrap_or_default();
                let face = KeyFace::empty();
                let live = handler.state_policy(&parameters).is_some()
                    || handler.decorate_face(face.clone(), &parameters, "", None) != face
                    || AGENT_DRAWN_FACES.contains(&id.as_str());
                assert!(live, "{id} declares `display` without a live face");
            }
            seen.push(id);
        }
    }
    seen.sort();
    let mut listed: Vec<String> = CONTEXTS.iter().map(|(id, _)| (*id).to_owned()).collect();
    listed.sort();
    assert_eq!(seen, listed);
    // The registries the agent and the app build, on every platform, hold
    // only types that declare contexts; Wait (replaced by Delay) and Open
    // folder (replaced by Open, docs/system-actions.md) are deprecated,
    // hidden from new actions, and still run.
    for os in [Os::Linux, Os::MacOs, Os::Windows, Os::Other] {
        let mut registry = builtin(os);
        for info in registry.modules() {
            let _ = registry.set_enabled(&info.manifest.id, true);
        }
        let actions = registry.action_registry();
        for definition in actions.action_types() {
            assert!(
                definition.contexts.is_some(),
                "{} on {os:?} declares no contexts",
                definition.id
            );
            assert_eq!(
                definition.deprecated,
                [general::WAIT, system::actions::OPEN_DIRECTORY].contains(&definition.id.as_str()),
                "{}",
                definition.id
            );
        }
        assert!(actions.definition(&general::wait_id()).is_some());
        assert!(
            actions
                .definition(&system::actions::id(system::actions::OPEN_DIRECTORY))
                .is_some()
        );
    }
}
