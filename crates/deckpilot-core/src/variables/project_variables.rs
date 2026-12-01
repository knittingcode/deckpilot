//! Project variables (`docs/variables.md`, "Project variables"): values a
//! user defines once and sets per project, read as
//! `{{ projects.current.<key> }}` in the context's project.
//!
//! A [`ProjectVariableDefinition`] is database-wide (decision OD-4): its
//! key, label, type, default, whether a value is required, and how values
//! are validated. A project overrides the default with a value of its own
//! ([`crate::Project::variables`]); the presence of an override is the
//! switch, so an explicit empty string is a value, not "inherit". The
//! effective value is the project's override, else the default
//! ([`effective`]).
//!
//! Values are literals of the definition's type and are never expanded
//! again: a value that looks like `{{ … }}` is text. `argv` values (a
//! program and its arguments, one item per argument) are machine-local:
//! exports leave them out and imports drop them, so an imported file never
//! names a program. `secretRef` values are the name of a stored credential,
//! never the secret.
//!
//! The built-in `environment` variable ([`ENVIRONMENT_KEY`], decision
//! OD-1) is a definition like any other, stored by migration 19; it cannot
//! be removed, renamed or retyped.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{VariableType, VariableValue};

/// Most definitions (built-in ones included).
pub const MAX_PROJECT_VARIABLES: usize = 64;

/// Longest key, in characters.
pub const MAX_PROJECT_VARIABLE_KEY_CHARS: usize = 32;

/// Longest label, in characters.
pub const MAX_PROJECT_VARIABLE_LABEL_CHARS: usize = 64;

/// Longest description, in characters.
pub const MAX_PROJECT_VARIABLE_DESCRIPTION_CHARS: usize = 512;

/// Longest string value, in bytes.
pub const MAX_STRING_VALUE_BYTES: usize = 4096;

/// Most items of an `argv` value.
pub const MAX_ARGV_ITEMS: usize = 64;

/// Longest `argv` item, in characters (the terminal's argument limit).
pub const MAX_ARGV_ITEM_CHARS: usize = 4096;

/// Longest validation pattern, in characters.
pub const MAX_PATTERN_CHARS: usize = 256;

/// Most choices of a string variable.
pub const MAX_CHOICES: usize = 64;

/// Compiled size limit of a validation pattern, in bytes. Patterns use
/// the `regex` crate: matching is linear in the value's length.
const PATTERN_SIZE_LIMIT: usize = 1 << 16;

/// The plugin whose availability project variables follow: they resolve
/// only while it is enabled and may read the project context.
pub const PROJECTS_PLUGIN: &str = "deckpilot.projects";

/// The built-in variable (decision OD-1).
pub const ENVIRONMENT_KEY: &str = "environment";

/// Keys a user definition cannot take: what `projects.current.*` already
/// names (`id`, `key`, `name`, `repositories`, `repository`), the built-in
/// `environment`, and names kept for later (`remote`, `current`,
/// `profile`, `variables`).
pub const RESERVED_PROJECT_VARIABLE_KEYS: &[&str] = &[
    "id",
    "key",
    "name",
    "repositories",
    "repository",
    "remote",
    ENVIRONMENT_KEY,
    "current",
    "profile",
    "variables",
];

/// The key of a project variable: a lowercase ASCII letter, then up to 31
/// lowercase letters, digits or `_` (`^[a-z][a-z0-9_]{0,31}$`). One
/// spelling, so duplicates are refused whatever the case.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProjectVariableKey(String);

impl ProjectVariableKey {
    pub fn new(key: impl Into<String>) -> Result<Self, ProjectVariableError> {
        let key = key.into();
        let valid = !key.is_empty()
            && key.len() <= MAX_PROJECT_VARIABLE_KEY_CHARS
            && key.starts_with(|c: char| c.is_ascii_lowercase())
            && key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if valid {
            Ok(Self(key))
        } else {
            Err(ProjectVariableError::InvalidKey(key))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the key is reserved ([`RESERVED_PROJECT_VARIABLE_KEYS`]).
    pub fn is_reserved(&self) -> bool {
        RESERVED_PROJECT_VARIABLE_KEYS.contains(&self.0.as_str())
    }
}

impl TryFrom<String> for ProjectVariableKey {
    type Error = ProjectVariableError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ProjectVariableKey> for String {
    fn from(value: ProjectVariableKey) -> Self {
        value.0
    }
}

impl fmt::Display for ProjectVariableKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The types a project variable can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProjectVariableType {
    String,
    Integer,
    Boolean,
    /// A program and its arguments, one item each (machine-local).
    Argv,
    /// The name of a stored credential.
    SecretRef,
}

impl ProjectVariableType {
    /// The variable type of its values.
    pub fn variable_type(self) -> VariableType {
        match self {
            Self::String => VariableType::String,
            Self::Integer => VariableType::Integer,
            Self::Boolean => VariableType::Boolean,
            Self::Argv => VariableType::Argv,
            Self::SecretRef => VariableType::SecretRef,
        }
    }

    pub fn name(self) -> &'static str {
        self.variable_type().name()
    }

    /// Whether values of this type are machine-local: never exported,
    /// dropped on import.
    pub fn machine_local(self) -> bool {
        self == Self::Argv
    }
}

/// How values of a variable are checked, per type. Every field is
/// optional; a field that does not fit the type is refused.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectVariableValidation {
    /// String: most characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u32>,
    /// String: a regular expression the value must match somewhere (anchor
    /// it with `^…$` for the whole value), at most [`MAX_PATTERN_CHARS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// String: the only values allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// Integer: smallest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    /// Integer: largest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    /// Argv: most items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<u32>,
}

impl ProjectVariableValidation {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A project variable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectVariableDefinition {
    pub key: ProjectVariableKey,
    /// 1 to 64 characters.
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub value_type: ProjectVariableType,
    /// The value of projects without an override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<VariableValue>,
    /// An effective value must exist for a reference to resolve.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "ProjectVariableValidation::is_empty")]
    pub validation: ProjectVariableValidation,
    /// The built-in `environment`: never removed, renamed or retyped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub builtin: bool,
}

impl ProjectVariableDefinition {
    /// A definition of `key` with `value_type`, labelled with its key.
    pub fn new(key: ProjectVariableKey, value_type: ProjectVariableType) -> Self {
        Self {
            label: key.to_string(),
            key,
            description: String::new(),
            value_type,
            default: None,
            required: false,
            validation: ProjectVariableValidation::default(),
            builtin: false,
        }
    }

    /// The built-in `environment` (decision OD-1): a string, default `""`,
    /// not required.
    pub fn environment() -> Self {
        Self {
            key: ProjectVariableKey(ENVIRONMENT_KEY.to_owned()),
            label: "Environment".to_owned(),
            description: String::new(),
            value_type: ProjectVariableType::String,
            default: Some(VariableValue::String(String::new())),
            required: false,
            validation: ProjectVariableValidation::default(),
            builtin: true,
        }
    }

    /// Checks the definition itself: key, label, description, validation
    /// and default. A user definition cannot use a reserved key; the
    /// built-in one must be exactly [`ProjectVariableDefinition::environment`]
    /// in its key and type.
    pub fn check(&self) -> Result<(), ProjectVariableError> {
        let key = || self.key.to_string();
        if self.builtin {
            if self.key.as_str() != ENVIRONMENT_KEY {
                return Err(ProjectVariableError::Builtin(key()));
            }
            if self.value_type != ProjectVariableType::String {
                return Err(ProjectVariableError::InvalidType(key()));
            }
        } else if self.key.is_reserved() {
            return Err(ProjectVariableError::ReservedKey(key()));
        }
        let label = self.label.chars().count();
        if label == 0
            || label > MAX_PROJECT_VARIABLE_LABEL_CHARS
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
        {
            return Err(ProjectVariableError::InvalidLabel(key()));
        }
        if self.description.chars().count() > MAX_PROJECT_VARIABLE_DESCRIPTION_CHARS {
            return Err(ProjectVariableError::InvalidDescription(key()));
        }
        self.check_validation()
            .map_err(|reason| ProjectVariableError::InvalidValidation { key: key(), reason })?;
        if let Some(default) = &self.default {
            self.check_value(default)
                .map_err(|reason| ProjectVariableError::InvalidDefault { key: key(), reason })?;
        }
        Ok(())
    }

    fn check_validation(&self) -> Result<(), ValueIssue> {
        let v = &self.validation;
        let string = self.value_type == ProjectVariableType::String;
        let integer = self.value_type == ProjectVariableType::Integer;
        let argv = self.value_type == ProjectVariableType::Argv;
        if (v.max_length.is_some() || v.pattern.is_some() || !v.choices.is_empty()) && !string {
            return Err(ValueIssue::NotForType);
        }
        if (v.min.is_some() || v.max.is_some()) && !integer {
            return Err(ValueIssue::NotForType);
        }
        if v.max_items.is_some() && !argv {
            return Err(ValueIssue::NotForType);
        }
        if let Some(max) = v.max_length
            && (max == 0 || max as usize > MAX_STRING_VALUE_BYTES)
        {
            return Err(ValueIssue::Limit);
        }
        if let Some(pattern) = &v.pattern {
            if pattern.is_empty() || pattern.chars().count() > MAX_PATTERN_CHARS {
                return Err(ValueIssue::Pattern);
            }
            compile(pattern).ok_or(ValueIssue::Pattern)?;
        }
        if v.choices.len() > MAX_CHOICES {
            return Err(ValueIssue::Limit);
        }
        let mut seen = BTreeSet::new();
        for choice in &v.choices {
            check_string(choice)?;
            if !seen.insert(choice) {
                return Err(ValueIssue::Choices);
            }
        }
        if let (Some(min), Some(max)) = (v.min, v.max)
            && min > max
        {
            return Err(ValueIssue::Limit);
        }
        if let Some(max) = v.max_items
            && (max == 0 || max as usize > MAX_ARGV_ITEMS)
        {
            return Err(ValueIssue::Limit);
        }
        Ok(())
    }

    /// Checks a value (a default or an override) against the type and the
    /// validation.
    pub fn check_value(&self, value: &VariableValue) -> Result<(), ValueIssue> {
        let v = &self.validation;
        match (self.value_type, value) {
            (ProjectVariableType::String, VariableValue::String(text)) => {
                check_string(text)?;
                if v.max_length
                    .is_some_and(|max| text.chars().count() > max as usize)
                {
                    return Err(ValueIssue::TooLong);
                }
                if let Some(pattern) = &v.pattern
                    && !compile(pattern).is_some_and(|re| re.is_match(text))
                {
                    return Err(ValueIssue::Pattern);
                }
                if !v.choices.is_empty() && !v.choices.contains(text) {
                    return Err(ValueIssue::Choices);
                }
                Ok(())
            }
            (ProjectVariableType::Integer, VariableValue::Integer(number)) => {
                if v.min.is_some_and(|min| *number < min) || v.max.is_some_and(|max| *number > max)
                {
                    return Err(ValueIssue::OutOfRange);
                }
                Ok(())
            }
            (ProjectVariableType::Boolean, VariableValue::Boolean(_))
            | (ProjectVariableType::SecretRef, VariableValue::SecretRef(_)) => Ok(()),
            (ProjectVariableType::Argv, VariableValue::Argv(items)) => {
                let max = v.max_items.map_or(MAX_ARGV_ITEMS, |m| m as usize);
                if items.is_empty() || items.len() > max.min(MAX_ARGV_ITEMS) {
                    return Err(ValueIssue::Items);
                }
                for item in items {
                    let chars = item.chars().count();
                    if chars == 0
                        || chars > MAX_ARGV_ITEM_CHARS
                        || item.chars().any(char::is_control)
                    {
                        return Err(ValueIssue::Item);
                    }
                }
                Ok(())
            }
            _ => Err(ValueIssue::WrongType),
        }
    }

    /// The definition as an export carries it: an `argv` default is
    /// machine-local and left out.
    #[must_use]
    pub fn portable(&self) -> Self {
        let mut definition = self.clone();
        if definition.value_type.machine_local() {
            definition.default = None;
        }
        definition
    }
}

/// A string value: single-line (no control characters but tab), at most
/// [`MAX_STRING_VALUE_BYTES`]. An empty string is a value.
fn check_string(text: &str) -> Result<(), ValueIssue> {
    if text.len() > MAX_STRING_VALUE_BYTES {
        return Err(ValueIssue::TooLong);
    }
    if text.chars().any(|c| c.is_control() && c != '\t') {
        return Err(ValueIssue::LineBreak);
    }
    Ok(())
}

/// Most compiled patterns kept ([`compile`]): as many as there can be
/// definitions, so a set of definitions never recompiles; the cache is
/// emptied when a new pattern would not fit.
const PATTERN_CACHE: usize = MAX_PROJECT_VARIABLES;

/// `pattern`, compiled once and kept ([`PATTERN_CACHE`]): checking many
/// values (an import, a resolution per run) never recompiles it. `None`
/// for a pattern that does not compile within the limits.
fn compile(pattern: &str) -> Option<regex::Regex> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock, PoisonError};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<regex::Regex>>>> = OnceLock::new();
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return None;
    }
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(compiled) = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(pattern)
    {
        return compiled.clone();
    }
    let compiled = regex::RegexBuilder::new(pattern)
        .size_limit(PATTERN_SIZE_LIMIT)
        .dfa_size_limit(PATTERN_SIZE_LIMIT)
        .build()
        .ok();
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= PATTERN_CACHE {
        cache.clear();
    }
    cache.insert(pattern.to_owned(), compiled.clone());
    compiled
}

/// What is wrong with a value, or with a validation rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ValueIssue {
    #[error("it is not of the variable's type")]
    WrongType,
    #[error("it is too long")]
    TooLong,
    #[error("it contains a line break or another control character")]
    LineBreak,
    #[error("it does not match the pattern")]
    Pattern,
    #[error("it is not one of the choices")]
    Choices,
    #[error("it is out of range")]
    OutOfRange,
    #[error("it needs 1 to the allowed number of items")]
    Items,
    #[error("an item is empty, too long or contains a control character")]
    Item,
    #[error("the rule does not apply to this type")]
    NotForType,
    #[error("a limit is out of range")]
    Limit,
}

impl ValueIssue {
    pub fn code(self) -> &'static str {
        match self {
            Self::WrongType => "wrongType",
            Self::TooLong => "tooLong",
            Self::LineBreak => "lineBreak",
            Self::Pattern => "pattern",
            Self::Choices => "choices",
            Self::OutOfRange => "outOfRange",
            Self::Items => "items",
            Self::Item => "item",
            Self::NotForType => "notForType",
            Self::Limit => "limit",
        }
    }
}

/// Why definitions or overrides are not valid. [`ProjectVariableError::code`]
/// is the translation key (`projectVariables.<code>`). Messages name the
/// variable, never a value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProjectVariableError {
    #[error(
        "`{0}` is not a valid variable key: use a lowercase letter, then up to 31 lowercase letters, digits or `_`"
    )]
    InvalidKey(String),
    #[error("`{0}` is reserved")]
    ReservedKey(String),
    #[error("a variable `{0}` already exists")]
    DuplicateKey(String),
    #[error("there can be at most {MAX_PROJECT_VARIABLES} project variables")]
    TooMany,
    #[error("the type of `{0}` cannot be changed")]
    InvalidType(String),
    #[error("the label of `{0}` must be 1 to 64 characters")]
    InvalidLabel(String),
    #[error("the description of `{0}` is longer than 512 characters")]
    InvalidDescription(String),
    #[error("the default of `{key}` is not valid: {reason}")]
    InvalidDefault { key: String, reason: ValueIssue },
    #[error("the validation of `{key}` is not valid: {reason}")]
    InvalidValidation { key: String, reason: ValueIssue },
    #[error("the value of `{key}` is not valid: {reason}")]
    InvalidValue { key: String, reason: ValueIssue },
    #[error("`{0}` is built in and cannot be removed or renamed")]
    Builtin(String),
    #[error("no project variable `{0}` is defined")]
    UnknownVariable(String),
    #[error("the project is not in this profile")]
    UnknownProject,
}

impl ProjectVariableError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidKey(_) => "invalidKey",
            Self::ReservedKey(_) => "reservedKey",
            Self::DuplicateKey(_) => "duplicateKey",
            Self::TooMany => "tooMany",
            Self::InvalidType(_) => "invalidType",
            Self::InvalidLabel(_) => "invalidLabel",
            Self::InvalidDescription(_) => "invalidDescription",
            Self::InvalidDefault { .. } => "invalidDefault",
            Self::InvalidValidation { .. } => "invalidValidation",
            Self::InvalidValue { .. } => "invalidValue",
            Self::Builtin(_) => "builtin",
            Self::UnknownVariable(_) => "unknownVariable",
            Self::UnknownProject => "unknownProject",
        }
    }
}

/// Checks a whole set of definitions: each one, at most
/// [`MAX_PROJECT_VARIABLES`], unique keys, and exactly one built-in
/// `environment`.
pub fn check_definitions(
    definitions: &[ProjectVariableDefinition],
) -> Result<(), ProjectVariableError> {
    if definitions.len() > MAX_PROJECT_VARIABLES {
        return Err(ProjectVariableError::TooMany);
    }
    let mut keys = BTreeSet::new();
    for definition in definitions {
        definition.check()?;
        if !keys.insert(definition.key.as_str()) {
            return Err(ProjectVariableError::DuplicateKey(
                definition.key.to_string(),
            ));
        }
    }
    if !definitions.iter().any(|d| d.builtin) {
        return Err(ProjectVariableError::Builtin(ENVIRONMENT_KEY.to_owned()));
    }
    Ok(())
}

/// Replaces the definitions `current` with `next`, as an editor saves
/// them: `next` is checked ([`check_definitions`]); the built-in
/// definition must stay, with its key and type (its label, description,
/// default and validation may change); a key whose type changed loses
/// nothing here — overrides that no longer fit read as invalid until they
/// are changed.
pub fn replace_definitions(
    current: &[ProjectVariableDefinition],
    next: Vec<ProjectVariableDefinition>,
) -> Result<Vec<ProjectVariableDefinition>, ProjectVariableError> {
    for builtin in current.iter().filter(|d| d.builtin) {
        match next.iter().find(|d| d.key == builtin.key) {
            Some(kept) if kept.builtin && kept.value_type == builtin.value_type => {}
            Some(_) => return Err(ProjectVariableError::InvalidType(builtin.key.to_string())),
            None => return Err(ProjectVariableError::Builtin(builtin.key.to_string())),
        }
    }
    if let Some(added) = next
        .iter()
        .find(|d| d.builtin && !current.iter().any(|c| c.builtin && c.key == d.key))
    {
        return Err(ProjectVariableError::Builtin(added.key.to_string()));
    }
    check_definitions(&next)?;
    Ok(next)
}

/// Whether a project's value of a variable comes from its own override or
/// the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EffectiveSource {
    Override,
    Default,
}

/// The state of a variable in one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EffectiveState {
    /// The project's own value.
    Overridden,
    /// The default.
    Inherited,
    /// Neither: no override and no default.
    Missing,
    /// The override (or, without one, the default) does not fit the
    /// definition as it is now (its type or validation changed).
    Invalid,
}

/// A variable's value in one project, as the editor and the resolver see
/// it. A `secretRef` value is the credential's name, never the secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveValue {
    pub key: ProjectVariableKey,
    pub state: EffectiveState,
    /// `None` when missing or invalid.
    pub effective: Option<VariableValue>,
    pub source: Option<EffectiveSource>,
    /// Whether a value is required and there is none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required_without_value: bool,
    /// Why the value is invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<ValueIssue>,
}

/// The effective value of `definition` for a project whose overrides are
/// `overrides`: the override when there is one (an explicit `""` too),
/// else the default. A value that does not fit the definition is invalid;
/// it never falls back to the default.
pub fn effective(
    definition: &ProjectVariableDefinition,
    overrides: &BTreeMap<ProjectVariableKey, VariableValue>,
) -> EffectiveValue {
    let (value, source) = match overrides.get(&definition.key) {
        Some(value) => (Some(value), EffectiveSource::Override),
        None => (definition.default.as_ref(), EffectiveSource::Default),
    };
    let base = EffectiveValue {
        key: definition.key.clone(),
        state: EffectiveState::Missing,
        effective: None,
        source: None,
        required_without_value: false,
        issue: None,
    };
    let Some(value) = value else {
        return EffectiveValue {
            required_without_value: definition.required,
            ..base
        };
    };
    match definition.check_value(value) {
        Ok(()) => EffectiveValue {
            state: match source {
                EffectiveSource::Override => EffectiveState::Overridden,
                EffectiveSource::Default => EffectiveState::Inherited,
            },
            effective: Some(value.clone()),
            source: Some(source),
            ..base
        },
        Err(issue) => EffectiveValue {
            state: EffectiveState::Invalid,
            source: Some(source),
            issue: Some(issue),
            ..base
        },
    }
}

/// Checks the overrides of one project against `definitions`: every key
/// defined, every value valid.
pub fn check_overrides(
    definitions: &[ProjectVariableDefinition],
    overrides: &BTreeMap<ProjectVariableKey, VariableValue>,
) -> Result<(), ProjectVariableError> {
    for (key, value) in overrides {
        let definition = definitions
            .iter()
            .find(|d| d.key == *key)
            .ok_or_else(|| ProjectVariableError::UnknownVariable(key.to_string()))?;
        definition
            .check_value(value)
            .map_err(|reason| ProjectVariableError::InvalidValue {
                key: key.to_string(),
                reason,
            })?;
    }
    Ok(())
}

/// The project variable `key` of the context's project in `environment`
/// (`projects.current.<key>`): its effective value, or why it has none.
/// `None` when no variable `key` is defined (the reference is then
/// unknown). The definitions are the profile's
/// ([`crate::Profile::project_variables`], filled in by whoever runs it),
/// so a run resolves them as they were when it started.
pub fn resolve(
    environment: &super::VariableEnvironment<'_>,
    key: &str,
) -> Option<super::Resolution> {
    use super::{MissingReason, Resolution, ScopeKey, ValueSource};
    let definition = environment
        .profile
        .project_variables
        .iter()
        .find(|d| d.key.as_str() == key)?;
    let project = match environment.project() {
        Ok(project) => project,
        Err(resolution) => return Some(resolution),
    };
    let value = effective(definition, &project.variables);
    Some(match (value.state, value.effective) {
        (EffectiveState::Overridden, Some(value)) => Resolution::Value {
            value,
            source: ValueSource::Scope {
                scope: ScopeKey::Project {
                    profile: environment.profile.id,
                    project: project.id,
                },
            },
            sensitive: false,
        },
        (EffectiveState::Inherited, Some(value)) => Resolution::Value {
            value,
            source: ValueSource::Default,
            sensitive: false,
        },
        (EffectiveState::Invalid, _) => Resolution::Missing(MissingReason::InvalidValue),
        _ if value.required_without_value => {
            Resolution::Missing(MissingReason::RequiredWithoutValue)
        }
        _ => Resolution::Missing(MissingReason::NoValue),
    })
}

/// The key of a project variable `id` names: `projects.current.<key>` or
/// `plugins.deckpilot.projects.current.<key>`, one segment after
/// `current`, never a name `projects.current` already has.
pub fn reference_key(id: &str) -> Option<&str> {
    let key = id
        .strip_prefix("projects.current.")
        .or_else(|| id.strip_prefix("plugins.deckpilot.projects.current."))?;
    let reserved = RESERVED_PROJECT_VARIABLE_KEYS.contains(&key) && key != ENVIRONMENT_KEY;
    (!key.is_empty() && !key.contains('.') && !reserved).then_some(key)
}

#[cfg(test)]
#[path = "project_variables_tests.rs"]
mod tests;
