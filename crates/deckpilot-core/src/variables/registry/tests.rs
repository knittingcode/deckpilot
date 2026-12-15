use std::sync::Arc;

use super::*;
use crate::variables::{ValueSource, VariableValue};
use crate::{ProjectId, testing};

fn module(id: &str) -> ModuleId {
    ModuleId::new(id).unwrap()
}

/// Answers every declared variable with `value`.
struct Fixed(VariableValue);

impl VariableSource for Fixed {
    fn resolve(&self, _: &VariableDeclaration, _: &VariableEnvironment<'_>) -> Resolution {
        Resolution::Value {
            value: self.0.clone(),
            source: ValueSource::System,
            sensitive: false,
        }
    }
}

#[allow(clippy::unnecessary_wraps)]
fn fixed(value: VariableValue) -> Option<Arc<dyn VariableSource>> {
    Some(Arc::new(Fixed(value)))
}

fn text(id: &str) -> VariableDeclaration {
    VariableDeclaration::new(id, id, VariableType::String, DeclaredScope::Profile)
}

fn environment<'a>(
    context: &'a ResolutionContext,
    profile: &'a Profile,
) -> VariableEnvironment<'a> {
    VariableEnvironment {
        context,
        profile,
        os: Os::Linux,
        live: &NoLiveState,
        machine: None,
        private_paths: true,
    }
}

fn resolve(registry: &VariableRegistry, id: &str, profile: &Profile) -> Resolution {
    let context = ResolutionContext::preview(profile.id);
    registry.resolve(
        &VariableId::new(id).unwrap(),
        &environment(&context, profile),
    )
}

#[test]
fn ids_are_dotted_segments_with_a_namespace() {
    let id = VariableId::new("projects.current.id").unwrap();
    assert_eq!(id.namespace(), "projects");
    assert_eq!(id.name(), "current.id");
    assert!(!id.is_core());
    assert!(VariableId::new("system.platform").unwrap().is_core());
    for bad in [
        "projects",
        "Projects.x",
        "a.b-c",
        "a..b",
        "a.b.c.d.e.f.g",
        "",
    ] {
        assert!(VariableId::new(bad).is_err(), "{bad}");
    }
    assert_eq!(
        serde_json::to_value(&id).unwrap(),
        serde_json::json!("projects.current.id")
    );
}

#[test]
fn module_namespaces_are_lower_camel_case_ids() {
    assert_eq!(module_namespace(&module("projects")), "projects");
    assert_eq!(module_namespace(&module("work-session")), "workSession");
    assert_eq!(module_namespace(&module("a-b-c2")), "aBC2");
}

#[test]
fn the_core_owns_only_genuine_system_variables() {
    let registry = VariableRegistry::new();
    let ids: Vec<String> = registry
        .variables()
        .map(|v| v.declaration.id.to_string())
        .collect();
    assert_eq!(
        ids,
        [
            "system.device.current.id",
            "system.platform",
            "system.profile.current.id",
            "system.profile.current.name",
            "workflow.execution.id",
            "workflow.id",
            "workflow.revision",
            "workflow.state",
            "workflow.trigger.device.id",
            "workflow.trigger.device.model",
            "workflow.trigger.gesture",
            "workflow.trigger.key.id",
            "workflow.trigger.key.index",
            "workflow.trigger.layout.id",
            "workflow.trigger.page.id",
            "workflow.trigger.profile.id",
            "workflow.trigger.type",
        ]
    );
    for variable in registry.variables() {
        assert_eq!(*variable.owner, VariableOwner::Core);
        assert!(variable.declaration.read_only);
        assert!(variable.unavailable.is_none());
    }
    assert_eq!(
        registry.namespace_owner("system"),
        Some(VariableOwner::Core)
    );
    assert_eq!(registry.namespace_owner("projects"), None);
}

#[test]
fn a_module_declares_only_inside_its_namespace() {
    let mut registry = VariableRegistry::new();
    let projects = module("projects");
    assert_eq!(
        registry.register_module(
            &projects,
            &[text("projects.current.key"), text("git.branch")],
            fixed(VariableValue::String("x".into())),
        ),
        Err(VariableRegistryError::Namespace {
            module: projects.clone(),
            namespace: "projects".into(),
            id: VariableId::new("git.branch").unwrap(),
        })
    );
    // Nothing of a refused declaration is registered.
    assert!(!registry.has_module(&projects));
    assert!(
        registry
            .get(&VariableId::new("projects.current.key").unwrap())
            .is_none()
    );
    // The core's namespaces and the other roots of the grammar are
    // reserved: a module named after one cannot declare variables.
    for reserved in ["system", "workflow", "steps", "shared"] {
        let id = module(reserved);
        assert_eq!(
            registry.register_module(
                &id,
                &[text(&format!("{reserved}.x"))],
                fixed(VariableValue::String("x".into())),
            ),
            Err(VariableRegistryError::ReservedNamespace {
                module: id,
                namespace: reserved.into(),
            })
        );
    }
    // A module without variables needs no namespace.
    registry
        .register_module(&module("system"), &[], None)
        .unwrap();
}

#[test]
fn collisions_are_refused() {
    let mut registry = VariableRegistry::new();
    let a = module("a-b");
    registry
        .register_module(
            &a,
            &[text("aB.x")],
            fixed(VariableValue::String("x".into())),
        )
        .unwrap();
    // `a--b` would also be `aB`: one namespace has one owner.
    let b = module("a--b");
    assert_eq!(
        registry.register_module(
            &b,
            &[text("aB.y")],
            fixed(VariableValue::String("y".into()))
        ),
        Err(VariableRegistryError::NamespaceTaken {
            module: b,
            namespace: "aB".into(),
            owner: a.clone(),
        })
    );
    assert_eq!(
        registry.register_module(
            &a,
            &[text("aB.x"), text("aB.x")],
            fixed(VariableValue::String("x".into())),
        ),
        Err(VariableRegistryError::Duplicate(
            VariableId::new("aB.x").unwrap()
        ))
    );
    let writable = VariableDeclaration {
        read_only: false,
        ..text("aB.z")
    };
    assert_eq!(
        registry.register_module(&a, &[writable], fixed(VariableValue::String("z".into()))),
        Err(VariableRegistryError::Writable(
            VariableId::new("aB.z").unwrap()
        ))
    );
    assert_eq!(
        registry.register_module(&a, &[text("aB.x")], None),
        Err(VariableRegistryError::NoSource(a.clone()))
    );
    // The refused attempts left the first registration as it was.
    assert!(registry.get(&VariableId::new("aB.x").unwrap()).is_some());
}

#[test]
fn registration_follows_the_module_and_unavailable_variables_keep_their_references() {
    let profile = testing::with_projects("Work", &["SHOP"]);
    let mut registry = VariableRegistry::new();
    let git = module("git");
    // Before the module is registered, its references are unavailable,
    // not invalid and not deleted.
    assert_eq!(
        resolve(&registry, "git.branch", &profile),
        Resolution::Unavailable {
            owner: "git".into()
        }
    );
    registry
        .register_module(
            &git,
            &[text("git.branch")],
            fixed(VariableValue::String("main".into())),
        )
        .unwrap();
    assert!(matches!(
        resolve(&registry, "git.branch", &profile),
        Resolution::Value { value: VariableValue::String(text), .. } if text == "main"
    ));
    // An id the owner does not declare is unknown.
    assert_eq!(
        resolve(&registry, "git.tag", &profile),
        Resolution::Missing(MissingReason::UnknownVariable)
    );
    registry.set_available(&git, Some("the Git module is disabled".into()));
    let branch = registry
        .get(&VariableId::new("git.branch").unwrap())
        .unwrap();
    assert_eq!(branch.unavailable, Some("the Git module is disabled"));
    assert_eq!(
        *branch.owner,
        VariableOwner::Module {
            module: git.clone()
        }
    );
    assert_eq!(
        resolve(&registry, "git.branch", &profile),
        Resolution::Unavailable {
            owner: "git".into()
        }
    );
    // Registering again keeps the availability.
    registry
        .register_module(
            &git,
            &[text("git.branch")],
            fixed(VariableValue::String("main".into())),
        )
        .unwrap();
    assert!(
        registry
            .get(&VariableId::new("git.branch").unwrap())
            .unwrap()
            .unavailable
            .is_some()
    );
    registry.set_available(&git, None);
    assert_eq!(registry.unregister_module(&git), Some(None));
    assert!(
        registry
            .get(&VariableId::new("git.branch").unwrap())
            .is_none()
    );
    assert_eq!(
        resolve(&registry, "git.branch", &profile),
        Resolution::Unavailable {
            owner: "git".into()
        }
    );
    assert_eq!(registry.unregister_module(&git), None);
}

#[test]
fn values_keep_their_declared_type_and_sensitivity() {
    let profile = testing::with_projects("Work", &["SHOP"]);
    let mut registry = VariableRegistry::new();
    let vault = module("vault");
    let pin = VariableDeclaration {
        sensitive: true,
        ..text("vault.pin")
    };
    registry
        .register_module(&vault, &[pin], fixed(VariableValue::String("1234".into())))
        .unwrap();
    assert!(matches!(
        resolve(&registry, "vault.pin", &profile),
        Resolution::Value {
            sensitive: true,
            ..
        }
    ));
    // A source that answers with another type than declared provides
    // nothing: no implicit conversion.
    let counter = module("counter");
    registry
        .register_module(
            &counter,
            &[VariableDeclaration::new(
                "counter.count",
                "Count",
                VariableType::Integer,
                DeclaredScope::Machine,
            )],
            fixed(VariableValue::String("12".into())),
        )
        .unwrap();
    assert_eq!(
        resolve(&registry, "counter.count", &profile),
        Resolution::Missing(MissingReason::NoValue)
    );
}

#[test]
fn core_variables_resolve_from_the_context() {
    let profile = testing::with_projects("Work", &["SHOP"]);
    let registry = VariableRegistry::new();
    assert!(matches!(
        resolve(&registry, "system.profile.current.name", &profile),
        Resolution::Value { value: VariableValue::String(name), .. } if name == "Work"
    ));
    assert!(matches!(
        resolve(&registry, "system.platform", &profile),
        Resolution::Value { value: VariableValue::String(os), .. } if os == "linux"
    ));
    assert_eq!(
        resolve(&registry, "system.device.current.id", &profile),
        Resolution::Missing(MissingReason::NoDevice)
    );
    assert_eq!(
        resolve(&registry, "workflow.execution.id", &profile),
        Resolution::UnavailableUntilRuntime
    );
    // Another profile than the context's resolves nothing.
    let other = testing::with_projects("Home", &[]);
    let context = ResolutionContext::preview(profile.id);
    assert_eq!(
        registry.resolve(
            &VariableId::new("system.profile.current.name").unwrap(),
            &environment(&context, &other)
        ),
        Resolution::Missing(MissingReason::OtherProfile)
    );
}

#[test]
fn the_environment_gives_the_project_and_device_of_the_context() {
    let profile = testing::with_projects("Work", &["SHOP"]);
    let shop = profile.projects[0].id;
    let context = ResolutionContext::preview(profile.id);
    assert_eq!(
        environment(&context, &profile).project().unwrap_err(),
        Resolution::Missing(MissingReason::NoProject)
    );
    let active = context
        .clone()
        .with_project(Some(shop), ProjectSource::Application);
    assert_eq!(environment(&active, &profile).project().unwrap().id, shop);
    // The active project never stands in for a run's project.
    let run = context
        .clone()
        .with_project(Some(shop), ProjectSource::Execution);
    assert_eq!(
        environment(&run, &profile).project().unwrap_err(),
        Resolution::UnavailableUntilRuntime
    );
    let foreign = context.with_project(Some(ProjectId::new()), ProjectSource::Explicit);
    assert_eq!(
        environment(&foreign, &profile).project().unwrap_err(),
        Resolution::Missing(MissingReason::OtherProfile)
    );
    let device = DeviceId {
        model: deckpilot_device::DeviceModelId::new("elgato.mk2"),
        serial: "A1".into(),
    };
    let with_device = active.with_device(Some(device));
    let environment = environment(&with_device, &profile);
    // An unknown model: nobody can describe it, the bare id stands in.
    let descriptor = environment.device().unwrap();
    assert_eq!(descriptor.reference_id(), "elgato.mk2#A1");
    assert_eq!(descriptor.display_name(), None);
}

#[test]
fn the_device_slot_reads_the_generic_descriptor() {
    use crate::variables::{DeviceContext, current_descriptor, doubles::FixedDevice};
    use deckpilot_device::{DeviceModelId, ModelCatalog, models};
    let profile = testing::with_projects("Work", &[]);
    let device = DeviceId {
        model: DeviceModelId::new(models::STREAM_DECK_MK2_ID),
        serial: "A1".into(),
    };
    let catalog = ModelCatalog::builtin();
    // In the core: the current device, described by the catalog.
    let fixed = FixedDevice(Some(device.clone()));
    let described = current_descriptor(&fixed, &catalog).unwrap();
    assert_eq!(described.device_id(), fixed.current_device().unwrap());
    assert_eq!(described.driver, None);
    assert!(current_descriptor(&FixedDevice(None), &catalog).is_none());

    let context = ResolutionContext::preview(profile.id).with_device(Some(device.clone()));
    let environment = VariableEnvironment {
        context: &context,
        profile: &profile,
        os: Os::Linux,
        live: &catalog,
        machine: None,
        private_paths: true,
    };
    let slot = environment.device().unwrap();
    assert_eq!(slot.reference_id(), device.to_string());
    assert_eq!(
        slot.display_name().as_deref(),
        Some(described.display_name.as_str())
    );
    // `system.device.current.id` keeps its value: `model#serial`.
    assert_eq!(
        VariableRegistry::new().resolve(
            &VariableId::new("system.device.current.id").unwrap(),
            &environment
        ),
        Resolution::Value {
            value: VariableValue::String(format!("{}#A1", models::STREAM_DECK_MK2_ID)),
            source: ValueSource::System,
            sensitive: false,
        }
    );
}

#[test]
fn every_alias_names_a_module_owned_id_and_is_deprecated() {
    let mut aliases: Vec<&str> = Vec::new();
    for alias in ALIASES {
        let canonical = alias.alias.canonical();
        assert_eq!(canonical.as_str(), alias.canonical);
        assert!(!canonical.is_core(), "{}", alias.canonical);
        assert_eq!(
            canonical.namespace(),
            module_namespace(&module(alias.owner)),
            "{}",
            alias.canonical
        );
        let deprecation = alias.alias.deprecation().unwrap();
        assert_eq!(deprecation.canonical, canonical);
        assert_eq!(deprecation.since, "0.6.0");
        aliases.push(alias.alias.path());
    }
    assert_eq!(
        aliases,
        [
            "system.project.current.id",
            "system.project.current.key",
            "system.project.current.name",
            "system.work.session.id",
            "system.work.session.state",
            "system.work.session.startedAt",
            "system.work.session.elapsedSeconds",
            "system.work.session.projectId",
            "system.work.session.canFinish",
        ]
    );
    // Core variables are their own canonical id.
    assert_eq!(
        SystemVariable::Platform.canonical().as_str(),
        "system.platform"
    );
    assert!(SystemVariable::Platform.deprecation().is_none());
    // Every legacy id is either a core variable or an alias.
    for variable in SystemVariable::ALL {
        let core = VariableRegistry::new()
            .get(&VariableId::new(variable.path()).unwrap())
            .is_some();
        assert!(core != variable.alias().is_some(), "{variable:?}");
    }
}

#[test]
fn declarations_serialize_for_the_app() {
    let declaration = VariableDeclaration::new(
        "projects.current.key",
        "Project key",
        VariableType::String,
        DeclaredScope::Project,
    )
    .describe("Key of the project in the context")
    .requires(Requirement::Project);
    let json = serde_json::to_value(&declaration).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "id": "projects.current.key",
            "name": "Project key",
            "description": "Key of the project in the context",
            "valueType": {"type": "string"},
            "scope": "project",
            "requires": ["project"],
            "readOnly": true,
        })
    );
    // Read-only unless said otherwise.
    let mut minimal = json;
    minimal.as_object_mut().unwrap().remove("readOnly");
    assert_eq!(
        serde_json::from_value::<VariableDeclaration>(minimal).unwrap(),
        declaration
    );
    assert_eq!(
        serde_json::to_value(VariableOwner::Module {
            module: module("projects")
        })
        .unwrap(),
        serde_json::json!({"kind": "module", "module": "projects"})
    );
}

/// The app's copy of the aliases, used with agents before protocol 9.
const FRONTEND_CATALOG: &str =
    include_str!("../../../../../apps/desktop/src/lib/variable-catalog.ts");

#[test]
fn the_frontend_mirrors_every_alias() {
    let compact: String = FRONTEND_CATALOG
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        // Trailing commas of multi-line objects.
        .replace(",}", "}");
    for alias in ALIASES {
        let entry = format!(
            "\"{}\":{{canonical:\"{}\",owner:\"{}\"}}",
            alias.alias.path(),
            alias.canonical,
            alias.owner
        );
        assert!(
            compact.contains(&entry),
            "variable-catalog.ts lacks {entry}"
        );
    }
}

/// The app's copy of the module namespaces a reference may start with.
const FRONTEND_VARIABLES: &str = include_str!("../../../../../apps/desktop/src/lib/variables.ts");

#[test]
fn the_frontend_knows_the_module_namespaces() {
    let list = MODULE_NAMESPACES
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ");
    assert!(
        FRONTEND_VARIABLES.contains(&format!("MODULE_NAMESPACES = [{list}]")),
        "variables.ts lacks MODULE_NAMESPACES = [{list}]"
    );
}

#[test]
fn the_frontend_knows_the_plugin_root() {
    assert!(
        FRONTEND_VARIABLES.contains(&format!("PLUGIN_ROOT = \"{PLUGIN_ROOT}\"")),
        "variables.ts lacks PLUGIN_ROOT = \"{PLUGIN_ROOT}\""
    );
}

// ------------------------------------------------------- plugin namespaces

#[test]
fn plugin_namespaces_are_under_the_plugins_root() {
    assert!(RESERVED_ROOTS.contains(&PLUGIN_ROOT));
    assert!(!MODULE_NAMESPACES.contains(&PLUGIN_ROOT));
    assert_eq!(
        module_namespace(&module("acme.github-prs")),
        "plugins.acme.githubPrs"
    );
    assert_eq!(
        module_namespace(&module("my-co.hello-weather2")),
        "plugins.myCo.helloWeather2"
    );
    let id = VariableId::new("plugins.acme.githubPrs.open.count").unwrap();
    assert_eq!(id.namespace(), "plugins");
    assert_eq!(id.owner_namespace(), "plugins.acme.githubPrs");
    assert_eq!(id.plugin_owner(), Some(module("acme.github-prs")));
    // Built-in ids keep their one-segment namespace and have no plugin.
    let projects = VariableId::new("projects.current.id").unwrap();
    assert_eq!(projects.owner_namespace(), "projects");
    assert_eq!(projects.plugin_owner(), None);
    // Ids under `plugins` that name no plugin id, or no variable.
    for bad in [
        "plugins.acme.githubPrs",
        "plugins.a.githubPrs.x",
        "plugins.acme.github_prs.x",
        "plugins.Acme.prs.x",
        "plugins.acme.p.x",
        "plugins.acme.2prs.x",
    ] {
        if let Ok(id) = VariableId::new(bad) {
            assert_eq!(id.plugin_owner(), None, "{bad}");
        }
    }
    // The camel case is injective: every plugin id comes back.
    for plugin in ["acme.github-prs", "a1.b2-c3", "my-co.x1-y-z", "ab.cd"] {
        let namespace = module_namespace(&module(plugin));
        let id = VariableId::new(format!("{namespace}.value")).unwrap();
        assert_eq!(id.plugin_owner(), Some(module(plugin)), "{plugin}");
        assert_eq!(id.owner_namespace(), namespace);
    }
}

#[test]
fn a_plugin_registers_only_inside_its_namespace() {
    let profile = testing::with_projects("Work", &["SHOP"]);
    let mut registry = VariableRegistry::new();
    let plugin = module("acme.github-prs");
    let value = || fixed(VariableValue::String("7".into()));
    // Not installed: its references are unavailable, named by its id.
    assert_eq!(
        resolve(&registry, "plugins.acme.githubPrs.open", &profile),
        Resolution::Unavailable {
            owner: "acme.github-prs".into()
        }
    );
    // Outside its namespace: another plugin's, a built-in's, no root.
    for outside in [
        "plugins.acme.githubPr.open",
        "plugins.other.githubPrs.open",
        "acmeGithubPrs.open",
        "projects.current.id",
    ] {
        assert!(
            matches!(
                registry.register_module(&plugin, &[text(outside)], value()),
                Err(VariableRegistryError::Namespace { .. })
            ),
            "{outside}"
        );
    }
    // A built-in module cannot declare under `plugins`, nor own the root.
    assert!(matches!(
        registry.register_module(
            &module("git"),
            &[text("plugins.acme.githubPrs.open")],
            value()
        ),
        Err(VariableRegistryError::Namespace { .. })
    ));
    assert!(matches!(
        registry.register_module(&module("plugins"), &[text("plugins.x")], value()),
        Err(VariableRegistryError::ReservedNamespace { .. })
    ));
    registry
        .register_module(
            &plugin,
            &[
                text("plugins.acme.githubPrs.open"),
                text("plugins.acme.githubPrs.review.mine.count"),
            ],
            value(),
        )
        .unwrap();
    assert!(matches!(
        resolve(&registry, "plugins.acme.githubPrs.open", &profile),
        Resolution::Value { value: VariableValue::String(v), .. } if v == "7"
    ));
    // An id the plugin does not declare is unknown, not unavailable.
    assert_eq!(
        resolve(&registry, "plugins.acme.githubPrs.closed", &profile),
        Resolution::Missing(MissingReason::UnknownVariable)
    );
    // Another plugin of the same publisher is another owner.
    assert_eq!(
        resolve(&registry, "plugins.acme.helloWeather.temperature", &profile),
        Resolution::Unavailable {
            owner: "acme.hello-weather".into()
        }
    );
    assert_eq!(
        registry.namespace_owner("plugins.acme.githubPrs"),
        Some(VariableOwner::Module {
            module: plugin.clone()
        })
    );
    registry.set_available(&plugin, Some("the plugin is disabled".into()));
    assert_eq!(
        resolve(&registry, "plugins.acme.githubPrs.open", &profile),
        Resolution::Unavailable {
            owner: "acme.github-prs".into()
        }
    );
    registry.unregister_module(&plugin);
    assert_eq!(
        resolve(&registry, "plugins.acme.githubPrs.open", &profile),
        Resolution::Unavailable {
            owner: "acme.github-prs".into()
        }
    );
}

/// WP-C2: `projects.current.*` moved with the `projects` module to
/// `deckpilot.projects` (`plugins.deckpilot.projects.current.*`). The
/// module's own while it provides it; the plugin's once the module is
/// disabled or gone and the plugin declares it, available or not; as
/// before (the module unavailable) with neither. The core aliases
/// (`system.project.current.*`) chain to it.
#[test]
fn moved_module_variables_resolve_as_the_plugins() {
    let profile = Profile::new("Work");
    let projects = module("projects");
    let plugin = module("deckpilot.projects");
    let legacy = |registry: &mut VariableRegistry| {
        registry
            .register_module(
                &projects,
                &[text("projects.current.key")],
                fixed(VariableValue::String("BUILTIN".into())),
            )
            .unwrap();
    };
    let declared = |registry: &mut VariableRegistry| {
        registry
            .register_module(
                &plugin,
                &[text("plugins.deckpilot.projects.current.key")],
                fixed(VariableValue::String("PLUGIN".into())),
            )
            .unwrap();
    };
    let value = |text: &str| Resolution::Value {
        value: VariableValue::String(text.into()),
        source: ValueSource::System,
        sensitive: false,
    };
    let unavailable = |owner: &str| Resolution::Unavailable {
        owner: owner.into(),
    };

    // Every alias names a moved id of its module, under the plugin's
    // namespace, and keeps parsing in its legacy namespace.
    for alias in MODULE_VARIABLE_ALIASES {
        let legacy_id = VariableId::new(alias.legacy).unwrap();
        let canonical = VariableId::new(alias.canonical).unwrap();
        assert_eq!(
            legacy_id.namespace(),
            module_namespace(&module(alias.module))
        );
        assert!(MODULE_NAMESPACES.contains(&legacy_id.namespace()));
        assert_eq!(
            canonical.owner_namespace(),
            module_namespace(&module(alias.plugin))
        );
        assert_eq!(canonical.plugin_owner(), Some(module(alias.plugin)));
        assert_eq!(
            canonical.as_str().strip_suffix(legacy_id.name()).unwrap(),
            "plugins.deckpilot.projects."
        );
        assert_eq!(module_variable_alias(&legacy_id), Some(&alias));
        assert_eq!(module_variable_alias(&canonical), None);
    }
    for alias in ALIASES.iter().filter(|a| a.owner == "projects") {
        let canonical = VariableId::new(alias.canonical).unwrap();
        assert!(
            module_variable_alias(&canonical).is_some(),
            "{}",
            alias.canonical
        );
    }

    // Both: the module's.
    let mut both = VariableRegistry::new();
    legacy(&mut both);
    declared(&mut both);
    assert_eq!(
        resolve(&both, "projects.current.key", &profile),
        value("BUILTIN")
    );
    assert_eq!(
        resolve(&both, "plugins.deckpilot.projects.current.key", &profile),
        value("PLUGIN")
    );
    // The module disabled: the plugin's; the plugin disabled too: the
    // plugin is what is unavailable.
    both.set_available(&projects, Some("disabled".into()));
    assert_eq!(
        resolve(&both, "projects.current.key", &profile),
        value("PLUGIN")
    );
    both.set_available(&plugin, Some("disabled".into()));
    assert_eq!(
        resolve(&both, "projects.current.key", &profile),
        unavailable("deckpilot.projects")
    );
    // The module gone (WP-C6): the plugin's.
    let mut plugin_only = VariableRegistry::new();
    declared(&mut plugin_only);
    assert_eq!(
        resolve(&plugin_only, "projects.current.key", &profile),
        value("PLUGIN")
    );
    // Neither: as before.
    let mut module_only = VariableRegistry::new();
    legacy(&mut module_only);
    module_only.set_available(&projects, Some("disabled".into()));
    assert_eq!(
        resolve(&module_only, "projects.current.key", &profile),
        unavailable("projects")
    );
    assert_eq!(
        resolve(&VariableRegistry::new(), "projects.current.key", &profile),
        unavailable("projects")
    );
    // Other ids of the namespace are not aliased.
    assert_eq!(
        resolve(&plugin_only, "projects.current.other", &profile),
        unavailable("projects")
    );
}

/// The catalog's search reads labels and descriptions: a trigger variable
/// is found by "trigger" and never by another feature's words, such as
/// the work session's.
#[test]
fn trigger_variables_are_found_by_their_own_words_only() {
    use crate::variables::{CatalogFilter, ResolutionContext};
    let registry = VariableRegistry::new();
    let catalog = registry.catalog(&ResolutionContext::preview(crate::ProfileId::new()), false);
    let search = |query: &str| -> Vec<String> {
        let filter = CatalogFilter {
            query: query.into(),
            include_unavailable: true,
            ..CatalogFilter::default()
        };
        catalog
            .iter()
            .filter(|entry| filter.matches(entry))
            .map(|entry| entry.reference.to_string())
            .collect()
    };
    let found = search("trigger");
    assert_eq!(found.len(), SystemVariable::TRIGGER.len(), "{found:?}");
    for query in ["work session", "session", "project"] {
        assert!(
            search(query)
                .iter()
                .all(|r| !r.starts_with("workflow.trigger.")),
            "{query}: {:?}",
            search(query)
        );
    }
}

/// Every core variable has a name of its own: the run's state and the
/// workflow revision are not shown as a second and third "Run id".
#[test]
fn core_variables_have_distinct_names() {
    let declarations = core_declarations();
    let name = |id: &str| {
        declarations
            .iter()
            .find(|d| d.id.as_str() == id)
            .unwrap_or_else(|| panic!("{id} is declared"))
    };
    for (id, expected, variable) in [
        (
            "workflow.execution.id",
            "Run id",
            SystemVariable::WorkflowExecutionId,
        ),
        ("workflow.state", "Run state", SystemVariable::WorkflowState),
        (
            "workflow.revision",
            "Workflow revision",
            SystemVariable::WorkflowRevision,
        ),
    ] {
        let declaration = name(id);
        assert_eq!(declaration.name, expected, "{id}");
        // The description is the expression language's (`SystemVariable::description`).
        assert_eq!(declaration.description, variable.description(), "{id}");
    }
    let mut names: Vec<_> = declarations.iter().map(|d| d.name.as_str()).collect();
    names.sort_unstable();
    let count = names.len();
    names.dedup();
    assert_eq!(names.len(), count, "two core variables share a name");
}
