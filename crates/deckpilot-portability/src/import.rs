//! Validating, previewing and planning an import.
//!
//! The flow is: [`validate`] the decrypted payload (untrusted), show a
//! [`preview`], let the user choose [`ImportOptions`], [`plan`] the changes and
//! apply them with [`deckpilot_storage::SqliteStore::apply_changes`] in one
//! transaction. Nothing in an import is executed, imported profiles are not
//! activated, and machine-specific configuration is never touched.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use deckpilot_core::variables::{ScopeKey, VariableDefinition, VariableKey, VariableValue};
use deckpilot_core::{
    ActionInstanceId, ActionRegistry, Availability, LayoutIssue, ModuleId, ModuleRegistry,
    ModuleSettings, ParameterValue, Profile, ProfileId, ProfileIssue, ProjectId, ResourceKey,
    ResourceKind, ResourceRef,
};
use deckpilot_device::ModelCatalog;
use deckpilot_storage::{ConfigChanges, ConfigStore, SqliteStore};

use crate::PortabilityError;
use crate::payload::{AppSettings, Payload, resource_keys};
use deckpilot_update::policy::{PREFERENCES_SETTING, UpdatePreferences};

// Limits for untrusted archives; far above any real configuration.
const MAX_PROFILES: usize = 200;
const MAX_ITEMS_PER_PROFILE: usize = 5000;
const MAX_NAME_CHARS: usize = 200;
const MAX_MODULES: usize = 100;
const MAX_VARIABLES: usize = 1000;
const MAX_VARIABLE_VALUES: usize = 20_000;

/// Checks an untrusted payload before anything is shown or written.
/// Returns warnings that do not block the import.
pub fn validate(
    payload: &Payload,
    catalog: &ModelCatalog,
) -> Result<Vec<String>, PortabilityError> {
    let invalid = |message: String| Err(PortabilityError::Invalid(message));
    if payload.profiles.len() > MAX_PROFILES {
        return invalid(format!("more than {MAX_PROFILES} profiles"));
    }
    if payload.modules.len() > MAX_MODULES {
        return invalid(format!("more than {MAX_MODULES} modules"));
    }
    let mut profile_ids = HashSet::new();
    let mut project_ids = HashSet::new();
    let mut warnings = Vec::new();
    for profile in &payload.profiles {
        let name = &profile.name;
        if name.chars().count() > MAX_NAME_CHARS {
            return invalid("a profile name is too long".into());
        }
        if !profile_ids.insert(profile.id) {
            return invalid(format!("profile `{name}` appears twice"));
        }
        let items = profile.actions.len()
            + profile.workflows.len()
            + profile.projects.len()
            + profile.layouts.len()
            + profile
                .layouts
                .iter()
                .map(|l| {
                    l.pages.iter().map(|p| p.bindings.len() + 1).sum::<usize>()
                        + l.recovered_bindings().count()
                })
                .sum::<usize>();
        if items > MAX_ITEMS_PER_PROFILE {
            return invalid(format!("profile `{name}` is too large"));
        }
        for project in &profile.projects {
            if !project_ids.insert(project.id) {
                return invalid(format!("a project of `{name}` appears in two profiles"));
            }
        }
        let unique = |ids: Vec<String>| ids.len() == ids.iter().collect::<HashSet<_>>().len();
        if !unique(profile.actions.iter().map(|a| a.id.to_string()).collect())
            || !unique(profile.workflows.iter().map(|w| w.id.to_string()).collect())
            || !unique(profile.layouts.iter().map(|l| l.id.to_string()).collect())
        {
            return invalid(format!("profile `{name}` has duplicate identifiers"));
        }
        // Icons are decoded (with limits) before anything is shown, so a
        // crafted image is refused here.
        for icon in &profile.icons {
            if let Err(error) = deckpilot_render::icons::sanitize(icon) {
                return invalid(format!("profile `{name}`: icon “{}”: {error}", icon.name));
            }
        }
        check_labels(&profile.layouts, name)?;
        // Folder keys with more than their folder are normalized when
        // imported, as migration 12 did with stored ones: a warning.
        let mut normalized = profile.clone();
        for layout in &mut normalized.layouts {
            let place = format!("{name}: layout `{}`", layout.name);
            warnings.extend(folder_control_warnings(layout, &place));
        }
        for issue in normalized.validate(catalog) {
            match issue {
                // Device capabilities may differ between versions; such
                // layouts are imported and shown with their problems.
                ProfileIssue::Layout {
                    issue:
                        LayoutIssue::UnknownModel(_)
                        | LayoutIssue::UnknownControl { .. }
                        | LayoutIssue::UnsupportedTrigger { .. }
                        | LayoutIssue::DuplicateBinding { .. }
                        | LayoutIssue::IncompatibleAction { .. }
                        // The reserved Back key goes back whatever is
                        // bound to it; a bad Auto Exit time is off. Kept
                        // and shown, nothing of the user's is dropped.
                        | LayoutIssue::ReservedBack { .. }
                        | LayoutIssue::InvalidAutoExit { .. },
                    ..
                } => warnings.push(format!("{name}: {issue}")),
                // Broken references would violate referential integrity.
                other => return invalid(format!("profile `{name}`: {other}")),
            }
        }
    }
    validate_variables(payload)?;
    validate_project_variables(payload)?;
    validate_library(payload, catalog, &mut warnings)?;
    validate_scripts(payload, &profile_ids)?;
    validate_effect_profiles(payload)?;
    Ok(warnings)
}

/// The key effect profiles of an untrusted payload (version 10): custom
/// ids only, each once, each valid with the engine's bounds (colours,
/// counts, durations, thickness), at most as many as a database keeps.
/// A name is not echoed when it is the problem.
fn validate_effect_profiles(payload: &Payload) -> Result<(), PortabilityError> {
    use deckpilot_core::key_effects::profile::MAX_CUSTOM_PROFILES;
    let invalid = |message: String| Err(PortabilityError::Invalid(message));
    if payload.effect_profiles.len() > MAX_CUSTOM_PROFILES {
        return invalid(format!(
            "more than {MAX_CUSTOM_PROFILES} key effect profiles"
        ));
    }
    let mut ids = HashSet::new();
    for profile in &payload.effect_profiles {
        if profile.id.is_builtin() {
            return invalid("a built-in key effect profile is in the export".into());
        }
        if !ids.insert(profile.id.clone()) {
            return invalid("a key effect profile appears twice".into());
        }
        if let Err(error) = profile.validate() {
            return match error {
                deckpilot_core::key_effects::ProfileError::Effect { .. } => {
                    invalid(format!("key effect profile “{}”: {error}", profile.name))
                }
                error => invalid(format!("a key effect profile is invalid: {error}")),
            };
        }
    }
    Ok(())
}

/// The scripts of an untrusted payload: each of an exported profile, valid
/// as the store would take it, unique by id and name in its profile, at
/// most [`MAX_SCRIPTS`](deckpilot_core::script::MAX_SCRIPTS) per profile.
fn validate_scripts(
    payload: &Payload,
    profile_ids: &HashSet<ProfileId>,
) -> Result<(), PortabilityError> {
    use deckpilot_core::script::MAX_SCRIPTS;
    let invalid = |message: String| Err(PortabilityError::Invalid(message));
    let mut per_profile: BTreeMap<ProfileId, (HashSet<String>, HashSet<String>)> = BTreeMap::new();
    for exported in &payload.scripts {
        let script = &exported.script;
        if !profile_ids.contains(&exported.profile) {
            return invalid("a script belongs to no exported profile".into());
        }
        if let Err(e) = script.validate() {
            // An invalid name is not echoed (it can be huge or hold
            // control and direction characters).
            return match e {
                deckpilot_core::script::ScriptError::Name => {
                    invalid("a script has an invalid name".into())
                }
                e => invalid(format!("script “{}”: {e}", script.name)),
            };
        }
        let (ids, names) = per_profile.entry(exported.profile).or_default();
        if !ids.insert(script.id.to_string()) || !names.insert(script.name.to_lowercase()) {
            return invalid(format!("script “{}” appears twice", script.name));
        }
        if ids.len() > MAX_SCRIPTS {
            return invalid(format!("a profile has more than {MAX_SCRIPTS} scripts"));
        }
    }
    Ok(())
}

/// Checks the key labels of `layouts` as saving does
/// ([`deckpilot_core::appearance::labels::check_labels`]): limits, ids, and
/// no template that shows a secret, a sensitive or a run's value. Only the
/// labels: other look values are kept as an older version wrote them.
fn check_labels(
    layouts: &[deckpilot_core::DeviceLayout],
    place: &str,
) -> Result<(), PortabilityError> {
    for layout in layouts {
        let bindings = layout
            .pages
            .iter()
            .flat_map(|page| &page.bindings)
            .chain(layout.recovered_bindings());
        for look in bindings.filter_map(|binding| binding.appearance.as_ref()) {
            deckpilot_core::appearance::check_labels(&look.labels).map_err(|error| {
                PortabilityError::Invalid(format!("{place}: layout `{}`: {error}", layout.name))
            })?;
        }
    }
    Ok(())
}

/// Checks the layouts of no profile ([`Payload::library`]) like a
/// profile's: limits, unique ids, icons, and that every key runs an
/// exported action and shows an exported icon.
fn validate_library(
    payload: &Payload,
    catalog: &ModelCatalog,
    warnings: &mut Vec<String>,
) -> Result<(), PortabilityError> {
    let library = &payload.library;
    if library.is_empty() {
        return Ok(());
    }
    let invalid = |message: String| Err(PortabilityError::Invalid(message));
    let items = library.layouts.len()
        + library.actions.len()
        + library
            .layouts
            .iter()
            .map(|l| {
                l.pages.iter().map(|p| p.bindings.len() + 1).sum::<usize>()
                    + l.recovered_bindings().count()
            })
            .sum::<usize>();
    if items > MAX_ITEMS_PER_PROFILE || library.icons.len() > deckpilot_core::MAX_ICONS * 4 {
        return invalid("the layouts of no profile are too large".into());
    }
    let unique = |ids: Vec<String>| ids.len() == ids.iter().collect::<HashSet<_>>().len();
    if !unique(library.layouts.iter().map(|l| l.id.to_string()).collect())
        || !unique(library.actions.iter().map(|a| a.id.to_string()).collect())
        || !unique(library.icons.iter().map(|i| i.id.to_string()).collect())
    {
        return invalid("the layouts of no profile have duplicate identifiers".into());
    }
    for icon in &library.icons {
        if let Err(error) = deckpilot_render::icons::sanitize(icon) {
            return invalid(format!("icon “{}”: {error}", icon.name));
        }
    }
    check_labels(&library.layouts, "layouts of no profile")?;
    // The layouts with what they use, as a profile would hold them.
    let mut holder = Profile::new("Layouts");
    holder.actions.clone_from(&library.actions);
    holder.icons.clone_from(&library.icons);
    for layout in &library.layouts {
        if layout.name.chars().count() > MAX_NAME_CHARS {
            return invalid("a layout name is too long".into());
        }
        let mut layout = layout.clone();
        let place = format!("layout {}", layout.name);
        warnings.extend(folder_control_warnings(&mut layout, &place));
        let layout = &layout;
        for issue in layout.validate(catalog, &holder) {
            match issue {
                LayoutIssue::UnknownModel(_)
                | LayoutIssue::UnknownControl { .. }
                | LayoutIssue::UnsupportedTrigger { .. }
                | LayoutIssue::DuplicateBinding { .. }
                | LayoutIssue::IncompatibleAction { .. } => {
                    warnings.push(format!("layout {}: {issue}", layout.name));
                }
                other => return invalid(format!("layout `{}`: {other}", layout.name)),
            }
        }
    }
    Ok(())
}

/// Normalizes the folder keys of `layout` as an import stores them
/// ([`deckpilot_core::DeviceLayout::normalize_folder_controls`]) and says
/// what moved to its recovered list, prefixed with `place`.
fn folder_control_warnings(layout: &mut deckpilot_core::DeviceLayout, place: &str) -> Vec<String> {
    let report = layout.normalize_folder_controls();
    let labels = layout.normalize_folder_labels();
    let name = |layout: &deckpilot_core::DeviceLayout, page| {
        layout
            .page(page)
            .map(|p| p.name.clone())
            .unwrap_or_default()
    };
    // Schema 13: a folder key shows its folder's name; a title of its own
    // that differed is kept, as migration 13 keeps it.
    let label_warnings: Vec<String> = labels
        .iter()
        .map(|normalized| {
            format!(
                "{place}: the key that opens the folder “{}” on page “{}” now shows the \
                 folder's name; its own title “{}” is kept and can be used as the folder's \
                 name",
                name(layout, normalized.folder),
                name(layout, normalized.page),
                normalized.label
            )
        })
        .collect();
    report
        .iter()
        .map(|normalized| {
            let name = |page| {
                layout
                    .page(page)
                    .map(|p| p.name.clone())
                    .unwrap_or_default()
            };
            format!(
                "{place}: the key that opens the folder “{}” on page “{}” keeps only that; its \
                 other {} binding(s) are kept as recovered gestures and do not run",
                name(normalized.folder),
                name(normalized.page),
                normalized.recovered
            )
        })
        .chain(label_warnings)
        .collect()
}

/// Warnings for the bindings of `payload` whose action cannot run from the
/// control it is bound to (`docs/device-controls.md`), with the action
/// types of `registry`. Such bindings are imported as they are, never
/// dropped or converted; the agent does not run them, and they work once
/// a compatible action type is installed. Call after [`validate`].
pub fn compatibility_warnings(
    payload: &Payload,
    catalog: &ModelCatalog,
    registry: &ActionRegistry,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for profile in &payload.profiles {
        for layout in &profile.layouts {
            for issue in layout.check_compatibility(catalog, registry, profile) {
                warnings.push(format!(
                    "{}: layout `{}`: {issue}; it is kept and does not run",
                    profile.name, layout.name
                ));
            }
        }
    }
    warnings
}

/// The project variables of an untrusted payload: each definition valid on
/// its own, each key once, at most the limit. The built-in one is never
/// taken from a file.
fn validate_project_variables(payload: &Payload) -> Result<(), PortabilityError> {
    use deckpilot_core::variables::project_variables::MAX_PROJECT_VARIABLES;
    let definitions = &payload.project_variables;
    if definitions.len() > MAX_PROJECT_VARIABLES {
        return Err(PortabilityError::Invalid(
            "too many project variables".into(),
        ));
    }
    let mut keys = BTreeSet::new();
    for definition in definitions {
        definition
            .check()
            .map_err(|error| PortabilityError::Invalid(error.to_string()))?;
        if !keys.insert(definition.key.as_str()) {
            return Err(PortabilityError::Invalid(format!(
                "the project variable `{}` appears twice",
                definition.key
            )));
        }
    }
    Ok(())
}

/// The project variables to create, and the projects' own values that
/// fit them. A local definition is never replaced (its type and rules
/// win); a new one is added after the local ones while there is room. A
/// project's value whose variable does not exist here, or does not fit
/// it, is skipped and reported, never forced; `argv` values never arrive
/// (machine-local, dropped with `Project::make_portable`).
fn plan_project_variables(
    payload: &Payload,
    store: &SqliteStore,
    changes: &mut ConfigChanges,
    summary: &mut ImportSummary,
) -> Result<(), PortabilityError> {
    use deckpilot_core::variables::project_variables::MAX_PROJECT_VARIABLES;
    let mut effective = store.project_variable_definitions()?;
    for definition in &payload.project_variables {
        if definition.builtin || effective.iter().any(|d| d.key == definition.key) {
            continue;
        }
        if effective.len() >= MAX_PROJECT_VARIABLES {
            summary.skipped_values.push(format!(
                "project variable `{}`: there is no room for more project variables",
                definition.key
            ));
            continue;
        }
        let definition = definition.portable();
        effective.push(definition.clone());
        changes.project_variables.push(definition.clone());
        summary.project_variables.push(definition.key.to_string());
    }
    for profile in &mut changes.save_profiles {
        for project in &mut profile.projects {
            project.variables.retain(|key, value| {
                let fits = effective.iter().find(|d| d.key == *key).map_or_else(
                    || Err("the variable does not exist here".into()),
                    |d| d.check_value(value).map_err(|issue| issue.to_string()),
                );
                match fits {
                    Ok(()) => true,
                    Err(reason) => {
                        summary
                            .skipped_values
                            .push(format!("project {} `{key}`: {reason}", project.key));
                        false
                    }
                }
            });
        }
    }
    Ok(())
}

/// The shared variables of an untrusted payload: valid user definitions,
/// each key once, and values only for the exported profiles and their own
/// projects, of the exported type and allowed scope.
fn validate_variables(payload: &Payload) -> Result<(), PortabilityError> {
    let invalid = |message: String| Err(PortabilityError::Invalid(message));
    let variables = &payload.variables;
    if variables.definitions.len() > MAX_VARIABLES || variables.values.len() > MAX_VARIABLE_VALUES {
        return invalid("too many shared variables".into());
    }
    let mut definitions: BTreeMap<&VariableKey, &VariableDefinition> = BTreeMap::new();
    for definition in &variables.definitions {
        if definition.module.is_some() {
            return invalid(format!(
                "`{}` claims to be a module's variable",
                definition.key
            ));
        }
        if let Some(issue) = definition.issues().into_iter().next() {
            return invalid(issue.to_string());
        }
        if definitions.insert(&definition.key, definition).is_some() {
            return invalid(format!("the variable `{}` appears twice", definition.key));
        }
    }
    let mut slots = HashSet::new();
    for value in &variables.values {
        match value.scope {
            ScopeKey::Global => {}
            ScopeKey::Profile { profile } => {
                if !payload.profiles.iter().any(|p| p.id == profile) {
                    return invalid(format!(
                        "a value of `{}` belongs to a profile that is not in the export",
                        value.key
                    ));
                }
            }
            ScopeKey::Project { profile, project } => {
                let owned = payload
                    .profiles
                    .iter()
                    .find(|p| p.id == profile)
                    .is_some_and(|p| p.project(project).is_some());
                if !owned {
                    return invalid(format!(
                        "a value of `{}` belongs to a project that is not in its profile",
                        value.key
                    ));
                }
            }
            ScopeKey::Execution { .. } => {
                return invalid(format!("`{}` has a value of a run", value.key));
            }
        }
        if let Some(definition) = definitions.get(&value.key)
            && let Err(issue) = definition.check_value(&value.scope, &value.value)
        {
            return invalid(issue.to_string());
        }
        if !slots.insert((&value.key, value.scope)) {
            return invalid(format!("`{}` has two values at one scope", value.key));
        }
    }
    Ok(())
}

/// How an imported profile relates to the local configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Conflict {
    /// A local profile has the same identifier (it was exported from here
    /// or imported before).
    SameId { name: String },
    /// A different local profile has the same name.
    SameName { id: ProfileId },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePreview {
    pub id: ProfileId,
    pub name: String,
    pub actions: usize,
    pub workflows: usize,
    pub projects: usize,
    pub layouts: usize,
    pub conflict: Option<Conflict>,
    /// Modules whose action types this profile uses.
    pub modules: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ModuleStatus {
    /// Settings can be applied.
    Ready,
    /// The module is not part of this DeckPilot; its data is not imported.
    Missing,
    /// The export is newer than this module understands; not imported.
    Incompatible,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModulePreview {
    pub id: String,
    pub name: Option<String>,
    pub status: ModuleStatus,
    pub enabled: bool,
    /// Settings that are not portable for the local module and are skipped.
    pub skipped_settings: Vec<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingResource {
    pub key: ResourceKey,
    pub kind: Option<ResourceKind>,
    /// Profiles that use it.
    pub profiles: Vec<String>,
}

/// What an import would bring, shown before the user decides.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub exported_at: i64,
    pub app_version: String,
    pub profiles: Vec<ProfilePreview>,
    pub modules: Vec<ModulePreview>,
    /// Action types no installed module provides; such actions are kept and
    /// shown as unavailable.
    pub unknown_action_types: Vec<String>,
    /// Resources the profiles use that are not set up on this computer.
    pub missing_resources: Vec<MissingResource>,
    pub warnings: Vec<String>,
    /// Local profiles that a replacing import would remove.
    pub local_profiles: Vec<(ProfileId, String)>,
    /// Portable application settings in the export.
    pub settings: AppSettings,
    pub variables: VariablesPreview,
    /// Names of the layouts in the export that no exported profile uses.
    pub unassigned_layouts: Vec<String>,
    /// Every Close Application action of the selected profiles. Each is
    /// imported unbound (it closes nothing) unless the user confirms it
    /// ([`ImportOptions::confirmed_close_actions`]): its application key
    /// could name an application bound on this computer.
    pub close_actions: Vec<CloseActionPreview>,
    /// Every script in the export. Each arrives untrusted, with no grants,
    /// and never runs until the user reviews it on the Scripts page;
    /// nothing runs on import.
    pub scripts: Vec<ScriptPreview>,
    /// Names of the key effect profiles in the export (payload version 10).
    pub effect_profiles: Vec<String>,
}

/// One script of an export, as the preview lists it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptPreview {
    pub profile: ProfileId,
    pub id: deckpilot_core::ScriptId,
    pub name: String,
    /// Size of its source, in bytes.
    pub bytes: usize,
}

/// The Close Application action type (`system.close-app`).
pub const CLOSE_APP: &str = "system.close-app";

/// A Close Application action an import brings: one entry per copy (a
/// profile's, or the layout library's for layouts no profile uses). The
/// same action can be in both; confirmation is by id and covers every
/// copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseActionPreview {
    /// The profile it belongs to; `None` for the layout library.
    pub profile: Option<ProfileId>,
    pub profile_name: Option<String>,
    /// It is a copy in the layout library.
    pub in_library: bool,
    /// Its id in the export, as [`ImportOptions::confirmed_close_actions`]
    /// names it.
    pub action: ActionInstanceId,
    pub name: String,
    /// The application it would close: a resource key, or a project role
    /// as `role:<name>`.
    pub application: Option<String>,
    /// That key is bound on this computer, so confirming it closes a real
    /// application here.
    pub bound_here: bool,
    /// It force-quits: the `force` of any copy, or an override of a key,
    /// step or node anywhere in the export that runs it.
    pub force: bool,
}

/// The overrides of `action` in `value` (bindings, steps, nodes): every
/// object with `"action": <id>`, its `overrides` and `mappings`.
fn for_each_use(
    value: &mut serde_json::Value,
    action: &str,
    visit: &mut dyn FnMut(&mut serde_json::Map<String, serde_json::Value>),
) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("action").and_then(serde_json::Value::as_str) == Some(action) {
                visit(map);
            }
            for child in map.values_mut() {
                for_each_use(child, action, visit);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                for_each_use(item, action, visit);
            }
        }
        _ => {}
    }
}

fn forces(map: &serde_json::Map<String, serde_json::Value>) -> bool {
    map.get("overrides")
        .and_then(|o| o.get("force"))
        .is_some_and(|f| f.get("value") == Some(&serde_json::Value::Bool(true)))
}

/// Every Close Application action of `payload`, its profiles' and its
/// layout library's.
fn close_actions(
    payload: &Payload,
    machine: Option<&deckpilot_core::MachineConfig>,
) -> Vec<CloseActionPreview> {
    let mut whole = serde_json::to_value(payload).unwrap_or_default();
    let mut forced: BTreeSet<ActionInstanceId> = BTreeSet::new();
    let all = payload
        .profiles
        .iter()
        .flat_map(|p| p.actions.iter())
        .chain(&payload.library.actions)
        .filter(|a| a.action_type.as_str() == CLOSE_APP);
    for action in all {
        let mut force = action.parameters.boolean("force") == Some(true);
        for_each_use(&mut whole, &action.id.to_string(), &mut |map| {
            force |= forces(map);
        });
        if force {
            forced.insert(action.id);
        }
    }
    let entry = |action: &deckpilot_core::ActionInstance, profile: Option<&Profile>| {
        let role = |role: &String| {
            profile.and_then(|p| {
                p.projects
                    .iter()
                    .find_map(|p| p.resources.get(role).cloned())
            })
        };
        let (application, key, by_role) = match action.parameters.resource("application") {
            Some(ResourceRef::Fixed { key }) => (Some(key.to_string()), Some(key.clone()), false),
            Some(ResourceRef::ProjectRole { role: name }) => {
                (Some(format!("role:{name}")), role(name), true)
            }
            None => (None, None, false),
        };
        CloseActionPreview {
            profile: profile.map(|p| p.id),
            profile_name: profile.map(|p| p.name.clone()),
            in_library: profile.is_none(),
            action: action.id,
            name: action.name.clone(),
            application,
            // A role may name a different key in each project.
            bound_here: by_role
                || key
                    .as_ref()
                    .is_some_and(|k| machine.is_some_and(|m| m.binding(k).is_some())),
            force: forced.contains(&action.id),
        }
    };
    let mut entries = Vec::new();
    for profile in &payload.profiles {
        for action in profile
            .actions
            .iter()
            .filter(|a| a.action_type.as_str() == CLOSE_APP)
        {
            entries.push(entry(action, Some(profile)));
        }
    }
    for action in payload
        .library
        .actions
        .iter()
        .filter(|a| a.action_type.as_str() == CLOSE_APP)
    {
        entries.push(entry(action, None));
    }
    entries
}

/// `payload` with every Close Application action whose id is not in
/// `confirmed` made harmless in every copy, its profiles' and its layout
/// library's: its application points at a key of its own that nothing
/// binds (`import.close-<id>`), `force` is off, and the `application` and
/// `force` overrides and mappings of every key, step and node that runs it
/// are removed. Done before anything is planned, so no later write (the
/// library's copies are stored after the profiles') can restore it.
/// Returns those actions' ids and names, once per id.
pub fn unbind_unconfirmed_closes(
    payload: &Payload,
    confirmed: &[ActionInstanceId],
) -> Result<(Payload, Vec<(ActionInstanceId, String)>), PortabilityError> {
    let mut payload = payload.clone();
    let mut unconfirmed: BTreeMap<ActionInstanceId, String> = BTreeMap::new();
    let copies = payload
        .profiles
        .iter_mut()
        .flat_map(|p| p.actions.iter_mut())
        .chain(payload.library.actions.iter_mut());
    for action in copies {
        if action.action_type.as_str() != CLOSE_APP || confirmed.contains(&action.id) {
            continue;
        }
        let key = ResourceKey::new(format!("import.close-{}", action.id))
            .map_err(|e| PortabilityError::Invalid(e.to_string()))?;
        action.parameters = std::mem::take(&mut action.parameters)
            .with(
                "application",
                ParameterValue::Resource(ResourceRef::Fixed { key }),
            )
            .with("force", ParameterValue::Boolean(false));
        unconfirmed
            .entry(action.id)
            .or_insert_with(|| action.name.clone());
    }
    if unconfirmed.is_empty() {
        return Ok((payload, Vec::new()));
    }
    let strip = |value: &mut serde_json::Value| {
        for id in unconfirmed.keys() {
            for_each_use(value, &id.to_string(), &mut |map| {
                for field in ["overrides", "mappings"] {
                    if let Some(serde_json::Value::Object(values)) = map.get_mut(field) {
                        values.remove("application");
                        values.remove("force");
                    }
                }
            });
        }
    };
    for profile in &mut payload.profiles {
        let mut value = serde_json::to_value(&*profile)?;
        strip(&mut value);
        *profile = serde_json::from_value(value)?;
    }
    let mut library = serde_json::to_value(&payload.library)?;
    strip(&mut library);
    payload.library = serde_json::from_value(library)?;
    Ok((payload, unconfirmed.into_iter().collect()))
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VariablesPreview {
    /// Variables that do not exist here and would be created.
    pub new: Vec<VariableKey>,
    /// Variables that exist here with the same type; the local definition
    /// is kept.
    pub existing: Vec<VariableKey>,
    /// Exported variables whose type differs from the local one; their
    /// values are not imported.
    pub incompatible: Vec<VariableKey>,
    /// Values of profiles and projects.
    pub values: usize,
    /// Global values, applied only with the application settings.
    pub global_values: usize,
}

fn variables_preview(
    payload: &Payload,
    store: &SqliteStore,
) -> Result<VariablesPreview, PortabilityError> {
    let mut preview = VariablesPreview::default();
    for definition in &payload.variables.definitions {
        match store.shared_variable(&definition.key)? {
            None => preview.new.push(definition.key.clone()),
            Some(local) if local.definition.value_type != definition.value_type => {
                preview.incompatible.push(definition.key.clone());
            }
            Some(_) => preview.existing.push(definition.key.clone()),
        }
    }
    for value in &payload.variables.values {
        if value.scope == ScopeKey::Global {
            preview.global_values += 1;
        } else {
            preview.values += 1;
        }
    }
    Ok(preview)
}

/// Describes `payload` relative to the local configuration.
pub fn preview(
    payload: &Payload,
    store: &SqliteStore,
    modules: &ModuleRegistry,
    warnings: Vec<String>,
) -> Result<ImportPreview, PortabilityError> {
    let local = store.list_profiles()?;
    let machine = store.load_machine_config()?;
    let mut unknown = BTreeSet::new();
    let mut profiles = Vec::new();
    let mut missing: BTreeMap<ResourceKey, MissingResource> = BTreeMap::new();
    let closes = close_actions(payload, machine.as_ref());
    for profile in &payload.profiles {
        let conflict = if let Some(same) = local.iter().find(|l| l.id == profile.id) {
            Some(Conflict::SameId {
                name: same.name.clone(),
            })
        } else {
            local
                .iter()
                .find(|l| l.name.eq_ignore_ascii_case(&profile.name))
                .map(|same| Conflict::SameName { id: same.id })
        };
        let mut used_modules = BTreeSet::new();
        for action in &profile.actions {
            match modules.availability(&action.action_type) {
                Availability::Unknown => {
                    unknown.insert(action.action_type.to_string());
                }
                Availability::Available | Availability::ModuleDisabled { .. } => {}
            }
            if let Some(module) = ModuleId::owner_of(&action.action_type) {
                used_modules.insert(module.to_string());
            }
        }
        for key in resource_keys(profile) {
            let bound = machine.as_ref().is_some_and(|m| m.binding(&key).is_some());
            if !bound {
                missing
                    .entry(key.clone())
                    .or_insert_with(|| MissingResource {
                        kind: payload.resources.get(&key).copied().flatten(),
                        key: key.clone(),
                        profiles: Vec::new(),
                    })
                    .profiles
                    .push(profile.name.clone());
            }
        }
        profiles.push(ProfilePreview {
            id: profile.id,
            name: profile.name.clone(),
            actions: profile.actions.len(),
            workflows: profile.workflows.len(),
            projects: profile.projects.len(),
            layouts: profile.layouts.len(),
            conflict,
            modules: used_modules.into_iter().collect(),
        });
    }
    let module_previews = payload
        .modules
        .iter()
        .map(|(id, export)| module_preview(modules, id, export))
        .collect();
    Ok(ImportPreview {
        exported_at: payload.exported_at,
        app_version: payload.app_version.clone(),
        profiles,
        modules: module_previews,
        unknown_action_types: unknown.into_iter().collect(),
        missing_resources: missing.into_values().collect(),
        warnings,
        local_profiles: local.into_iter().map(|p| (p.id, p.name)).collect(),
        settings: payload.settings.clone(),
        variables: variables_preview(payload, store)?,
        unassigned_layouts: payload
            .library
            .layouts
            .iter()
            .map(|l| l.name.clone())
            .collect(),
        close_actions: closes,
        scripts: payload
            .scripts
            .iter()
            .map(|s| ScriptPreview {
                profile: s.profile,
                id: s.script.id,
                name: s.script.name.clone(),
                bytes: s.script.source.len(),
            })
            .collect(),
        effect_profiles: payload
            .effect_profiles
            .iter()
            .map(|p| p.name.clone())
            .collect(),
    })
}

fn module_preview(
    modules: &ModuleRegistry,
    id: &str,
    export: &crate::ModuleExport,
) -> ModulePreview {
    let missing = |problem: &str| ModulePreview {
        id: id.to_owned(),
        name: None,
        status: ModuleStatus::Missing,
        enabled: export.enabled,
        skipped_settings: Vec::new(),
        problem: Some(problem.to_owned()),
    };
    let Ok(module) = ModuleId::new(id) else {
        return missing("invalid module identifier");
    };
    let Some(manifest) = modules.manifest(&module) else {
        return missing("this DeckPilot does not include the module");
    };
    match modules.validate_import(&module, export.version, &export.settings) {
        Ok((_, skipped)) => ModulePreview {
            id: id.to_owned(),
            name: Some(manifest.name.clone()),
            status: ModuleStatus::Ready,
            enabled: export.enabled,
            skipped_settings: skipped,
            problem: None,
        },
        Err(error) => ModulePreview {
            id: id.to_owned(),
            name: Some(manifest.name.clone()),
            status: ModuleStatus::Incompatible,
            enabled: export.enabled,
            skipped_settings: Vec::new(),
            problem: Some(error.to_string()),
        },
    }
}

/// Merge into or replace the local configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImportMode {
    /// Add the selected profiles; conflicts are resolved per profile.
    #[default]
    Merge,
    /// Remove all local profiles and import the selected ones. Machine
    /// resources stay as they are.
    Replace,
}

/// What to do with a profile whose identifier exists locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictResolution {
    /// Import as a new, independent profile with new identifiers.
    #[default]
    KeepBoth,
    /// Overwrite the local profile.
    Replace,
    /// Do not import this profile.
    Skip,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOptions {
    #[serde(default)]
    pub mode: ImportMode,
    /// Profiles to import; must be part of the export.
    pub profiles: Vec<ProfileId>,
    #[serde(default)]
    pub conflicts: BTreeMap<ProfileId, ConflictResolution>,
    /// Apply the exported module settings (enabled state and portable
    /// settings).
    #[serde(default)]
    pub module_settings: bool,
    /// Apply the exported application settings.
    #[serde(default)]
    pub app_settings: bool,
    /// Close Application actions (ids as in the export) the user confirmed
    /// in the preview; every other one is imported unbound
    /// ([`unbind_unconfirmed_closes`]).
    #[serde(default)]
    pub confirmed_close_actions: Vec<ActionInstanceId>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    /// `(id, name)` of profiles written.
    pub imported: Vec<(ProfileId, String)>,
    pub removed: Vec<(ProfileId, String)>,
    pub skipped: Vec<String>,
    /// Profiles imported with new identifiers to avoid a clash.
    pub renamed: Vec<String>,
    pub modules: Vec<String>,
    /// Application settings that were applied.
    pub settings: Vec<String>,
    /// Shared variables that were created.
    pub variables: Vec<String>,
    /// Project variables that were created.
    pub project_variables: Vec<String>,
    /// Number of shared variable values that were set.
    pub variable_values: usize,
    /// Values that were not imported, and why.
    pub skipped_values: Vec<String>,
    /// Layouts of no profile that were imported.
    pub layouts: Vec<String>,
    /// Close Application actions imported unbound because they were not
    /// confirmed.
    pub unbound_close_actions: Vec<String>,
    /// Scripts that were written, as named here: each untrusted, until
    /// reviewed.
    pub scripts: Vec<String>,
    /// Key effect profiles that were added (a taken name gets ` (2)` …).
    pub effect_profiles: Vec<String>,
    /// Key effect profiles of the export kept as they are here (a profile
    /// with the same id exists).
    pub kept_effect_profiles: Vec<String>,
}

impl ImportSummary {
    /// The summary of [`plan`] corrected to what
    /// [`SqliteStore::apply_changes`] stored: the effect profiles under
    /// the names they were written with, which differ from the planned
    /// ones when another window took a name in between.
    #[must_use]
    pub fn applied(mut self, applied: &deckpilot_storage::AppliedChanges) -> Self {
        let stored = &applied.effect_profiles;
        self.effect_profiles = stored.added.iter().map(|p| p.name.clone()).collect();
        self.kept_effect_profiles.clone_from(&stored.kept);
        self
    }
}

/// How the layouts, actions and icons of an import relate to the shared
/// records here, decided once per identifier for the whole import, so a
/// layout two imported profiles share stays shared.
#[derive(Debug, Default)]
struct SharedIds {
    /// Identifiers that get a new one, old → new.
    renamed: BTreeMap<String, String>,
    /// Identifiers decided to be kept.
    kept: BTreeSet<String>,
}

impl SharedIds {
    /// Whether the item `id` of `kind` with `content` can keep its id: no
    /// record has it, the record holds the same, or it is only used by
    /// profiles the import removes.
    fn decide(
        &mut self,
        kind: deckpilot_storage::ItemKind,
        id: &str,
        content: &serde_json::Value,
        store: &SqliteStore,
        removed: &BTreeSet<ProfileId>,
        replace_all: bool,
    ) -> Result<(), PortabilityError> {
        if self.kept.contains(id) || self.renamed.contains_key(id) {
            return Ok(());
        }
        let keep = match store.stored_item(kind, id)? {
            None => true,
            Some(local) => {
                let same = serde_json::from_str::<serde_json::Value>(&local)
                    .is_ok_and(|local| local == *content);
                same || replace_all
                    || (kind == deckpilot_storage::ItemKind::Layout
                        && id.parse().is_ok_and(|layout| {
                            store.layout_users(layout).is_ok_and(|users| {
                                !users.is_empty()
                                    && users.iter().all(|u| removed.contains(&u.profile_id))
                            })
                        }))
            }
        };
        if keep {
            self.kept.insert(id.to_owned());
        } else {
            self.renamed
                .insert(id.to_owned(), deckpilot_core::LayoutId::new().to_string());
        }
        Ok(())
    }

    /// `value` with the renamed identifiers replaced everywhere (bindings,
    /// workflow steps, default layouts, *Switch layout* targets, a Multi
    /// Action Switch's states).
    fn apply<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        value: &T,
    ) -> Result<T, PortabilityError> {
        let mut text = serde_json::to_string(value)?;
        for (old, new) in &self.renamed {
            text = text.replace(old.as_str(), new);
        }
        Ok(serde_json::from_str(&text)?)
    }

    fn resolve_profile(
        &mut self,
        profile: &Profile,
        store: &SqliteStore,
        removed: &BTreeSet<ProfileId>,
        replace_all: bool,
    ) -> Result<Profile, PortabilityError> {
        use deckpilot_storage::ItemKind;
        for layout in &profile.layouts {
            let content = serde_json::to_value(layout)?;
            self.decide(
                ItemKind::Layout,
                &layout.id.to_string(),
                &content,
                store,
                removed,
                replace_all,
            )?;
        }
        for action in &profile.actions {
            let content = serde_json::to_value(action)?;
            self.decide(
                ItemKind::Action,
                &action.id.to_string(),
                &content,
                store,
                removed,
                replace_all,
            )?;
        }
        for icon in &profile.icons {
            let content = serde_json::to_value(icon)?;
            self.decide(
                ItemKind::Icon,
                &icon.id.to_string(),
                &content,
                store,
                removed,
                replace_all,
            )?;
        }
        self.apply(profile)
    }

    fn resolve(
        &mut self,
        library: &crate::LibraryExport,
        store: &SqliteStore,
        removed: &BTreeSet<ProfileId>,
        replace_all: bool,
    ) -> Result<crate::LibraryExport, PortabilityError> {
        use deckpilot_storage::ItemKind;
        for layout in &library.layouts {
            let content = serde_json::to_value(layout)?;
            self.decide(
                ItemKind::Layout,
                &layout.id.to_string(),
                &content,
                store,
                removed,
                replace_all,
            )?;
        }
        for action in &library.actions {
            let content = serde_json::to_value(action)?;
            self.decide(
                ItemKind::Action,
                &action.id.to_string(),
                &content,
                store,
                removed,
                replace_all,
            )?;
        }
        for icon in &library.icons {
            let content = serde_json::to_value(icon)?;
            self.decide(
                ItemKind::Icon,
                &icon.id.to_string(),
                &content,
                store,
                removed,
                replace_all,
            )?;
        }
        self.apply(library)
    }
}

/// The scripts of the imported profiles, in the profile each ended up as.
/// That profile never holds scripts here before the import (a profile
/// that exists here is imported as a copy, with a new id, or replaced,
/// which removes its scripts first), so each is a new script: untrusted,
/// with no grants. Nothing runs.
fn plan_scripts(
    payload: &Payload,
    moved: &BTreeMap<ProfileId, ProfileId>,
    changes: &mut ConfigChanges,
    summary: &mut ImportSummary,
) {
    for exported in &payload.scripts {
        let Some(target) = moved.get(&exported.profile).copied() else {
            continue;
        };
        summary.scripts.push(exported.script.name.clone());
        changes.scripts.push((target, exported.script.clone()));
    }
}

/// The key effect profiles of the export: those whose id no profile here
/// has are added (a taken name gets ` (2)` …); a local profile with the
/// same id is kept as it is, so the imported actions show the local look.
/// An import whose new profiles do not fit is refused (`limit`).
fn plan_effect_profiles(
    payload: &Payload,
    store: &SqliteStore,
    changes: &mut ConfigChanges,
    summary: &mut ImportSummary,
) -> Result<(), PortabilityError> {
    // Refused here, before anything is written, when the new ones do not
    // fit; the summary names each as it will be stored.
    let planned = store.plan_effect_profile_import(&payload.effect_profiles)?;
    summary
        .effect_profiles
        .extend(planned.added.iter().map(|p| p.name.clone()));
    summary.kept_effect_profiles = planned.kept;
    changes.effect_profiles.clone_from(&payload.effect_profiles);
    Ok(())
}

fn unique_name(name: &str, taken: &BTreeSet<String>) -> String {
    let base = format!("{name} (imported)");
    if !taken.contains(&base.to_lowercase()) {
        return base;
    }
    // One of the next `taken.len() + 1` numbers is free.
    for n in 2..=taken.len() + 2 {
        let candidate = format!("{name} (imported {n})");
        if !taken.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!("a free name exists")
}

/// Validated module settings to apply. Declarative validation only: no
/// module code runs, and missing or incompatible modules are skipped.
fn plan_modules(
    payload: &Payload,
    modules: &ModuleRegistry,
    summary: &mut ImportSummary,
) -> Vec<(ModuleId, ModuleSettings)> {
    let mut states = Vec::new();
    for (id, export) in &payload.modules {
        let Ok(module) = ModuleId::new(id.clone()) else {
            continue;
        };
        if !modules.contains(&module) {
            continue;
        }
        if let Ok((config, _)) = modules.validate_import(&module, export.version, &export.settings)
        {
            states.push((
                module,
                ModuleSettings {
                    enabled: export.enabled,
                    config,
                },
            ));
            summary.modules.push(id.clone());
        }
    }
    states
}

/// The export has global shared variable values (applied with the
/// application settings).
fn has_global_values(payload: &Payload) -> bool {
    payload
        .variables
        .values
        .iter()
        .any(|v| v.scope == ScopeKey::Global)
}

/// Local profiles the import removes: all of them when replacing, else
/// those the user chose to replace.
fn removed_profiles(
    options: &ImportOptions,
    local: &[deckpilot_storage::ProfileSummary],
    selected: &[&Profile],
) -> BTreeSet<ProfileId> {
    if options.mode == ImportMode::Replace {
        return local.iter().map(|p| p.id).collect();
    }
    selected
        .iter()
        .filter(|profile| {
            local.iter().any(|l| l.id == profile.id)
                && options
                    .conflicts
                    .get(&profile.id)
                    .copied()
                    .unwrap_or_default()
                    == ConflictResolution::Replace
        })
        .map(|profile| profile.id)
        .collect()
}

/// Turns the user's choices into one set of changes. Nothing is written.
#[allow(clippy::too_many_lines)] // The steps of one import, in order.
pub fn plan(
    payload: &Payload,
    options: &ImportOptions,
    store: &SqliteStore,
    modules: &ModuleRegistry,
) -> Result<(ConfigChanges, ImportSummary), PortabilityError> {
    let mut changes = ConfigChanges::default();
    let mut summary = ImportSummary::default();
    // Close Application actions close nothing until confirmed (an imported
    // one could name an application bound here): unbound by id in every
    // copy, the profiles' and the layout library's, before anything else.
    let (mut payload, unbound) =
        unbind_unconfirmed_closes(payload, &options.confirmed_close_actions)?;
    // Decision 9, by what a workflow holds whatever version the file
    // declares: a workflow with Run Command or Interactive Terminal nodes
    // or other decision features never starts by a trigger until the user
    // resumes it, and no command (program, arguments) comes in.
    for profile in &mut payload.profiles {
        for workflow in &mut profile.workflows {
            let decision = crate::workflow_file::has_command_nodes(workflow)
                || crate::payload::has_decision_graph(workflow);
            if decision {
                crate::workflow_file::strip_commands(workflow);
                if !workflow.triggers.is_empty() {
                    workflow.triggers_paused = true;
                }
            }
        }
    }
    let payload = &payload;
    // Reported for what this import writes: the selected profiles and the
    // layout library.
    summary.unbound_close_actions = unbound
        .into_iter()
        .filter(|(id, _)| {
            payload.library.actions.iter().any(|a| a.id == *id)
                || payload
                    .profiles
                    .iter()
                    .filter(|p| options.profiles.contains(&p.id))
                    .any(|p| p.actions.iter().any(|a| a.id == *id))
        })
        .map(|(_, name)| name)
        .collect();
    let local = store.list_profiles()?;
    let selected: Vec<&Profile> = options
        .profiles
        .iter()
        .map(|id| {
            payload
                .profiles
                .iter()
                .find(|p| p.id == *id)
                .ok_or_else(|| {
                    PortabilityError::Invalid("a selected profile is not in the export".into())
                })
        })
        .collect::<Result<_, _>>()?;
    let apply_settings = options.app_settings && !payload.settings.is_empty();
    let settings_selected = options.app_settings && (apply_settings || has_global_values(payload));
    if selected.is_empty() && !options.module_settings && !settings_selected {
        return Err(PortabilityError::Invalid(
            "nothing selected to import".into(),
        ));
    }

    // Local profiles that will remain, and their projects: an imported
    // project must never end up in two profiles.
    let removed = removed_profiles(options, &local, &selected);
    // Where the exported profiles and projects ended up, for their values.
    let mut moved_profiles: BTreeMap<ProfileId, ProfileId> = BTreeMap::new();
    let mut moved_projects: BTreeMap<ProjectId, (ProfileId, ProjectId)> = BTreeMap::new();
    let mut remaining_projects: HashSet<ProjectId> = HashSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let replace_all = options.mode == ImportMode::Replace;
    let mut shared = SharedIds::default();
    for summary_entry in &local {
        if removed.contains(&summary_entry.id) {
            continue;
        }
        names.insert(summary_entry.name.to_lowercase());
        if let Some(profile) = store.load_profile(summary_entry.id)? {
            remaining_projects.extend(profile.projects.iter().map(|p| p.id));
        }
    }

    for profile in selected {
        let exists = local.iter().any(|l| l.id == profile.id) && !removed.contains(&profile.id);
        let resolution = options
            .conflicts
            .get(&profile.id)
            .copied()
            .unwrap_or_default();
        if exists && resolution == ConflictResolution::Skip {
            summary.skipped.push(profile.name.clone());
            continue;
        }
        let clashes = profile
            .projects
            .iter()
            .any(|p| remaining_projects.contains(&p.id));
        let imported = if exists || clashes {
            // New identifiers for the profile and everything in it.
            let name = unique_name(&profile.name, &names);
            summary.renamed.push(name.clone());
            profile.duplicate(&name)
        } else {
            profile.clone()
        };
        // Icons are stored as DeckPilot encoded them, never as they came.
        let mut imported = imported;
        // Machine-local fields (a remote's connection id, an IDE's
        // executable and arguments, a repository's commands) only mean
        // something on the computer that set them; exports leave them out,
        // crafted ones are dropped: an imported file never decides what
        // runs or with which arguments.
        for project in &mut imported.projects {
            project.make_portable();
        }
        // Definitions are database-wide; they come from
        // `Payload::project_variables` only.
        imported.project_variables.clear();
        for icon in &mut imported.icons {
            *icon = deckpilot_render::icons::sanitize(icon)
                .map_err(|e| PortabilityError::Invalid(format!("icon “{}”: {e}", icon.name)))?;
        }
        // Folders of exports from before the reserved Back key get their
        // Back setting as stored ones did in migration 11; settings that
        // came with the export are kept as they are.
        let catalog = deckpilot_device::ModelCatalog::builtin();
        for layout in &mut imported.layouts {
            if let Some(model) = catalog.get(&layout.model) {
                layout.assign_folder_backs(&model.capabilities);
            }
            // Folder keys keep only what opens their folder; the rest is
            // recovered, as migration 12 did with stored layouts. They
            // show their folder's name, as migration 13 made them.
            layout.normalize_folder_controls();
            layout.normalize_folder_labels();
        }
        // Layouts, actions and icons are shared records: one that exists
        // here with other content is never overwritten for profiles that
        // stay; the imported one gets a new id.
        let imported = shared.resolve_profile(&imported, store, &removed, replace_all)?;
        names.insert(imported.name.to_lowercase());
        remaining_projects.extend(imported.projects.iter().map(|p| p.id));
        moved_profiles.insert(profile.id, imported.id);
        // `duplicate` keeps the order of the projects.
        for (old, new) in profile.projects.iter().zip(&imported.projects) {
            moved_projects.insert(old.id, (imported.id, new.id));
        }
        summary.imported.push((imported.id, imported.name.clone()));
        changes.save_profiles.push(imported);
    }
    for id in &removed {
        changes.delete_profiles.push(*id);
        if let Some(entry) = local.iter().find(|l| l.id == *id) {
            summary.removed.push((entry.id, entry.name.clone()));
        }
    }
    plan_library(
        payload,
        store,
        &mut shared,
        &removed,
        replace_all,
        &mut changes,
        &mut summary,
    )?;

    if options.module_settings {
        changes.module_states = plan_modules(payload, modules, &mut summary);
    }
    let moved = Moved {
        profiles: &moved_profiles,
        projects: &moved_projects,
    };
    plan_variables(
        payload,
        store,
        options.app_settings,
        &moved,
        &mut changes,
        &mut summary,
    )?;
    plan_scripts(payload, &moved_profiles, &mut changes, &mut summary);
    plan_effect_profiles(payload, store, &mut changes, &mut summary)?;
    plan_project_variables(payload, store, &mut changes, &mut summary)?;
    if apply_settings && let Some(updates) = payload.settings.updates {
        changes.settings.push(plan_update_settings(updates, store)?);
        summary.settings.push("updates".into());
    }
    Ok((changes, summary))
}

/// The layouts of no profile in the export (an export of everything).
/// Replacing everything also removes the local layouts no profile uses.
fn plan_library(
    payload: &Payload,
    store: &SqliteStore,
    shared: &mut SharedIds,
    removed: &BTreeSet<ProfileId>,
    replace_all: bool,
    changes: &mut ConfigChanges,
    summary: &mut ImportSummary,
) -> Result<(), PortabilityError> {
    changes.delete_unused_layouts = replace_all;
    if payload.library.is_empty() {
        return Ok(());
    }
    let mut library = shared.resolve(&payload.library, store, removed, replace_all)?;
    for layout in &mut library.layouts {
        layout.normalize_folder_controls();
        layout.normalize_folder_labels();
    }
    for icon in &mut library.icons {
        *icon = deckpilot_render::icons::sanitize(icon)
            .map_err(|e| PortabilityError::Invalid(format!("icon “{}”: {e}", icon.name)))?;
    }
    summary
        .layouts
        .extend(library.layouts.iter().map(|l| l.name.clone()));
    changes.unassigned_layouts = library.layouts;
    changes.unassigned_actions = library.actions;
    changes.unassigned_icons = library.icons;
    Ok(())
}

/// Where exported profiles and projects were imported to.
struct Moved<'a> {
    profiles: &'a BTreeMap<ProfileId, ProfileId>,
    projects: &'a BTreeMap<ProjectId, (ProfileId, ProjectId)>,
}

impl Moved<'_> {
    /// The scope a value lands at; `None`: its profile is not imported.
    fn scope(&self, scope: ScopeKey, app_settings: bool) -> Option<ScopeKey> {
        match scope {
            ScopeKey::Global if app_settings => Some(ScopeKey::Global),
            ScopeKey::Profile { profile } => self
                .profiles
                .get(&profile)
                .map(|profile| ScopeKey::Profile { profile: *profile }),
            ScopeKey::Project { project, .. } => {
                self.projects
                    .get(&project)
                    .map(|(profile, project)| ScopeKey::Project {
                        profile: *profile,
                        project: *project,
                    })
            }
            // Global values without the application settings; values of a
            // run are refused by validation.
            ScopeKey::Global | ScopeKey::Execution { .. } => None,
        }
    }

    /// The value with project and profile ids moved along; `Err`: why it
    /// cannot be imported at `scope`.
    fn value(&self, value: &VariableValue, scope: ScopeKey) -> Result<VariableValue, &'static str> {
        let owner = match scope {
            ScopeKey::Profile { profile } | ScopeKey::Project { profile, .. } => Some(profile),
            ScopeKey::Global | ScopeKey::Execution { .. } => None,
        };
        Ok(match value {
            VariableValue::ProjectId(project) => match self.projects.get(project) {
                Some((profile, id)) if owner.is_none_or(|owner| owner == *profile) => {
                    VariableValue::ProjectId(*id)
                }
                Some(_) => return Err("it names a project of another profile"),
                None if owner.is_some() => return Err("it names a project that is not imported"),
                None => value.clone(),
            },
            VariableValue::ProfileId(profile) => match self.profiles.get(profile) {
                Some(id) if owner.is_none_or(|owner| owner == *id) => VariableValue::ProfileId(*id),
                _ if owner.is_some() => return Err("it names another profile"),
                _ => value.clone(),
            },
            other => other.clone(),
        })
    }
}

/// The shared variables to create and the values to set. Local
/// definitions are never replaced; values follow their profile or project
/// to where it was imported; global values only with the application
/// settings. A value that does not fit is skipped and reported, never
/// forced.
fn plan_variables(
    payload: &Payload,
    store: &SqliteStore,
    app_settings: bool,
    moved: &Moved<'_>,
    changes: &mut ConfigChanges,
    summary: &mut ImportSummary,
) -> Result<(), PortabilityError> {
    let mut effective: BTreeMap<VariableKey, VariableDefinition> = BTreeMap::new();
    for definition in &payload.variables.definitions {
        if let Some(local) = store.shared_variable(&definition.key)? {
            effective.insert(definition.key.clone(), local.definition);
        } else {
            effective.insert(definition.key.clone(), definition.clone());
            changes.variables.push(definition.clone());
            summary.variables.push(definition.key.to_string());
        }
    }
    for exported in &payload.variables.values {
        let Some(scope) = moved.scope(exported.scope, app_settings) else {
            continue;
        };
        let skip = |reason: &str| format!("`{}`: {reason}", exported.key);
        let definition = match effective.get(&exported.key) {
            Some(definition) => Some(definition.clone()),
            // A module's variable, declared here by the module.
            None => store.shared_variable(&exported.key)?.map(|s| s.definition),
        };
        let Some(definition) = definition else {
            summary
                .skipped_values
                .push(skip("the variable does not exist here"));
            continue;
        };
        if definition.sensitive {
            summary
                .skipped_values
                .push(skip("the variable is sensitive here"));
            continue;
        }
        let value = match moved.value(&exported.value, scope) {
            Ok(value) => value,
            Err(reason) => {
                summary.skipped_values.push(skip(reason));
                continue;
            }
        };
        if let Err(issue) = definition.check_value(&scope, &value) {
            summary.skipped_values.push(skip(&issue.to_string()));
            continue;
        }
        changes
            .variable_values
            .push((exported.key.clone(), scope, value));
        summary.variable_values += 1;
    }
    Ok(())
}

/// The update preferences to store: the exported ones, with this
/// computer's time of the last check.
fn plan_update_settings(
    updates: crate::payload::UpdateSettings,
    store: &SqliteStore,
) -> Result<(String, String), PortabilityError> {
    let local: UpdatePreferences = store
        .setting(PREFERENCES_SETTING)?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let preferences = UpdatePreferences {
        mode: updates.mode,
        automatic_checks: updates.automatic_checks,
        check_interval_hours: updates.check_interval_hours,
        last_check: local.last_check,
        // The update channel is this computer's choice; it is not exported.
        channel: local.channel,
    }
    .sanitized();
    let text = serde_json::to_string(&preferences)
        .map_err(|e| PortabilityError::Invalid(e.to_string()))?;
    Ok((PREFERENCES_SETTING.to_owned(), text))
}

#[cfg(test)]
mod tests;
