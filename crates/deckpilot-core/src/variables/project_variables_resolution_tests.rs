//! Project variables through the registry and the resolver
//! (`projects.current.<key>`): the effective value of the context's
//! project, availability with the Projects plugin, the reasons of a
//! missing value, key titles, older protocols, the `remoteUrl` member and
//! the run capture. Fixture data only.

use std::collections::BTreeMap;

use super::project_variables::{
    ProjectVariableDefinition, ProjectVariableKey, ProjectVariableType, reference_key,
};
use super::structured_tests::{Fixture, fixture};
use super::*;
use crate::graph::CapturedContext;

fn key(text: &str) -> ProjectVariableKey {
    ProjectVariableKey::new(text).unwrap()
}

fn argv(items: &[&str]) -> VariableValue {
    VariableValue::Argv(items.iter().map(|i| (*i).to_owned()).collect())
}

/// The structured fixture (SHOP, SOLO) with project variables: SHOP
/// overrides `command`, SOLO inherits; `token` is required and unset;
/// SHOP's `port` no longer fits (its rules changed).
fn with_variables() -> Fixture {
    let mut f = fixture();
    let mut command = ProjectVariableDefinition::new(key("command"), ProjectVariableType::Argv);
    command.default = Some(argv(&["bonprix", "status"]));
    let mut token = ProjectVariableDefinition::new(key("token"), ProjectVariableType::SecretRef);
    token.required = true;
    let mut port = ProjectVariableDefinition::new(key("port"), ProjectVariableType::Integer);
    port.validation.max = Some(100);
    f.profile.project_variables = vec![
        ProjectVariableDefinition::environment(),
        command,
        token,
        port,
    ];
    let shop = &mut f.profile.projects[0];
    shop.variables
        .insert(key("command"), argv(&["bonprix", "start", "--frg"]));
    shop.variables
        .insert(key("environment"), VariableValue::String("frg".into()));
    shop.variables
        .insert(key("port"), VariableValue::Integer(8080));
    f
}

fn value(resolution: &Resolution) -> Option<&VariableValue> {
    match resolution {
        Resolution::Value { value, .. } => Some(value),
        _ => None,
    }
}

#[test]
fn the_context_project_s_effective_value_resolves_in_both_spellings() {
    let f = with_variables();
    for reference in [
        "projects.current.command",
        "plugins.deckpilot.projects.current.command",
    ] {
        assert_eq!(
            value(&f.resolve(reference, "SHOP", true)),
            Some(&argv(&["bonprix", "start", "--frg"])),
            "{reference}"
        );
        assert_eq!(
            value(&f.resolve(reference, "SOLO", true)),
            Some(&argv(&["bonprix", "status"])),
            "{reference}"
        );
    }
    let Resolution::Value { source, .. } = f.resolve("projects.current.command", "SHOP", true)
    else {
        panic!()
    };
    assert!(matches!(source, ValueSource::Scope { .. }), "{source:?}");
    let Resolution::Value { source, .. } = f.resolve("projects.current.command", "SOLO", true)
    else {
        panic!()
    };
    assert_eq!(source, ValueSource::Default);
    // The built-in environment: SOLO inherits its empty default.
    assert_eq!(
        value(&f.resolve("projects.current.environment", "SOLO", true)),
        Some(&VariableValue::String(String::new()))
    );
    // Names `projects.current` already has stay theirs.
    assert_eq!(
        value(&f.resolve("plugins.deckpilot.projects.current.key", "SHOP", true)),
        Some(&VariableValue::String("SHOP".into()))
    );
    assert_eq!(reference_key("projects.current.key"), None);
    assert_eq!(
        reference_key("projects.current.environment"),
        Some("environment")
    );
    assert_eq!(reference_key("projects.current.a.b"), None);
}

#[test]
fn missing_values_say_why_without_a_value() {
    let f = with_variables();
    let missing = |reference: &str, project: &str| f.resolve(reference, project, true);
    assert_eq!(
        missing("projects.current.nope", "SHOP"),
        Resolution::Missing(MissingReason::UnknownVariable)
    );
    assert_eq!(
        missing("projects.current.token", "SHOP"),
        Resolution::Missing(MissingReason::RequiredWithoutValue)
    );
    assert_eq!(
        missing("projects.current.port", "SHOP"),
        Resolution::Missing(MissingReason::InvalidValue)
    );
    assert_eq!(
        missing("projects.current.port", "SOLO"),
        Resolution::Missing(MissingReason::NoValue)
    );
    // No project in the context.
    let context = ResolutionContext::preview(f.profile.id);
    assert_eq!(
        f.resolver(true).resolve(
            &VariableRef::parse("projects.current.command").unwrap(),
            &context
        ),
        Resolution::Missing(MissingReason::NoProject)
    );
    // Messages name the reference and what to do, never a value.
    let error = bind(
        "args",
        &ParameterKind::Text {
            multiline: false,
            max_length: None,
        },
        &VariableRef::parse("projects.current.nope").unwrap(),
        Resolution::Missing(MissingReason::UnknownVariable),
    )
    .unwrap_err();
    assert_eq!(error.code(), "reference-missing");
    assert!(
        error
            .to_string()
            .contains("define it in Projects › Variables"),
        "{error}"
    );
}

#[test]
fn availability_follows_the_projects_plugin() {
    let mut f = with_variables();
    let id = crate::ModuleId::new("deckpilot.projects").unwrap();
    f.registry.set_available(&id, Some("disabled".into()));
    assert_eq!(
        f.resolve("projects.current.command", "SHOP", true),
        Resolution::Unavailable {
            owner: "deckpilot.projects".into()
        }
    );
    assert!(!f.registry.project_variables_available());
    f.registry = VariableRegistry::new();
    assert_eq!(
        f.resolve("projects.current.command", "SHOP", true),
        Resolution::Unavailable {
            owner: "deckpilot.projects".into()
        }
    );
    let catalog = f
        .registry
        .project_variable_catalog(&f.profile, &f.context("SHOP"));
    assert!(
        catalog
            .iter()
            .all(|entry| entry.availability == ReferenceAvailability::Unavailable)
    );
}

#[test]
fn argv_fills_one_argument_per_line_and_never_text() {
    let f = with_variables();
    let resolution = f.resolve("projects.current.command", "SHOP", true);
    let lines = ParameterKind::Lines {
        item_label: None,
        max_items: None,
        max_length: None,
    };
    let reference = VariableRef::parse("projects.current.command").unwrap();
    assert_eq!(
        bind("args", &lines, &reference, resolution.clone()).unwrap(),
        crate::ParameterValue::Text("bonprix\nstart\n--frg".into())
    );
    let error = bind(
        "message",
        &ParameterKind::Text {
            multiline: true,
            max_length: None,
        },
        &reference,
        resolution,
    )
    .unwrap_err();
    assert_eq!(error.code(), "reference-type");
    // A key shows text values only: a command never, a string yes.
    let shown = f.display("{{ projects.current.environment }}", "SHOP");
    assert_eq!(shown.text, "frg");
    let hidden = f.display("{{ projects.current.command }}", "SHOP");
    assert_eq!(hidden.text, UNRESOLVED_MARKER);
}

#[test]
fn older_clients_see_argv_as_json_and_the_new_reasons_as_no_value() {
    let resolved = ReferenceStatus::Resolved {
        value: argv(&["bonprix", "status"]),
        source: ValueSource::Default,
    };
    assert_eq!(resolved.clone().for_protocol(25), resolved);
    assert_eq!(
        resolved.for_protocol(24),
        ReferenceStatus::Resolved {
            value: VariableValue::Json(serde_json::json!(["bonprix", "status"])),
            source: ValueSource::Default,
        }
    );
    for reason in [
        MissingReason::RequiredWithoutValue,
        MissingReason::InvalidValue,
    ] {
        let status = ReferenceStatus::Missing { reason };
        assert_eq!(status.clone().for_protocol(25), status);
        assert_eq!(
            status.for_protocol(24),
            ReferenceStatus::Missing {
                reason: MissingReason::NoValue
            }
        );
    }
    assert_eq!(VariableType::Argv.for_protocol(24), VariableType::Json);
    assert_eq!(VariableType::Argv.for_protocol(25), VariableType::Argv);
    let f = with_variables();
    let catalog = f
        .registry
        .project_variable_catalog(&f.profile, &f.context("SHOP"));
    let command = catalog
        .iter()
        .find(|e| e.reference.to_string() == "projects.current.command")
        .unwrap();
    assert_eq!(command.availability, ReferenceAvailability::Available);
    assert_eq!(command.value_type, VariableType::Argv);
    assert_eq!(
        command.clone().for_protocol(24).unwrap().value_type,
        VariableType::Json
    );
}

/// Decision OD-2: `remoteUrl` is `remote.url`, with its rules.
#[test]
fn remote_url_is_an_alias_of_the_primary_remote_s_url() {
    let f = with_variables();
    for reference in [
        "projects.current.repositories.cms.remoteUrl",
        "projects.current.repository.remoteUrl",
    ] {
        assert_eq!(
            value(&f.resolve(reference, "SHOP", true)),
            Some(&VariableValue::String("https://github.com/acme/cms".into())),
            "{reference}"
        );
    }
    let shown = f.display("{{ projects.current.repository.remoteUrl }}", "SHOP");
    assert_eq!(shown.text, UNRESOLVED_MARKER, "never on a key");
}

/// Decision OD-5: a run continues with what it captured, whatever changed;
/// a snapshot of version 1 (no capture) still reads.
#[test]
fn a_capture_puts_back_what_the_run_started_with() {
    let f = with_variables();
    let captured = CapturedContext::capture(&f.profile, &f.machine, 1);
    let json = serde_json::to_value(&captured).unwrap();
    assert_eq!(
        serde_json::from_value::<CapturedContext>(json).unwrap(),
        captured
    );

    let mut today = f.profile.clone();
    today.project_variables[1].default = Some(argv(&["other"]));
    today.projects[0].variables.clear();
    today.projects[0].repositories.clear();
    let mut machine = crate::MachineConfig::new(crate::Os::current());
    captured.apply(&mut today, &mut machine);
    assert_eq!(today.project_variables, f.profile.project_variables);
    assert_eq!(today.projects[0].variables, f.profile.projects[0].variables);
    assert_eq!(
        today.projects[0].repositories,
        f.profile.projects[0].repositories
    );
    assert_eq!(machine.bindings, f.machine.bindings);

    // A capture of a newer format changes nothing.
    let newer = CapturedContext {
        format: crate::graph::CAPTURE_FORMAT + 1,
        ..captured
    };
    let mut untouched = f.profile.clone();
    untouched.projects[0].variables = BTreeMap::new();
    let before = untouched.clone();
    newer.apply(
        &mut untouched,
        &mut crate::MachineConfig::new(crate::Os::current()),
    );
    assert_eq!(untouched, before);
}

/// A damaged or tampered capture is checked again when it is put back:
/// invalid definitions are left out (their references are unknown), a
/// value that does not fit is `invalidValue` when it resolves, invalid
/// repositories keep today's, and only folder bindings of the captured
/// repositories' resources come back, never another resource's.
#[test]
fn a_capture_is_checked_again_when_it_is_put_back() {
    let f = with_variables();
    let mut captured = CapturedContext::capture(&f.profile, &f.machine, 1);
    let mut reserved = ProjectVariableDefinition::new(key("command"), ProjectVariableType::String);
    reserved.key = serde_json::from_value(serde_json::json!("repository")).unwrap();
    captured.definitions.push(reserved);
    let shop = f.profile.projects[0].id;
    let entry = captured.projects.get_mut(&shop).unwrap();
    entry
        .variables
        .insert(key("environment"), VariableValue::Integer(3));
    entry.folders.push(crate::MachineResourceBinding {
        key: crate::ResourceKey::new("terminal.program").unwrap(),
        kind: crate::ResourceKind::Application,
        value: "/bin/sh".into(),
    });
    let solo = f.profile.projects[1].id;
    let solo_entry = captured.projects.get_mut(&solo).unwrap();
    solo_entry
        .repositories
        .push(solo_entry.repositories[0].clone());

    let mut profile = f.profile.clone();
    let mut machine = crate::MachineConfig::new(crate::Os::current());
    captured.apply(&mut profile, &mut machine);
    assert!(
        profile
            .project_variables
            .iter()
            .all(|d| d.key.as_str() != "repository")
    );
    assert!(
        machine
            .binding(&crate::ResourceKey::new("terminal.program").unwrap())
            .is_none()
    );
    assert_eq!(machine.bindings, f.machine.bindings);
    assert_eq!(
        profile.projects[1].repositories,
        f.profile.projects[1].repositories
    );
    let applied = Fixture {
        profile,
        machine,
        registry: f.registry.clone(),
    };
    assert_eq!(
        applied.resolve("projects.current.environment", "SHOP", true),
        Resolution::Missing(MissingReason::InvalidValue)
    );
    assert_eq!(
        value(&applied.resolve("projects.current.command", "SHOP", true)),
        Some(&argv(&["bonprix", "start", "--frg"]))
    );
}

/// A capture never changes a binding's kind: a captured folder of a
/// repository whose resource (`terminal.program`) is bound to a program on
/// this computer today is not put back over it.
#[test]
fn a_capture_never_turns_a_program_binding_into_a_folder() {
    let mut f = with_variables();
    let program = crate::ResourceKey::new("terminal.program").unwrap();
    f.profile.projects[1].repositories[0].resource = program.clone();
    f.machine.set_binding(crate::MachineResourceBinding {
        key: program.clone(),
        kind: crate::ResourceKind::Directory,
        value: "/captured/folder".into(),
    });
    let captured = CapturedContext::capture(&f.profile, &f.machine, 1);

    let mut today = crate::MachineConfig::new(crate::Os::current());
    today.set_binding(crate::MachineResourceBinding {
        key: program.clone(),
        kind: crate::ResourceKind::Application,
        value: "/usr/local/bin/bonprix".into(),
    });
    let mut profile = f.profile.clone();
    captured.apply(&mut profile, &mut today);
    let binding = today.binding(&program).unwrap();
    assert_eq!(binding.kind, crate::ResourceKind::Application);
    assert_eq!(binding.value, "/usr/local/bin/bonprix");

    // Unbound today, or a folder today: the captured folder comes back.
    let mut unbound = crate::MachineConfig::new(crate::Os::current());
    captured.apply(&mut f.profile.clone(), &mut unbound);
    assert_eq!(unbound.binding(&program).unwrap().value, "/captured/folder");
}
