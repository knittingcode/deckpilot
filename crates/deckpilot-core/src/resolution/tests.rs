use std::collections::BTreeMap;
use std::sync::Arc;

use deckpilot_device::{DeviceId, DeviceModelId};

use super::*;
use crate::testing::with_projects;
use crate::variables::doubles::{FixedProjects, MemoryVariables};
use crate::variables::{
    ReferenceProblem, ScopeKey, VariableDefinition, VariableKey, VariableScope, VariableType,
};
use crate::{
    ActionHandler, ActionInstance, ActionInstanceId, ActionRegistry, ActiveProjectContext,
    CancellationToken, Capability, Engine, ExecutionContext, MachineConfig, ModuleId, OnFailure,
    ParameterSpec, Progress, Workflow,
};

/// The core's variables and stand-ins for the projects and work session
/// modules.
static REGISTRY: std::sync::LazyLock<crate::variables::VariableRegistry> =
    std::sync::LazyLock::new(crate::variables::doubles::builtin_registry);

/// Reports what it received: every parameter in its data, the message as
/// its message and progress, and what its context tells it.
struct Probe(ActionType);

fn probe_type() -> crate::ActionTypeId {
    crate::ActionTypeId::new("test.probe").unwrap()
}

fn spec(key: &str, kind: ParameterKind) -> ParameterSpec {
    ParameterSpec {
        key: key.into(),
        label: key.into(),
        description: None,
        kind,
        required: false,
        default: None,
    }
}

impl Probe {
    fn new() -> Self {
        Self(ActionType {
            contexts: None,
            editor_navigation: None,
            title: None,
            id: probe_type(),
            name: "Probe".into(),
            description: String::new(),
            category: "Test".into(),
            parameters: vec![
                spec(
                    "message",
                    ParameterKind::Text {
                        multiline: false,
                        max_length: Some(100),
                    },
                ),
                spec(
                    "count",
                    ParameterKind::Integer {
                        min: Some(1),
                        max: Some(10),
                    },
                ),
                spec("project", ParameterKind::Project),
                spec(
                    "mode",
                    ParameterKind::Choice {
                        options: vec!["a".into(), "b".into()],
                    },
                ),
                spec("script", ParameterKind::Script),
                spec(
                    "args",
                    ParameterKind::Lines {
                        item_label: None,
                        max_items: None,
                        max_length: None,
                    },
                ),
            ],
            requires_project: false,
            deprecated: false,
            controls: None,
            node: crate::graph::NodeSpec::default(),
        })
    }
}

impl ActionHandler for Probe {
    fn definition(&self) -> &ActionType {
        &self.0
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        assert!(parameters.is_resolved(), "handlers only see literals");
        let message = parameters.text("message").unwrap_or_default().to_owned();
        context.report_progress(None, message.clone());
        let mut result = ActionResult::success(message.clone()).with_data("message", message);
        if let Some(count) = parameters.integer("count") {
            result = result.with_data("count", count.to_string());
        }
        if let Some(project) = parameters.project("project") {
            result = result.with_data("project", project.to_string());
        }
        if let Some(mode) = parameters.text("mode") {
            result = result.with_data("mode", mode);
        }
        if let Some(args) = parameters.text("args") {
            result = result.with_data("args", args);
        }
        if let Some(device) = context.device() {
            result = result.with_data("device", device.to_string());
        }
        if let Some(provenance) = context.provenance().and_then(|p| p.get("message")) {
            result = result.with_data("provenance", format!("{provenance:?}"));
        }
        if let Ok(Some(project)) = context.application_project() {
            result = result.with_data("applicationProject", project.to_string());
        }
        if let Ok(Some(project)) = context.project() {
            result = result.with_data("runProject", project.key.to_string());
        }
        let name = VariableRef::parse("shared.team.name").unwrap();
        let variable = match context.variable(&name) {
            Err(_) => "denied".to_owned(),
            Ok(Resolution::Value {
                value: VariableValue::String(text),
                ..
            }) => text,
            Ok(other) => format!("{other:?}"),
        };
        result
            .with_data("variable", variable)
            .with_data("cancelled", context.is_cancelled().to_string())
    }
}

fn key(text: &str) -> VariableKey {
    VariableKey::new(text).unwrap()
}

fn reference(text: &str) -> ParameterValue {
    ParameterValue::Reference(VariableRef::parse(text).unwrap())
}

fn template(text: &str) -> ParameterValue {
    ParameterValue::Template(text.into())
}

struct Fixture {
    profile: Profile,
    machine: MachineConfig,
}

impl Fixture {
    fn new() -> Self {
        Self {
            profile: with_projects("Work", &["SHOP", "CMR"]),
            machine: MachineConfig::new(Os::Linux),
        }
    }

    fn variables(&self) -> MemoryVariables {
        let profile = self.profile.id;
        let shop = self.profile.projects[0].id;
        MemoryVariables::new(self.profile.clone())
            .define(VariableDefinition::new(
                key("team.name"),
                VariableType::String,
                &[
                    VariableScope::Global,
                    VariableScope::Profile,
                    VariableScope::Project,
                ],
            ))
            .set(
                &key("team.name"),
                ScopeKey::Global,
                VariableValue::String("global".into()),
            )
            .set(
                &key("team.name"),
                ScopeKey::Profile { profile },
                VariableValue::String("profile".into()),
            )
            .set(
                &key("team.name"),
                ScopeKey::Project {
                    profile,
                    project: shop,
                },
                VariableValue::String("shop team".into()),
            )
            .define(VariableDefinition::new(
                key("team.size"),
                VariableType::Integer,
                &[VariableScope::Global],
            ))
            .set(
                &key("team.size"),
                ScopeKey::Global,
                VariableValue::Integer(4),
            )
            .define(VariableDefinition::new(
                key("projects.favorite"),
                VariableType::ProjectId,
                &[VariableScope::Profile],
            ))
            .set(
                &key("projects.favorite"),
                ScopeKey::Profile { profile },
                VariableValue::ProjectId(self.profile.projects[1].id),
            )
            .define(VariableDefinition {
                sensitive: true,
                ..VariableDefinition::new(
                    key("vault.pin"),
                    VariableType::String,
                    &[VariableScope::Global],
                )
            })
            .set(
                &key("vault.pin"),
                ScopeKey::Global,
                VariableValue::String("s3cr3t".into()),
            )
            .define(VariableDefinition::new(
                key("loop.self"),
                VariableType::String,
                &[VariableScope::Global],
            ))
            .set(
                &key("loop.self"),
                ScopeKey::Global,
                VariableValue::String("{{ shared.loop.self }}".into()),
            )
            .define(VariableDefinition::new(
                key("team.lines"),
                VariableType::String,
                &[VariableScope::Global],
            ))
            .set(
                &key("team.lines"),
                ScopeKey::Global,
                VariableValue::String("start\n--evil".into()),
            )
            .deny(key("team.secret"))
    }

    fn engine(&self, capabilities: Option<&[Capability]>) -> Engine {
        let mut registry = ActionRegistry::default();
        match capabilities {
            Some(capabilities) => registry
                .register_for_module(
                    ModuleId::new("test").unwrap(),
                    capabilities,
                    Box::new(Probe::new()),
                )
                .unwrap(),
            None => registry.register(Box::new(Probe::new())).unwrap(),
        }
        let active = FixedProjects(BTreeMap::from([(
            self.profile.id,
            self.profile.projects[0].id,
        )]));
        Engine::new(registry)
            .with_variables(Arc::new(self.variables()))
            .with_projects(Arc::new(active))
            .with_variable_registry(Arc::new(crate::variables::doubles::builtin_registry()))
    }

    fn add(&mut self, parameters: ActionParameters) -> ActionInstanceId {
        let instance = ActionInstance {
            id: ActionInstanceId::new(),
            name: "Probe".into(),
            action_type: probe_type(),
            parameters,
            description: String::new(),
            icon: None,
            label: None,
        };
        let id = instance.id;
        self.profile.actions.push(instance);
        id
    }

    /// Runs a new instance with `parameters` from a key, with `project`
    /// (an index) active, or none.
    fn run(&mut self, parameters: ActionParameters, project: Option<usize>) -> ActionResult {
        let id = self.add(parameters);
        let engine = self.engine(None);
        // A profile with projects always has one active; a context without
        // one is what a profile without projects has.
        let mut context: ActiveProjectContext = serde_json::from_value(serde_json::json!({
            "profileId": self.profile.id,
            "projectId": project.map(|index| self.profile.projects[index].id),
        }))
        .unwrap();
        engine
            .run_action(&self.profile, &self.machine, &mut context, id)
            .unwrap()
    }
}

fn message(value: ParameterValue) -> ActionParameters {
    ActionParameters::new().with("message", value)
}

#[test]
fn literal_parameters_run_exactly_as_before() {
    let mut f = Fixture::new();
    let result = f.run(
        message(ParameterValue::Text("{{ shared.team.name }}".into())),
        Some(0),
    );
    assert!(result.is_success());
    assert_eq!(result.message, "{{ shared.team.name }}");
}

#[test]
fn the_most_specific_scope_wins() {
    let mut f = Fixture::new();
    let shared = || message(reference("shared.team.name"));
    assert_eq!(f.run(shared(), Some(0)).message, "shop team");
    // Another project has no project value: the profile's applies.
    assert_eq!(f.run(shared(), Some(1)).message, "profile");
    assert_eq!(f.run(shared(), None).message, "profile");
}

#[test]
fn whole_value_references_keep_their_type() {
    let mut f = Fixture::new();
    let result = f.run(
        ActionParameters::new()
            .with("count", reference("shared.team.size"))
            .with("project", reference("shared.projects.favorite")),
        None,
    );
    assert!(result.is_success(), "{}", result.message);
    assert_eq!(result.data["count"], "4");
    assert_eq!(result.data["project"], f.profile.projects[1].id.to_string());
    let result = f.run(
        ActionParameters::new().with("project", reference("system.project.current.id")),
        Some(0),
    );
    assert_eq!(result.data["project"], f.profile.projects[0].id.to_string());
}

#[test]
fn legacy_ids_and_canonical_ids_resolve_alike() {
    let mut f = Fixture::new();
    for (legacy, canonical) in [
        ("system.project.current.id", "projects.current.id"),
        ("system.project.current.key", "projects.current.key"),
        ("system.project.current.name", "projects.current.name"),
    ] {
        let old = f.run(message(template(&format!("{{{{ {legacy} }}}}"))), Some(1));
        let new = f.run(
            message(template(&format!("{{{{ {canonical} }}}}"))),
            Some(1),
        );
        assert!(old.is_success(), "{}", old.message);
        assert_eq!(old.message, new.message, "{legacy}");
    }
    // Whole-value references keep the native type for both spellings.
    for text in ["system.project.current.id", "projects.current.id"] {
        let result = f.run(
            ActionParameters::new().with("project", reference(text)),
            Some(0),
        );
        assert_eq!(result.data["project"], f.profile.projects[0].id.to_string());
    }
    // The stored spelling is kept: nothing is rewritten when saved again.
    let stored = serde_json::to_value(reference("system.project.current.key")).unwrap();
    assert_eq!(stored["value"], "system.project.current.key");
    let VariableRef::System(alias) = VariableRef::parse("system.project.current.key").unwrap()
    else {
        panic!("a legacy id");
    };
    assert_eq!(alias.canonical().as_str(), "projects.current.key");
}

#[test]
fn legacy_ids_keep_working_while_their_module_is_disabled() {
    let f = Fixture::new();
    let projects = ModuleId::new("projects").unwrap();
    let mut disabled = crate::variables::doubles::builtin_registry();
    disabled.set_available(&projects, Some("the Projects module is disabled".into()));
    let missing = crate::variables::VariableRegistry::new();
    let context = Invocation::default().context(&f.profile, Some(f.profile.projects[1].id));
    for registry in [&disabled, &missing] {
        let resolver = ContextResolver {
            profile: &f.profile,
            os: Os::Linux,
            shared: &NoSharedVariables,
            outputs: None,
            registry,
            live: &crate::variables::NoLiveState,
            machine: None,
            private_paths: true,
        };
        let resolve = |text: &str| resolver.resolve(&VariableRef::parse(text).unwrap(), &context);
        // As on main: the core resolves the project in the context.
        for (variable, value) in [
            (
                SystemVariable::ProjectCurrentKey,
                "system.project.current.key",
            ),
            (
                SystemVariable::ProjectCurrentName,
                "system.project.current.name",
            ),
            (
                SystemVariable::ProjectCurrentId,
                "system.project.current.id",
            ),
        ] {
            assert_eq!(
                resolve(value),
                system_value(variable, &f.profile, Os::Linux, &context),
                "{value}"
            );
        }
        assert!(matches!(
            resolve("system.project.current.key"),
            Resolution::Value { value: VariableValue::String(key), .. } if key == "CMR"
        ));
        // Without a session, as without the agent on main.
        assert_eq!(
            resolve("system.work.session.state"),
            Resolution::Missing(MissingReason::NoValue)
        );
        // The canonical id follows its module.
        assert_eq!(
            resolve("projects.current.key"),
            Resolution::Unavailable {
                owner: "projects".into()
            }
        );
    }
}

#[test]
fn variables_of_an_unavailable_module_fail_without_losing_the_reference() {
    let mut f = Fixture::new();
    let id = f.add(message(template("on {{ projects.current.key }}")));
    // An engine whose registry lacks the projects module, as when it is
    // disabled: the reference is reported, the configuration is kept.
    let engine = Engine::new({
        let mut registry = ActionRegistry::default();
        registry.register(Box::new(Probe::new())).unwrap();
        registry
    });
    let mut projects = ActiveProjectContext::new(&f.profile);
    let result = engine
        .run_action(&f.profile, &f.machine, &mut projects, id)
        .unwrap();
    assert_eq!(result.code.as_deref(), Some("reference-unavailable"));
    assert_eq!(
        result.message,
        "parameter `message`: {{ projects.current.key }} is unavailable: the `projects` module is disabled or not installed"
    );
    assert_eq!(
        f.profile.action(id).unwrap().parameters.get("message"),
        Some(&template("on {{ projects.current.key }}"))
    );
}

#[test]
fn templates_render_every_reference_as_text() {
    let mut f = Fixture::new();
    let result = f.run(
        message(template(
            "{{ system.profile.current.name }}/{{ system.project.current.key }} x{{ shared.team.size }} on {{ system.platform }}",
        )),
        Some(1),
    );
    assert_eq!(result.message, "Work/CMR x4 on linux");
}

#[test]
fn missing_references_name_the_parameter_and_the_reference() {
    let mut f = Fixture::new();
    let result = f.run(message(reference("shared.team.unknown")), None);
    assert!(!result.is_success());
    assert_eq!(result.code.as_deref(), Some("reference-missing"));
    assert_eq!(
        result.message,
        "parameter `message`: {{ shared.team.unknown }} has no value (no such variable)"
    );
    let result = f.run(
        ActionParameters::new().with("project", reference("system.project.current.id")),
        None,
    );
    assert_eq!(
        result.message,
        "parameter `project`: {{ system.project.current.id }} has no value (no project is active)"
    );
    let result = f.run(message(template("on {{ system.device.current.id }}")), None);
    assert!(result.message.contains("no device is in the context"));
    // Every problem is reported.
    let result = f.run(
        message(template("{{ shared.a.b }} {{ workflow.id }}")),
        None,
    );
    assert!(result.message.contains("{{ shared.a.b }}"));
    assert!(result.message.contains("{{ workflow.id }}"));
}

#[test]
fn type_mismatches_and_constraints_fail_before_the_handler() {
    let mut f = Fixture::new();
    let result = f.run(
        ActionParameters::new().with("project", reference("shared.team.size")),
        None,
    );
    assert_eq!(result.code.as_deref(), Some("reference-type"));
    assert_eq!(
        result.message,
        "parameter `project`: {{ shared.team.size }} is a integer value, the parameter expects a project"
    );
    // A resolved value is checked like a literal: out of range here.
    let result = f.run(
        ActionParameters::new().with("mode", reference("shared.team.name")),
        Some(0),
    );
    assert!(result.message.starts_with("invalid configuration:"));
    // The value itself is not repeated (#636).
    assert!(result.message.contains("the value is not one of a, b"));
}

#[test]
fn permission_denied_variables_are_reported_without_values() {
    let mut f = Fixture::new();
    let result = f.run(message(reference("shared.team.secret")), None);
    assert_eq!(result.code.as_deref(), Some("reference-denied"));
    assert_eq!(
        result.message,
        "parameter `message`: {{ shared.team.secret }} may not be read here"
    );
}

#[test]
fn sensitive_values_are_redacted_from_results_and_progress() {
    let mut f = Fixture::new();
    let id = f.add(message(template("pin {{ shared.vault.pin }}")));
    let engine = f.engine(None);
    let mut context = ActiveProjectContext::new(&f.profile);
    let token = CancellationToken::new();
    let seen = std::sync::Mutex::new(Vec::new());
    let progress = |progress: Progress| seen.lock().unwrap().push(progress.message);
    let control = crate::ExecutionControl::new(&token, &progress);
    let instance = f.profile.action(id).unwrap().clone();
    let result = engine
        .execute(
            &f.profile,
            &f.machine,
            &mut context,
            &instance,
            None,
            Some(&control),
            &Invocation::default(),
        )
        .unwrap();
    assert!(result.is_success());
    assert_eq!(result.message, "pin [redacted]");
    assert_eq!(result.data["message"], "pin [redacted]");
    assert_eq!(*seen.lock().unwrap(), ["pin [redacted]"]);
    let debug = format!("{result:?}");
    assert!(!debug.contains("s3cr3t"));

    // A value that fails validation is not shown either.
    let result = f.run(
        ActionParameters::new().with("mode", reference("shared.vault.pin")),
        None,
    );
    assert!(!result.is_success());
    assert!(!result.message.contains("s3cr3t"), "{}", result.message);
    assert!(
        result.message.contains("the value is not one of"),
        "{}",
        result.message
    );
}

/// `projects.token`, a sensitive module variable.
struct Vault;

impl crate::variables::VariableSource for Vault {
    fn resolve(
        &self,
        _: &crate::variables::VariableDeclaration,
        _: &crate::variables::VariableEnvironment<'_>,
    ) -> Resolution {
        // The source forgets to say it is sensitive; the declaration does.
        Resolution::Value {
            value: VariableValue::String("t0k3n".into()),
            source: ValueSource::System,
            sensitive: false,
        }
    }
}

#[test]
fn sensitive_module_variables_are_redacted_like_shared_ones() {
    use crate::variables::{DeclaredScope, PreviewItem, VariableDeclaration, preview_reference};
    let f = Fixture::new();
    let mut registry = crate::variables::VariableRegistry::new();
    registry
        .register_module(
            &ModuleId::new("projects").unwrap(),
            &[VariableDeclaration {
                sensitive: true,
                ..VariableDeclaration::new(
                    "projects.token",
                    "Token",
                    VariableType::String,
                    DeclaredScope::Machine,
                )
            }],
            Some(Arc::new(Vault)),
        )
        .unwrap();
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &NoSharedVariables,
        outputs: None,
        registry: &registry,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let context = Invocation::default().context(&f.profile, None);
    let parameters = resolve_parameters(
        Probe::new().definition(),
        &message(template("use {{ projects.token }}")),
        &resolver,
        &context,
        &f.profile,
    )
    .unwrap();
    assert_eq!(
        parameters.redactor.redact("got t0k3n back"),
        "got [redacted] back"
    );
    let preview = preview_reference(
        &resolver,
        &PreviewItem {
            reference: "projects.token".into(),
            expected: None,
        },
        &ResolutionContext::preview(f.profile.id),
    );
    assert!(!format!("{preview:?}").contains("t0k3n"));
    assert!(matches!(
        preview.status,
        crate::variables::ReferenceStatus::Redacted { .. }
    ));
}

#[test]
fn resolved_values_are_never_expanded_again() {
    // A value that looks like a reference to itself is text: no cycle.
    let mut f = Fixture::new();
    let result = f.run(message(reference("shared.loop.self")), None);
    assert_eq!(result.message, "{{ shared.loop.self }}");
    let result = f.run(message(template("<{{ shared.loop.self }}>")), None);
    assert_eq!(result.message, "<{{ shared.loop.self }}>");
}

/// Hands out a project of another profile, as a broken store might.
struct Foreign(ProjectId);

impl VariableResolver for Foreign {
    fn resolve(&self, _: &VariableRef, _: &ResolutionContext) -> Resolution {
        Resolution::Value {
            value: VariableValue::ProjectId(self.0),
            source: ValueSource::Default,
            sensitive: false,
        }
    }
}

#[test]
fn values_never_cross_profiles() {
    let f = Fixture::new();
    let other = with_projects("Home", &["GARDEN"]);
    let foreign = Foreign(other.projects[0].id);
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &foreign,
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let context = Invocation::default().context(&f.profile, None);
    let failure = resolve_parameters(
        Probe::new().definition(),
        &ActionParameters::new().with("project", reference("shared.projects.favorite")),
        &resolver,
        &context,
        &f.profile,
    )
    .unwrap_err();
    let ResolutionFailure::References(errors) = failure else {
        panic!("a reference error");
    };
    assert_eq!(
        errors[0].problem,
        ReferenceProblem::Missing(MissingReason::OtherProfile)
    );
    // A context of another profile resolves nothing of this one.
    let elsewhere = Invocation::default().context(&other, None);
    assert_eq!(
        resolver.resolve(
            &VariableRef::parse("system.profile.current.name").unwrap(),
            &elsewhere
        ),
        Resolution::Missing(MissingReason::OtherProfile)
    );
}

#[test]
fn a_runs_project_is_never_replaced_by_the_active_one() {
    let mut f = Fixture::new();
    let id = f.add(message(template(
        "{{ system.project.current.key }} {{ shared.team.name }}",
    )));
    let engine = f.engine(None);
    let instance = f.profile.action(id).unwrap().clone();
    // The application shows SHOP (FixedProjects); the run is on CMR.
    let mut run = ActiveProjectContext::restore(&f.profile, Some(f.profile.projects[1].id));
    let workflow = crate::WorkflowId::new();
    let result = engine
        .execute(
            &f.profile,
            &f.machine,
            &mut run,
            &instance,
            None,
            None,
            &Invocation::default().with_workflow(workflow),
        )
        .unwrap();
    assert_eq!(result.message, "CMR profile");
    assert_eq!(result.data["runProject"], "CMR");
    assert_eq!(
        result.data["applicationProject"],
        f.profile.projects[0].id.to_string()
    );
    let context = Invocation::default()
        .with_workflow(workflow)
        .context(&f.profile, None);
    assert_eq!(context.project_source, ProjectSource::Execution);
}

#[test]
fn node_outputs_are_injected_and_converted() {
    let f = Fixture::new();
    let node = NodeId::new("status").unwrap();
    let outputs: BTreeMap<NodeId, BTreeMap<String, String>> = BTreeMap::from([(
        node,
        BTreeMap::from([
            ("count".to_owned(), " 3 ".to_owned()),
            ("project".to_owned(), "CMR".to_owned()),
            ("branch".to_owned(), "main".to_owned()),
        ]),
    )]);
    let variables = f.variables();
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &variables,
        outputs: Some(&outputs),
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let context = Invocation::default()
        .with_workflow(crate::WorkflowId::new())
        .context(&f.profile, None);
    let resolve = |parameters: ActionParameters| {
        resolve_parameters(
            Probe::new().definition(),
            &parameters,
            &resolver,
            &context,
            &f.profile,
        )
    };
    let found = resolve(
        ActionParameters::new()
            .with("count", reference("steps.status.output.count"))
            .with("project", reference("steps.status.output.project"))
            .with("message", template("on {{ steps.status.output.branch }}")),
    )
    .unwrap();
    assert_eq!(found.parameters.integer("count"), Some(3));
    assert_eq!(
        found.parameters.project("project"),
        Some(f.profile.projects[1].id)
    );
    assert_eq!(found.parameters.text("message"), Some("on main"));

    let missing = resolve(message(reference("steps.status.output.nope"))).unwrap_err();
    assert!(
        missing
            .into_result()
            .message
            .contains("the node has not produced it")
    );
    let wrong =
        resolve(ActionParameters::new().with("count", reference("steps.status.output.branch")))
            .unwrap_err();
    assert_eq!(wrong.into_result().code.as_deref(), Some("reference-type"));

    // Outside a run there are no outputs.
    let resolver = ContextResolver {
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        ..resolver
    };
    let failure = resolve_parameters(
        Probe::new().definition(),
        &message(reference("steps.status.output.branch")),
        &resolver,
        &Invocation::default().context(&f.profile, None),
        &f.profile,
    )
    .unwrap_err();
    assert_eq!(
        failure.into_result().code.as_deref(),
        Some("reference-unavailable")
    );
}

#[test]
fn runs_know_their_workflow_execution_and_device() {
    let mut f = Fixture::new();
    let id = f.add(message(template(
        "{{ workflow.execution.id }}|{{ workflow.id }}",
    )));
    let workflow = Workflow::new("Report").step(id, OnFailure::Stop);
    let workflow_id = workflow.id;
    f.profile.workflows.push(workflow);
    let engine = f.engine(None);
    let execution = crate::ExecutionId::new();
    let device = DeviceId {
        model: DeviceModelId::new("elgato.streamdeck-mk2"),
        serial: "A1".into(),
    };
    let mut context = ActiveProjectContext::new(&f.profile);
    let report = engine
        .execute_workflow_as(
            &f.profile,
            &f.machine,
            &mut context,
            workflow_id,
            &BTreeMap::new(),
            &Invocation::from_device(device.clone()).with_execution(Some(execution)),
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap();
    let node = &report.nodes[0];
    assert_eq!(node.message, format!("{execution}|{workflow_id}"));
    assert_eq!(node.output["device"], device.to_string());

    // A key press knows its device but is no run.
    let pressed = f.add(message(template("{{ system.device.current.id }}")));
    let result = engine
        .run_action_from(
            &f.profile,
            &f.machine,
            &mut context,
            pressed,
            &Invocation::from_device(device.clone()),
        )
        .unwrap();
    assert_eq!(result.message, device.to_string());
    let result = f.run(message(template("{{ workflow.execution.id }}")), None);
    assert!(result.message.contains("no run is in the context"));
}

#[test]
fn modules_read_variables_only_with_the_capability() {
    let mut f = Fixture::new();
    let id = f.add(ActionParameters::new());
    let mut context = ActiveProjectContext::restore(&f.profile, Some(f.profile.projects[0].id));
    let run = |engine: &Engine, context: &mut ActiveProjectContext| {
        engine
            .run_action(&f.profile, &f.machine, context, id)
            .unwrap()
    };
    let blind = run(&f.engine(Some(&[Capability::ProfileRead])), &mut context);
    assert_eq!(blind.data["variable"], "denied");
    let reader = run(
        &f.engine(Some(&[Capability::ProfileRead, Capability::VariablesRead])),
        &mut context,
    );
    assert_eq!(reader.data["variable"], "shop team");
    // Without injected services every variable is unavailable.
    let profile = f.profile.clone();
    let machine = MachineConfig::new(Os::Linux);
    let plain = ExecutionContext::new(&profile, None, &machine);
    assert_eq!(
        plain
            .variable(&VariableRef::parse("shared.team.name").unwrap())
            .unwrap(),
        Resolution::UnavailableUntilRuntime
    );
    assert_eq!(plain.device(), None);
}

#[test]
fn cancellation_reaches_the_handler_through_redaction() {
    let mut f = Fixture::new();
    let id = f.add(message(template("{{ shared.vault.pin }}")));
    let engine = f.engine(None);
    let instance = f.profile.action(id).unwrap().clone();
    let token = CancellationToken::new();
    token.cancel();
    let ignore = |_: Progress| {};
    let control = crate::ExecutionControl::new(&token, &ignore);
    let mut context = ActiveProjectContext::new(&f.profile);
    let result = engine
        .execute(
            &f.profile,
            &f.machine,
            &mut context,
            &instance,
            None,
            Some(&control),
            &Invocation::default(),
        )
        .unwrap();
    assert_eq!(result.data["cancelled"], "true");
}

#[test]
fn defaults_that_are_references_are_resolved() {
    let f = Fixture::new();
    let mut definition = Probe::new().definition().clone();
    definition.parameters[0].default = Some(template("hi {{ system.profile.current.name }}"));
    let variables = f.variables();
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &variables,
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let found = resolve_parameters(
        &definition,
        &ActionParameters::new(),
        &resolver,
        &Invocation::default().context(&f.profile, None),
        &f.profile,
    )
    .unwrap();
    assert_eq!(found.parameters.text("message"), Some("hi Work"));
}

#[test]
fn previews_of_a_run_do_not_use_the_active_project() {
    let f = Fixture::new();
    let context = ResolutionContext::preview(f.profile.id)
        .with_project(Some(f.profile.projects[0].id), ProjectSource::Execution);
    let reference = VariableRef::parse("system.project.current.key").unwrap();
    assert_eq!(
        system_value(
            SystemVariable::ProjectCurrentKey,
            &f.profile,
            Os::Linux,
            &context
        ),
        Resolution::UnavailableUntilRuntime
    );
    let explicit = context.with_project(Some(f.profile.projects[0].id), ProjectSource::Explicit);
    let variables = f.variables();
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::MacOs,
        shared: &variables,
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    assert!(matches!(
        resolver.resolve(&reference, &explicit),
        Resolution::Value { value: VariableValue::String(key), .. } if key == "SHOP"
    ));
    assert!(matches!(
        resolver.resolve(&VariableRef::parse("system.platform").unwrap(), &explicit),
        Resolution::Value { value: VariableValue::String(os), .. } if os == "macOs"
    ));
}

#[test]
fn redactor_removes_longer_values_first() {
    let mut redactor = Redactor::default();
    redactor.add("abc");
    redactor.add("abcdef");
    redactor.add("");
    assert_eq!(redactor.redact("x abcdef abc"), "x [redacted] [redacted]");
    let mut json = Redactor::default();
    json.add_value(&VariableValue::Json(serde_json::json!({"token": "t0k"})));
    assert!(!json.redact(r#"got {"token":"t0k"}"#).contains("t0k"));
}

#[test]
fn key_states_resolve_references_too() {
    let mut f = Fixture::new();
    let id = f.add(message(template("{{ shared.team.size }}")));
    let engine = f.engine(None);
    // Probe has no live state: nothing to show, nothing fails.
    assert!(
        engine
            .button_state(&f.profile, &f.machine, None, id, &CancellationToken::new())
            .is_none()
    );
}

/// The live session the agent would have.
struct Session(crate::ProjectId);

impl crate::variables::LiveState for Session {
    fn work_session(&self) -> Option<crate::work_session::WorkSessionSnapshot> {
        Some(crate::work_session::WorkSessionSnapshot {
            state: crate::work_session::WorkSessionState::Working,
            session: Some(crate::WorkSessionId::new()),
            project: Some(self.0),
            elapsed_ms: 65_000,
            counting: true,
            ..crate::work_session::WorkSessionSnapshot::idle(0)
        })
    }
}

/// A registry whose work session variables come from the live state, as
/// the work session module's do.
fn session_registry() -> crate::variables::VariableRegistry {
    use crate::variables::{
        ALIASES, DeclaredScope, VariableDeclaration, VariableEnvironment, VariableSource,
    };
    struct FromLive;
    impl VariableSource for FromLive {
        fn resolve(
            &self,
            declaration: &VariableDeclaration,
            environment: &VariableEnvironment<'_>,
        ) -> Resolution {
            let Some(snapshot) = environment.live.work_session() else {
                return Resolution::Missing(MissingReason::NoValue);
            };
            let value = match declaration.id.as_str() {
                "workSession.projectId" => VariableValue::ProjectId(snapshot.project.unwrap()),
                "workSession.elapsedSeconds" => {
                    VariableValue::Integer(i64::try_from(snapshot.elapsed_ms / 1000).unwrap())
                }
                _ => return Resolution::Missing(MissingReason::NoValue),
            };
            Resolution::Value {
                value,
                source: ValueSource::System,
                sensitive: false,
            }
        }
    }
    let mut registry = crate::variables::VariableRegistry::new();
    let declarations: Vec<VariableDeclaration> = ALIASES
        .iter()
        .filter(|alias| alias.owner == "work-session")
        .map(|alias| {
            VariableDeclaration::new(
                alias.canonical,
                alias.canonical,
                alias.alias.value_type(),
                DeclaredScope::WorkSession,
            )
        })
        .collect();
    registry
        .register_module(
            &ModuleId::new("work-session").unwrap(),
            &declarations,
            Some(Arc::new(FromLive)),
        )
        .unwrap();
    registry
}

#[test]
fn work_session_variables_come_from_the_live_state() {
    use crate::work_session::WorkSessionVariable;

    let f = Fixture::new();
    let context = Invocation::default().context(&f.profile, None);
    for variable in WorkSessionVariable::ALL {
        let system = SystemVariable::from(variable);
        assert_eq!(system.work_session(), Some(variable));
        assert_eq!(system.path(), variable.path());
        assert_eq!(system.value_type(), variable.value_type());
        assert!(system.dynamic() && !system.runtime_only());
        // Nothing in the context knows a session.
        assert_eq!(
            system_value(system, &f.profile, Os::Linux, &context),
            Resolution::Missing(MissingReason::NoValue)
        );
        // Without live state there is no session either.
        assert_eq!(
            f.engine(None)
                .resolver(&f.profile, &f.machine, None)
                .resolve(&VariableRef::System(system), &context),
            Resolution::Missing(MissingReason::NoValue)
        );
    }
    let registry = session_registry();
    let resolve = |session: &Session, text: &str| {
        ContextResolver {
            profile: &f.profile,
            os: Os::Linux,
            shared: &NoSharedVariables,
            outputs: None,
            registry: &registry,
            live: session,
            machine: None,
            private_paths: true,
        }
        .resolve(&VariableRef::parse(text).unwrap(), &context)
    };
    let own = Session(f.profile.projects[0].id);
    // The legacy id and the canonical id give the same value.
    for text in [
        "system.work.session.elapsedSeconds",
        "workSession.elapsedSeconds",
    ] {
        assert!(matches!(
            resolve(&own, text),
            Resolution::Value {
                value: VariableValue::Integer(65),
                ..
            }
        ));
    }
    assert!(matches!(
        resolve(&own, "system.work.session.projectId"),
        Resolution::Value { value: VariableValue::ProjectId(id), .. } if id == own.0
    ));
    // A session started in another profile names none of these projects.
    let foreign = Session(crate::ProjectId::new());
    assert_eq!(
        resolve(&foreign, "workSession.projectId"),
        Resolution::Missing(MissingReason::OtherProfile)
    );
    // In a template, through the whole pipeline.
    let found = resolve_parameters(
        Probe::new().definition(),
        &ActionParameters::new().with(
            "message",
            template("{{ system.work.session.elapsedSeconds }}s"),
        ),
        &ContextResolver {
            profile: &f.profile,
            os: Os::Linux,
            shared: &NoSharedVariables,
            outputs: None,
            registry: &registry,
            live: &own,
            machine: None,
            private_paths: true,
        },
        &context,
        &f.profile,
    )
    .unwrap();
    assert_eq!(found.parameters.text("message"), Some("65s"));
}

/// Each value says where it came from: written as it is, a template, a
/// reference or the definition's default; a workflow node's overrides
/// are mapped. Only a written value is literal.
#[test]
fn resolved_values_say_where_they_came_from() {
    let f = Fixture::new();
    let variables = f.variables();
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &variables,
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let context = Invocation::default().context(&f.profile, None);
    let mut definition = Probe::new().definition().clone();
    definition.parameters[3].default = Some(ParameterValue::Choice("a".into()));
    let outcome = resolve_parameters(
        &definition,
        &ActionParameters::new()
            .with("message", template("hi {{ shared.team.name }}"))
            .with("count", reference("shared.team.size"))
            .with("project", ParameterValue::Project(f.profile.projects[0].id)),
        &resolver,
        &context,
        &f.profile,
    )
    .unwrap();
    let provenance = &outcome.provenance;
    assert_eq!(provenance.get("message"), Some(Provenance::Template));
    assert_eq!(provenance.get("count"), Some(Provenance::Reference));
    assert_eq!(provenance.get("project"), Some(Provenance::Literal));
    assert_eq!(provenance.get("mode"), Some(Provenance::Default));
    assert_eq!(provenance.get("other"), None);
    assert!(provenance.is_literal("project"));
    assert!(!provenance.is_literal("mode") && !provenance.is_literal("message"));

    let literal = resolve_parameters(
        &definition,
        &message(ParameterValue::Text("https://example.com/".into())),
        &resolver,
        &context,
        &f.profile,
    )
    .unwrap()
    .provenance;
    assert!(literal.is_literal("message"));
    // Written in a workflow node: `Node`, never `Literal`; only what
    // resolution found written as it is becomes one.
    let keys = ["message".to_owned(), "mode".to_owned(), "count".to_owned()];
    let node = literal.clone().written_in_node(&keys);
    assert_eq!(node.get("message"), Some(Provenance::Node));
    assert!(!node.is_literal("message"));
    let others = provenance.clone().written_in_node(&keys);
    assert_eq!(others.get("mode"), Some(Provenance::Default));
    assert_eq!(others.get("count"), Some(Provenance::Reference));
    assert_eq!(
        node.mapped(&keys[..1]).get("message"),
        Some(Provenance::Mapped)
    );
    let mapped = literal.mapped(&["message".to_owned()]);
    assert_eq!(mapped.get("message"), Some(Provenance::Mapped));
    assert!(!mapped.is_literal("message"));
}

/// What went into a value filled by a reference or a template: whether a
/// sensitive value, a node's output, and whether every value stands
/// alone (a whole value, or a reference that is a line by itself). Never
/// the value.
#[test]
fn resolved_values_say_what_went_into_them() {
    use crate::resolution::Interpolation;
    let f = Fixture::new();
    let mut variables = f.variables();
    variables = variables
        .define(VariableDefinition::new(
            key("team.blank"),
            VariableType::String,
            &[VariableScope::Global],
        ))
        .set(
            &key("team.blank"),
            ScopeKey::Global,
            VariableValue::String("  ".into()),
        );
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &variables,
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let context = Invocation::default().context(&f.profile, None);
    let definition = Probe::new().definition().clone();
    let interpolation = |value: ParameterValue| {
        resolve_parameters(
            &definition,
            &message(value),
            &resolver,
            &context,
            &f.profile,
        )
        .unwrap()
        .provenance
        .interpolation("message")
        .cloned()
    };
    let alone = Interpolation {
        sensitive: false,
        node_output: false,
        whole_items: true,
        empty_values: Vec::new(),
    };
    assert_eq!(
        interpolation(reference("shared.team.name")),
        Some(alone.clone())
    );
    assert_eq!(
        interpolation(template("-lc\n  {{ shared.team.name }} \n--x")),
        Some(alone.clone())
    );
    let joined = Interpolation {
        whole_items: false,
        ..alone.clone()
    };
    assert_eq!(
        interpolation(template("hi {{ shared.team.name }}")),
        Some(joined.clone())
    );
    assert_eq!(
        interpolation(template("{{ shared.team.name }}{{ shared.team.size }}")),
        Some(joined)
    );
    assert_eq!(
        interpolation(template("{{ shared.vault.pin }}")),
        Some(Interpolation {
            sensitive: true,
            ..alone.clone()
        })
    );
    // A value that is only spaces is named, never shown.
    assert_eq!(
        interpolation(template(
            "-lc\n{{ shared.team.blank }}\n{{ shared.team.name }}"
        )),
        Some(Interpolation {
            empty_values: vec!["shared.team.blank".into()],
            ..alone.clone()
        })
    );
    assert_eq!(
        interpolation(reference("shared.team.blank")),
        Some(Interpolation {
            empty_values: vec!["shared.team.blank".into()],
            ..alone
        })
    );
    assert_eq!(
        interpolation(ParameterValue::Text("{{ shared.team.name }}".into())),
        None
    );
}

/// In a one-per-line parameter a reference alone on its line is the
/// item: the spaces written around it are dropped, the value's own kept.
#[test]
fn spaces_around_a_stand_alone_reference_are_not_part_of_the_item() {
    let f = Fixture::new();
    let variables = f.variables();
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &variables,
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let context = Invocation::default().context(&f.profile, None);
    let lines = ParameterKind::Lines {
        item_label: None,
        max_items: None,
        max_length: None,
    };
    let mut redactor = crate::resolution::Redactor::default();
    let mut interpolation = crate::resolution::Interpolation::default();
    let rendered = super::render_template(
        "arguments",
        &lines,
        "-lc\n  {{ shared.team.name }}  \n  x {{ shared.team.name }} ",
        &resolver,
        &context,
        &mut redactor,
        &mut interpolation,
    )
    .unwrap();
    assert_eq!(
        rendered,
        ParameterValue::Text("-lc\nprofile\n  x profile ".into())
    );
}

/// The engine hands the provenance to the handler; a run of a saved
/// instance has its written values as literals.
#[test]
fn handlers_see_where_their_values_came_from() {
    let mut f = Fixture::new();
    let literal = f.run(message(ParameterValue::Text("plain".into())), Some(0));
    assert_eq!(literal.data["provenance"], "Literal");
    let templated = f.run(message(template("{{ shared.team.name }}")), Some(0));
    assert_eq!(templated.data["provenance"], "Template");
}

/// A repository's folder (`projects.current.repository.path`) reaches the
/// parameters of DeckPilot's own actions, and of a plugin's only when it
/// may see paths (`resources:paths`, `ActionRegistry::allow_paths`).
#[test]
fn plugin_actions_read_folder_paths_only_when_allowed() {
    let structured = crate::variables::structured_tests::fixture();
    let folder = structured.machine.bindings[0].value.clone();
    for (module, allowed, sees) in [
        ("test", false, true),
        ("acme.probe", false, false),
        ("acme.probe", true, true),
    ] {
        let module = ModuleId::new(module).unwrap();
        let mut registry = ActionRegistry::default();
        registry
            .register_for_module(module.clone(), &[], Box::new(Probe::new()))
            .unwrap();
        if allowed {
            registry.allow_paths(module.clone());
        }
        let engine = Engine::new(registry)
            .with_variable_registry(Arc::new(crate::variables::structured_tests::registry()));
        let mut profile = structured.profile.clone();
        let instance = ActionInstance {
            id: ActionInstanceId::new(),
            name: "Probe".into(),
            action_type: probe_type(),
            parameters: message(template("at {{ projects.current.repository.path }}")),
            description: String::new(),
            icon: None,
            label: None,
        };
        let id = instance.id;
        profile.actions.push(instance);
        let mut context: ActiveProjectContext = serde_json::from_value(serde_json::json!({
            "profileId": profile.id,
            "projectId": profile.projects[0].id,
        }))
        .unwrap();
        let result = engine
            .run_action(&profile, &structured.machine, &mut context, id)
            .unwrap();
        if sees {
            assert!(result.is_success(), "{module}: {}", result.message);
            assert_eq!(result.message, format!("at {folder}"), "{module}");
        } else {
            assert!(!result.is_success(), "{module}");
            assert_eq!(
                result.code.as_deref(),
                Some("reference-missing"),
                "{module}"
            );
            assert!(
                !result.message.contains(&folder),
                "{module}: {}",
                result.message
            );
        }
        // The rest of the repository is the same for every reader.
        profile.actions[0].parameters = message(template("{{ projects.current.repository.name }}"));
        let result = engine
            .run_action(&profile, &structured.machine, &mut context, id)
            .unwrap();
        assert_eq!(result.message, "Storefront CMS", "{module}");
    }
}

/// Which script runs is never a value's: a template or reference on a
/// script parameter (from an import or a stored document; the editor
/// never saves one) is refused, a literal id passes.
#[test]
fn a_script_parameter_takes_only_a_chosen_script() {
    let f = Fixture::new();
    let resolver = ContextResolver {
        profile: &f.profile,
        os: Os::Linux,
        shared: &NoSharedVariables,
        outputs: None,
        registry: &REGISTRY,
        live: &crate::variables::NoLiveState,
        machine: None,
        private_paths: true,
    };
    let context = Invocation::default().context(&f.profile, None);
    let id = crate::ScriptId::new().to_string();
    for value in [
        template(&format!("{id}{{{{ system.profile.current.name }}}}")),
        reference("shared.scripts.chosen"),
    ] {
        let failure = resolve_parameters(
            Probe::new().definition(),
            &ActionParameters::new().with("script", value),
            &resolver,
            &context,
            &f.profile,
        )
        .unwrap_err();
        assert!(
            matches!(&failure, ResolutionFailure::Invalid(m) if m[0].contains("names a script")),
            "{failure:?}"
        );
    }
    let chosen = resolve_parameters(
        Probe::new().definition(),
        &ActionParameters::new().with("script", ParameterValue::Text(id.clone())),
        &resolver,
        &context,
        &f.profile,
    )
    .unwrap();
    assert_eq!(chosen.parameters.text("script"), Some(id.as_str()));
}

/// Decision OD-6: a value with a line break never fills a parameter that
/// takes one item per line (it would add arguments nobody wrote), whether
/// referenced whole or in a template; a single-line value does, and a
/// text parameter takes the line break as before.
#[test]
fn line_breaks_never_reach_a_one_per_line_parameter() {
    let mut f = Fixture::new();
    for value in [
        reference("shared.team.lines"),
        template("start {{ shared.team.lines }}"),
    ] {
        let result = f.run(ActionParameters::new().with("args", value), Some(0));
        assert_eq!(result.code.as_deref(), Some("reference-type"), "{result:?}");
        assert!(result.message.contains("line break"), "{result:?}");
        assert!(!result.message.contains("--evil"), "never the value");
    }
    let result = f.run(
        ActionParameters::new().with("args", template("{{ shared.team.name }}\n--verbose")),
        Some(0),
    );
    assert_eq!(
        result.data.get("args").map(String::as_str),
        Some("shop team\n--verbose")
    );
    // Not a one-per-line parameter: the rule does not apply.
    let result = f.run(message(reference("shared.team.lines")), Some(0));
    assert_ne!(result.code.as_deref(), Some("reference-type"), "{result:?}");
}

fn trigger_key(serial: &str, control: deckpilot_device::ControlId) -> crate::TriggerKey {
    crate::TriggerKey {
        device: DeviceId {
            model: DeviceModelId::new("elgato.streamdeck-mk2"),
            serial: serial.into(),
        },
        control,
        profile: crate::ProfileId::new(),
        layout: crate::LayoutId::new(),
        page: crate::PageId::new(),
        gesture: Some(crate::TriggerGesture::LongPress),
    }
}

const TRIGGER_TEMPLATE: &str = "{{ workflow.trigger.type }}|{{ workflow.trigger.gesture }}|\
{{ workflow.trigger.key.id }}|{{ workflow.trigger.key.index }}|\
{{ workflow.trigger.device.id }}|{{ workflow.trigger.device.model }}|\
{{ workflow.trigger.page.id }}|{{ workflow.trigger.layout.id }}|\
{{ workflow.trigger.profile.id }}|{{ system.device.current.id }}";

fn expected(trigger: &crate::TriggerContext) -> String {
    let key = trigger.key.as_ref().unwrap();
    format!(
        "{}|longPress|{}|{}|{}|elgato.streamdeck-mk2|{}|{}|{}|{}",
        trigger.kind.as_str(),
        key.key_id(),
        key.index(),
        key.device,
        key.page,
        key.layout,
        key.profile,
        key.device,
    )
}

/// A key's action reads the key that ran it, captured at the press; an
/// action the app ran reads that the app started it, and a key field is
/// missing there, failing before the handler.
#[test]
fn a_key_action_reads_its_trigger_and_other_runs_say_what_started_them() {
    let mut f = Fixture::new();
    let engine = f.engine(None);
    let mut context = ActiveProjectContext::new(&f.profile);
    let id = f.add(ActionParameters::new().with("args", template(TRIGGER_TEMPLATE)));
    let mut key = trigger_key("A1", deckpilot_device::ControlId::Key { index: 7 });
    key.profile = f.profile.id;
    let trigger = crate::TriggerContext::from_key(crate::RunOrigin::Gesture, key);
    let invocation = Invocation::default()
        .with_origin(crate::RunOrigin::Gesture)
        .with_trigger(Some(trigger.clone()));
    let result = engine
        .run_action_from(&f.profile, &f.machine, &mut context, id, &invocation)
        .unwrap();
    assert_eq!(result.data["args"], expected(&trigger));
    assert!(result.data["args"].starts_with("gesture|longPress|dk1:"));

    // From the app: the type, and no key.
    let kind = f.add(message(template("{{ workflow.trigger.type }}")));
    let app = Invocation::default().with_origin(crate::RunOrigin::App);
    let result = engine
        .run_action_from(&f.profile, &f.machine, &mut context, kind, &app)
        .unwrap();
    assert_eq!(result.message, "app");
    let key_id = f.add(message(template("{{ workflow.trigger.key.id }}")));
    let result = engine
        .run_action_from(&f.profile, &f.machine, &mut context, key_id, &app)
        .unwrap();
    assert!(!result.is_success());
    assert_eq!(result.code.as_deref(), Some("reference-missing"));
    assert_eq!(
        result.message,
        "parameter `message`: {{ workflow.trigger.key.id }} has no value \
         (no device's control started the run)"
    );
    // Nobody said what started it: no type either.
    let result = engine
        .run_action_from(
            &f.profile,
            &f.machine,
            &mut context,
            kind,
            &Invocation::default(),
        )
        .unwrap();
    assert_eq!(result.code.as_deref(), Some("reference-missing"));
}

fn graph_of(nodes: &serde_json::Value, edges: &serde_json::Value) -> crate::graph::WorkflowGraph {
    serde_json::from_value(serde_json::json!({"version": 2, "nodes": nodes, "edges": edges}))
        .unwrap()
}

/// A workflow run reads its trigger in its actions' parameters, its
/// mappings and the workflows it calls; a scheduled run says so, and a
/// node that needs a key field fails before its action runs.
#[test]
fn a_run_and_its_sub_workflows_share_the_trigger_captured_at_the_start() {
    use crate::graph::{ValueKind, WorkflowOutput, WorkflowVariable};
    let mut f = Fixture::new();
    let probe = f.add(ActionParameters::new().with("args", template(TRIGGER_TEMPLATE)));
    let mut sub = Workflow::new("Sub");
    sub.graph = Some(graph_of(
        &serde_json::json!([
            {"id": "start", "type": "trigger"},
            {"id": "out", "type": "output", "values": {
                "key": {"type": "template", "template": "{{ workflow.trigger.key.id }}"},
            }},
        ]),
        &serde_json::json!([{"from": "start", "to": "out"}]),
    ));
    sub.outputs = vec![WorkflowOutput::new("key", ValueKind::Text)];
    let mut main = Workflow::new("Main");
    main.graph = Some(graph_of(
        &serde_json::json!([
            {"id": "start", "type": "trigger"},
            {"id": "probe", "type": "action", "action": probe},
            {"id": "remember", "type": "setVariable", "values": {
                "page": {"type": "template", "template": "{{ workflow.trigger.page.id }}"},
            }},
            {"id": "call", "type": "call", "workflow": sub.id},
        ]),
        &serde_json::json!([
            {"from": "start", "to": "probe"},
            {"from": "probe", "to": "remember"},
            {"from": "remember", "to": "call"},
        ]),
    ));
    main.variables = vec![WorkflowVariable::new("page", ValueKind::Text)];
    let main_id = main.id;
    f.profile.workflows.extend([sub, main]);
    let engine = f.engine(None);
    let mut key = trigger_key("B2", deckpilot_device::ControlId::Key { index: 3 });
    key.profile = f.profile.id;
    let trigger = crate::TriggerContext::from_key(crate::RunOrigin::Gesture, key.clone());
    let run = |invocation: &Invocation| {
        let mut context = ActiveProjectContext::new(&f.profile);
        engine
            .execute_workflow_as(
                &f.profile,
                &f.machine,
                &mut context,
                main_id,
                &BTreeMap::new(),
                invocation,
                &CancellationToken::new(),
                &|_| {},
            )
            .unwrap()
    };
    let report = run(&Invocation::default()
        .with_execution(Some(crate::ExecutionId::new()))
        .with_origin(crate::RunOrigin::Workflow {
            cause: crate::WorkflowCause::User,
        })
        .with_trigger(Some(trigger.clone())));
    let node = |report: &crate::graph::GraphReport, id: &str| {
        report
            .nodes
            .iter()
            .find(|n| n.node.as_str() == id)
            .unwrap_or_else(|| panic!("no {id} in {report:#?}"))
            .clone()
    };
    assert_eq!(node(&report, "probe").output["args"], expected(&trigger));
    assert_eq!(
        node(&report, "probe").output["device"],
        key.device.to_string(),
        "system.device.current.id is the key's device"
    );
    assert_eq!(
        node(&report, "remember").output["page"],
        key.page.to_string()
    );
    assert_eq!(node(&report, "call").output["key"], key.key_id());

    // A scheduled run: its type, and the node that needs a key fails
    // before its action runs.
    let report = run(&Invocation::default()
        .with_execution(Some(crate::ExecutionId::new()))
        .with_trigger(Some(crate::TriggerContext::of(
            crate::ExecutionTrigger::Schedule,
        ))));
    let probe = node(&report, "probe");
    assert_eq!(probe.status, crate::graph::NodeStatus::Failed);
    assert!(
        probe
            .error
            .as_ref()
            .is_some_and(|e| e.message.contains("no device's control started the run")),
        "{probe:#?}"
    );
}

#[test]
fn key_ids_name_one_key_and_read_back() {
    let a = trigger_key("SAME/1%", deckpilot_device::ControlId::Key { index: 4 });
    let b = crate::TriggerKey {
        device: DeviceId {
            serial: "OTHER#2".into(),
            ..a.device.clone()
        },
        ..a.clone()
    };
    // Identical positions on two devices are two keys.
    assert_ne!(a.key_id(), b.key_id());
    for key in [&a, &b] {
        assert_eq!(
            crate::key_id::parse_key_id(&key.key_id()),
            Some(crate::key_effects::anchor_of(key))
        );
    }
    let dial = crate::TriggerKey {
        control: deckpilot_device::ControlId::Encoder { index: 2 },
        ..a.clone()
    };
    assert!(dial.key_id().ends_with("/encoder-2"));
    assert_eq!(
        crate::key_id::parse_key_id(&dial.key_id()).unwrap().control,
        dial.control
    );
    for bad in [
        "",
        "dk2:a#b/x/y/key-1",
        "dk1:a#b",
        "dk1:nohash/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000/key-1",
        "dk1:a#b/not-a-uuid/00000000-0000-0000-0000-000000000000/key-1",
        "dk1:a#b/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000/knob-1",
        "dk1:a#b/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000/key-1/x",
    ] {
        assert!(crate::key_id::parse_key_id(bad).is_none(), "{bad}");
    }
}

/// The trigger is stored with a paused run: it reads back the same, and
/// a kind or gesture a newer version wrote reads as `other`.
#[test]
fn a_trigger_context_round_trips_as_json() {
    let trigger = crate::TriggerContext::from_key(
        crate::RunOrigin::Key,
        trigger_key("A1", deckpilot_device::ControlId::Key { index: 0 }),
    );
    let json = serde_json::to_value(&trigger).unwrap();
    assert_eq!(json["type"], "key");
    assert_eq!(json["key"]["gesture"], "longPress");
    assert_eq!(
        serde_json::from_value::<crate::TriggerContext>(json).unwrap(),
        trigger
    );
    let scheduled = crate::TriggerContext::of(crate::ExecutionTrigger::Schedule);
    assert_eq!(
        serde_json::to_value(&scheduled).unwrap(),
        serde_json::json!({"type": "schedule"})
    );
    let newer: crate::TriggerContext =
        serde_json::from_value(serde_json::json!({"type": "voice"})).unwrap();
    assert_eq!(newer.kind, crate::TriggerType::Other);
}

#[test]
fn trigger_variables_are_runtime_only_in_previews() {
    let f = Fixture::new();
    let context = ResolutionContext::preview(f.profile.id);
    for variable in SystemVariable::TRIGGER {
        assert!(variable.runtime_only());
        assert_eq!(
            crate::resolution::trigger_value(variable, &context),
            Resolution::UnavailableUntilRuntime
        );
        assert_eq!(
            VariableRef::parse(variable.path()).unwrap(),
            VariableRef::System(variable)
        );
    }
}
