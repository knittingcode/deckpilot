//! Tests of [`super`]: definitions, validation, overrides and effective
//! values. Fixture data only.

use std::collections::BTreeMap;

use super::*;
use crate::CredentialId;

fn key(text: &str) -> ProjectVariableKey {
    ProjectVariableKey::new(text).unwrap()
}

fn argv(items: &[&str]) -> VariableValue {
    VariableValue::Argv(items.iter().map(|i| (*i).to_owned()).collect())
}

fn command() -> ProjectVariableDefinition {
    ProjectVariableDefinition {
        label: "Command".into(),
        description: "What runs for this project".into(),
        default: Some(argv(&["bonprix", "status"])),
        required: true,
        ..ProjectVariableDefinition::new(key("command"), ProjectVariableType::Argv)
    }
}

fn with_environment(
    mut definitions: Vec<ProjectVariableDefinition>,
) -> Vec<ProjectVariableDefinition> {
    definitions.insert(0, ProjectVariableDefinition::environment());
    definitions
}

#[test]
fn keys_follow_one_spelling() {
    for good in ["command", "a", "suffix_2", &"x".repeat(32)] {
        assert!(ProjectVariableKey::new(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "Command",
        "2nd",
        "_x",
        "with-dash",
        "dot.ted",
        "żółw",
        &"x".repeat(33),
    ] {
        assert_eq!(
            ProjectVariableKey::new(bad),
            Err(ProjectVariableError::InvalidKey(bad.to_owned())),
            "{bad}"
        );
    }
    assert!(serde_json::from_str::<ProjectVariableKey>("\"Bad\"").is_err());
}

/// Criterion: no duplicate keys, no collision with what
/// `projects.current.*` already names.
#[test]
fn reserved_and_duplicate_keys_are_refused() {
    for reserved in RESERVED_PROJECT_VARIABLE_KEYS {
        let definition = ProjectVariableDefinition::new(key(reserved), ProjectVariableType::String);
        let error = definition.check().unwrap_err();
        assert_eq!(
            error,
            ProjectVariableError::ReservedKey((*reserved).to_owned())
        );
        assert_eq!(error.code(), "reservedKey");
    }
    let twice = with_environment(vec![command(), command()]);
    assert_eq!(
        check_definitions(&twice),
        Err(ProjectVariableError::DuplicateKey("command".into()))
    );
    let many: Vec<_> = (0..MAX_PROJECT_VARIABLES)
        .map(|i| ProjectVariableDefinition::new(key(&format!("v{i}")), ProjectVariableType::String))
        .collect();
    assert_eq!(
        check_definitions(&with_environment(many)),
        Err(ProjectVariableError::TooMany)
    );
    check_definitions(&with_environment(vec![command()])).unwrap();
    // The built-in one cannot be dropped, retyped or invented.
    assert_eq!(
        check_definitions(&[command()]),
        Err(ProjectVariableError::Builtin("environment".into()))
    );
    let current = with_environment(vec![command()]);
    assert_eq!(
        replace_definitions(&current, vec![command()]),
        Err(ProjectVariableError::Builtin("environment".into()))
    );
    let mut retyped = ProjectVariableDefinition::environment();
    retyped.value_type = ProjectVariableType::Integer;
    retyped.default = None;
    assert_eq!(
        replace_definitions(&current, vec![retyped]),
        Err(ProjectVariableError::InvalidType("environment".into()))
    );
    let mut fake = command();
    fake.builtin = true;
    assert_eq!(
        replace_definitions(&current, with_environment(vec![fake])),
        Err(ProjectVariableError::Builtin("command".into()))
    );
    let mut relabelled = ProjectVariableDefinition::environment();
    relabelled.label = "Stage".into();
    relabelled.default = Some(VariableValue::String("dev".into()));
    replace_definitions(&current, vec![relabelled]).unwrap();
}

#[test]
fn definitions_check_labels_validation_and_defaults() {
    let mut bad_label = command();
    bad_label.label = " padded".into();
    assert_eq!(bad_label.check().unwrap_err().code(), "invalidLabel");
    let mut long = command();
    long.description = "d".repeat(513);
    assert_eq!(long.check().unwrap_err().code(), "invalidDescription");

    let string = |validation: ProjectVariableValidation| ProjectVariableDefinition {
        validation,
        ..ProjectVariableDefinition::new(key("suffix"), ProjectVariableType::String)
    };
    for (validation, reason) in [
        (
            ProjectVariableValidation {
                min: Some(1),
                ..Default::default()
            },
            ValueIssue::NotForType,
        ),
        (
            ProjectVariableValidation {
                pattern: Some("(".into()),
                ..Default::default()
            },
            ValueIssue::Pattern,
        ),
        (
            ProjectVariableValidation {
                pattern: Some("a".repeat(MAX_PATTERN_CHARS + 1)),
                ..Default::default()
            },
            ValueIssue::Pattern,
        ),
        (
            ProjectVariableValidation {
                max_length: Some(0),
                ..Default::default()
            },
            ValueIssue::Limit,
        ),
        (
            ProjectVariableValidation {
                choices: vec!["a".into(), "a".into()],
                ..Default::default()
            },
            ValueIssue::Choices,
        ),
    ] {
        assert_eq!(
            string(validation).check(),
            Err(ProjectVariableError::InvalidValidation {
                key: "suffix".into(),
                reason
            })
        );
    }
    let mut range = ProjectVariableDefinition::new(key("port"), ProjectVariableType::Integer);
    range.validation = ProjectVariableValidation {
        min: Some(10),
        max: Some(1),
        ..Default::default()
    };
    assert_eq!(range.check().unwrap_err().code(), "invalidValidation");

    let mut default = command();
    default.default = Some(VariableValue::String("bonprix status".into()));
    assert_eq!(
        default.check(),
        Err(ProjectVariableError::InvalidDefault {
            key: "command".into(),
            reason: ValueIssue::WrongType
        })
    );
    command().check().unwrap();
    ProjectVariableDefinition::environment().check().unwrap();
}

#[test]
fn values_are_checked_against_type_and_validation() {
    let suffix = ProjectVariableDefinition {
        validation: ProjectVariableValidation {
            max_length: Some(5),
            pattern: Some("^[a-z-]*$".into()),
            ..Default::default()
        },
        ..ProjectVariableDefinition::new(key("suffix"), ProjectVariableType::String)
    };
    let s = |t: &str| VariableValue::String(t.into());
    assert_eq!(suffix.check_value(&s("")), Ok(()));
    assert_eq!(suffix.check_value(&s("--frg")), Ok(()));
    assert_eq!(suffix.check_value(&s("--plg-x")), Err(ValueIssue::TooLong));
    assert_eq!(suffix.check_value(&s("FRG")), Err(ValueIssue::Pattern));
    assert_eq!(suffix.check_value(&s("a\nb")), Err(ValueIssue::LineBreak));
    assert_eq!(suffix.check_value(&s("a\0")), Err(ValueIssue::LineBreak));
    assert_eq!(
        suffix.check_value(&argv(&["a"])),
        Err(ValueIssue::WrongType)
    );

    let choice = ProjectVariableDefinition {
        validation: ProjectVariableValidation {
            choices: vec!["dev".into(), "prod".into()],
            ..Default::default()
        },
        ..ProjectVariableDefinition::new(key("stage"), ProjectVariableType::String)
    };
    assert_eq!(choice.check_value(&s("dev")), Ok(()));
    assert_eq!(choice.check_value(&s("test")), Err(ValueIssue::Choices));

    let port = ProjectVariableDefinition {
        validation: ProjectVariableValidation {
            min: Some(1),
            max: Some(65535),
            ..Default::default()
        },
        ..ProjectVariableDefinition::new(key("port"), ProjectVariableType::Integer)
    };
    assert_eq!(port.check_value(&VariableValue::Integer(8080)), Ok(()));
    assert_eq!(
        port.check_value(&VariableValue::Integer(0)),
        Err(ValueIssue::OutOfRange)
    );

    let command = command();
    assert_eq!(
        command.check_value(&argv(&["bonprix", "start", "--frg"])),
        Ok(())
    );
    assert_eq!(command.check_value(&argv(&[])), Err(ValueIssue::Items));
    assert_eq!(
        command.check_value(&argv(&["bonprix", ""])),
        Err(ValueIssue::Item)
    );
    assert_eq!(
        command.check_value(&argv(&["bonprix", "start\n--evil"])),
        Err(ValueIssue::Item)
    );
    let many: Vec<String> = (0..=MAX_ARGV_ITEMS).map(|i| i.to_string()).collect();
    assert_eq!(
        command.check_value(&VariableValue::Argv(many)),
        Err(ValueIssue::Items)
    );

    let token = ProjectVariableDefinition::new(key("token"), ProjectVariableType::SecretRef);
    let reference = VariableValue::SecretRef(CredentialId::new("deploy.token").unwrap());
    assert_eq!(token.check_value(&reference), Ok(()));
    assert_eq!(token.check_value(&s("plain")), Err(ValueIssue::WrongType));
}

/// Criteria: override on/off; removing the override restores the
/// default; an explicit empty string is a value.
#[test]
fn empty_string_override_is_a_value_and_removal_inherits() {
    let suffix = ProjectVariableDefinition {
        default: Some(VariableValue::String("--all".into())),
        ..ProjectVariableDefinition::new(key("suffix"), ProjectVariableType::String)
    };
    let mut overrides = BTreeMap::new();
    let inherited = effective(&suffix, &overrides);
    assert_eq!(inherited.state, EffectiveState::Inherited);
    assert_eq!(inherited.source, Some(EffectiveSource::Default));
    assert_eq!(
        inherited.effective,
        Some(VariableValue::String("--all".into()))
    );

    overrides.insert(key("suffix"), VariableValue::String(String::new()));
    let empty = effective(&suffix, &overrides);
    assert_eq!(empty.state, EffectiveState::Overridden);
    assert_eq!(empty.effective, Some(VariableValue::String(String::new())));

    overrides.remove(&key("suffix"));
    assert_eq!(effective(&suffix, &overrides), inherited);

    let required = ProjectVariableDefinition {
        required: true,
        ..ProjectVariableDefinition::new(key("token"), ProjectVariableType::SecretRef)
    };
    let missing = effective(&required, &BTreeMap::new());
    assert_eq!(missing.state, EffectiveState::Missing);
    assert!(missing.required_without_value);
    assert_eq!(missing.effective, None);

    // A value that no longer fits is invalid, never the default.
    overrides.insert(key("suffix"), VariableValue::Integer(3));
    let invalid = effective(&suffix, &overrides);
    assert_eq!(invalid.state, EffectiveState::Invalid);
    assert_eq!(invalid.issue, Some(ValueIssue::WrongType));
    assert_eq!(invalid.effective, None);
    assert_eq!(
        check_overrides(std::slice::from_ref(&suffix), &overrides),
        Err(ProjectVariableError::InvalidValue {
            key: "suffix".into(),
            reason: ValueIssue::WrongType
        })
    );
    let mut unknown = BTreeMap::new();
    unknown.insert(key("other"), VariableValue::Boolean(true));
    assert_eq!(
        check_overrides(&[suffix], &unknown),
        Err(ProjectVariableError::UnknownVariable("other".into()))
    );
}

#[test]
fn definitions_round_trip_and_argv_defaults_are_machine_local() {
    let definition = command();
    let json = serde_json::to_value(&definition).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "key": "command",
            "label": "Command",
            "description": "What runs for this project",
            "valueType": {"type": "argv"},
            "default": {"type": "argv", "value": ["bonprix", "status"]},
            "required": true,
        })
    );
    assert_eq!(
        serde_json::from_value::<ProjectVariableDefinition>(json).unwrap(),
        definition
    );
    assert_eq!(definition.portable().default, None);
    let environment = ProjectVariableDefinition::environment();
    assert_eq!(environment.portable(), environment);
    // Values that look like references are text, never expanded.
    let braces = VariableValue::String("{{ projects.current.command }}".into());
    assert_eq!(environment.check_value(&braces), Ok(()));
    assert_eq!(
        braces.render_text().as_deref(),
        Some("{{ projects.current.command }}")
    );
}
