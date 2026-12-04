//! The decrypted content of an export.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use deckpilot_core::key_effects::{EffectProfile, EffectProfileId};
use deckpilot_core::variables::project_variables::ProjectVariableDefinition;
use deckpilot_core::variables::{ScopeKey, VariableDefinition, VariableKey, VariableValue};
use deckpilot_core::{
    ActionParameters, ModuleRegistry, ParameterValue, Profile, ProfileId, ResourceKey,
    ResourceKind, ResourceRef,
};
use deckpilot_storage::crypto::{KdfParams, Password};
use deckpilot_storage::{ConfigStore, SqliteStore};
use deckpilot_update::policy::{PREFERENCES_SETTING, UpdateMode, UpdatePreferences};

use crate::{PortabilityError, archive};

/// Newest version of [`Payload`] this build reads and writes. Version 2
/// adds shared variables and may carry profile documents of document
/// version 5 (references, inline invocations); a DeckPilot that reads only
/// version 1 refuses it instead of silently dropping what it does not
/// know. Version 3 adds [`Payload::library`], layouts no exported profile
/// uses; an export without such layouts is written as version 2, which
/// releases up to 0.8.1 read (profiles carry their layouts, as before).
/// Version 4 marks an export whose layouts have key labels
/// (`KeyAppearance.labels`): a release that reads at most 3 refuses it
/// instead of importing the keys without their labels. An export without
/// labels is written as version 2 or 3, as before.
/// Version 5 marks an export with project repositories (`repositories`,
/// `defaultRepository`) other than the one the `repository` role stands
/// for: a release that reads at most 4 refuses it instead of dropping the
/// repositories. An export whose projects have only that derived
/// repository leaves it out (the importer derives it again) and is
/// written as before.
/// Version 6 marks an export with scripts ([`Payload::scripts`]): a release
/// that reads at most 5 refuses it instead of dropping them. An export
/// without scripts keeps its version.
/// Version 7 marks an export with project variables
/// ([`Payload::project_variables`], or a project's own values,
/// `Project::variables`): a release that reads at most 6 refuses it
/// instead of dropping them. An export without them keeps its version.
/// Version 8 marks an export with decision workflows (a graph of format 2,
/// business states, an icon, or a disabled workflow; see
/// [`uses_decision_workflows`]): a release that reads at most 7 refuses it
/// instead of importing workflows it cannot run. An export without them
/// keeps its version. Revisions, drafts, paused runs and this computer's
/// command settings (the allow-list, *Allow running commands*) are never
/// exported.
/// Version 9 marks an export whose layouts have work session keys with
/// rules that name a state or an operation of 0.21 (`failed`, `expired`,
/// `completed`; `status`, `retry`, `acknowledge`; see
/// [`uses_workday_rules`]): a release that reads at most 8 refuses it
/// instead of failing on, or dropping, those rules. An export without them
/// keeps its version.
/// Version 10 marks an export with key effect profiles
/// ([`Payload::effect_profiles`]): the user's profiles that the exported
/// configuration uses (all of them in an export of everything). A release
/// that reads at most 9 refuses it instead of importing actions that name
/// profiles it does not have. An export without them keeps its version,
/// and built-in profiles are never exported.
pub const PAYLOAD_VERSION: u32 = 10;

/// The version of an export with 0.21 work session rules and no key effect
/// profiles.
pub const PAYLOAD_VERSION_WITH_WORKDAY_RULES: u32 = 9;

/// The version of an export with decision workflows and no 0.21 work
/// session rules.
pub const PAYLOAD_VERSION_WITH_DECISION_WORKFLOWS: u32 = 8;

/// The version of an export with project variables and no decision
/// workflows.
pub const PAYLOAD_VERSION_WITH_PROJECT_VARIABLES: u32 = 7;

/// The version of an export with scripts and no project variables.
pub const PAYLOAD_VERSION_WITH_SCRIPTS: u32 = 6;

/// The version of an export without scripts whose projects have
/// repositories.
pub const PAYLOAD_VERSION_WITH_REPOSITORIES: u32 = 5;

/// The version of an export without repositories whose layouts have key
/// labels.
pub const PAYLOAD_VERSION_WITH_LABELS: u32 = 4;

/// The version of an export without key labels whose
/// [`Payload::library`] is not empty.
pub const PAYLOAD_VERSION_WITH_LIBRARY: u32 = 3;

/// The version of an export without key labels whose
/// [`Payload::library`] is empty.
pub const PAYLOAD_VERSION_WITHOUT_LIBRARY: u32 = 2;

/// Whether a workflow of `profiles` needs payload version 8: a graph of
/// format 2 or newer (decision nodes), business states, an icon, or a
/// disabled workflow.
pub fn uses_decision_workflows(profiles: &[Profile]) -> bool {
    profiles
        .iter()
        .flat_map(|profile| &profile.workflows)
        .any(|workflow| {
            has_decision_graph(workflow) || workflow.icon.is_some() || !workflow.enabled
        })
}

/// Whether `workflow` runs decision nodes (a graph that needs format 2 or
/// newer) or has business states.
pub fn has_decision_graph(workflow: &deckpilot_core::Workflow) -> bool {
    workflow.graph.as_ref().is_some_and(|graph| {
        graph.version.max(graph.required_version()) >= deckpilot_core::graph::GRAPH_VERSION
    }) || workflow.states.is_some()
}

/// Whether a layout of `profiles` or of the library has a work session key
/// whose rules name a state or an operation of 0.21 (payload version 9).
pub fn uses_workday_rules(profiles: &[Profile], library: &LibraryExport) -> bool {
    profiles
        .iter()
        .flat_map(|profile| &profile.layouts)
        .chain(&library.layouts)
        .flat_map(|layout| {
            layout
                .pages
                .iter()
                .flat_map(|page| &page.bindings)
                .chain(layout.recovered_bindings())
        })
        .any(|binding| match &binding.target {
            deckpilot_core::BindingTarget::Stateful(stateful) => stateful.uses_workday_rules(),
            _ => false,
        })
}

/// The version an export is written as: the oldest that holds it.
pub fn payload_version(
    profiles: &[Profile],
    library: &LibraryExport,
    scripts: &[ExportedScript],
    project_variables: &[ProjectVariableDefinition],
    effect_profiles: &[EffectProfile],
) -> u32 {
    let labelled = |layouts: &[deckpilot_core::DeviceLayout]| {
        layouts.iter().any(|layout| {
            layout
                .pages
                .iter()
                .flat_map(|page| &page.bindings)
                .chain(layout.recovered_bindings())
                .any(|binding| {
                    binding
                        .appearance
                        .as_ref()
                        .is_some_and(|look| !look.labels.is_empty())
                })
        })
    };
    let with_repositories = profiles
        .iter()
        .flat_map(|profile| &profile.projects)
        .any(|project| !project.repositories.is_empty() || project.default_repository.is_some());
    let with_project_variables = !project_variables.is_empty()
        || profiles
            .iter()
            .flat_map(|profile| &profile.projects)
            .any(|project| !project.variables.is_empty());
    if !effect_profiles.is_empty() {
        PAYLOAD_VERSION
    } else if uses_workday_rules(profiles, library) {
        PAYLOAD_VERSION_WITH_WORKDAY_RULES
    } else if uses_decision_workflows(profiles) {
        PAYLOAD_VERSION_WITH_DECISION_WORKFLOWS
    } else if with_project_variables {
        PAYLOAD_VERSION_WITH_PROJECT_VARIABLES
    } else if !scripts.is_empty() {
        PAYLOAD_VERSION_WITH_SCRIPTS
    } else if with_repositories {
        PAYLOAD_VERSION_WITH_REPOSITORIES
    } else if profiles.iter().any(|profile| labelled(&profile.layouts))
        || labelled(&library.layouts)
    {
        PAYLOAD_VERSION_WITH_LABELS
    } else if library.is_empty() {
        PAYLOAD_VERSION_WITHOUT_LIBRARY
    } else {
        PAYLOAD_VERSION_WITH_LIBRARY
    }
}

/// Portable settings of one module, in the module's own export format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleExport {
    /// The module's [`Portability::version`](deckpilot_core::Portability).
    pub version: u32,
    pub enabled: bool,
    #[serde(default)]
    pub settings: ActionParameters,
}

/// Application settings that mean the same on every computer. Settings of
/// this computer (resource bindings, security policy, brightness) and
/// runtime state (time of the last update check, confirmations) are never
/// exported: importing a security policy could silently weaken another
/// computer's protection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<UpdateSettings>,
}

impl AppSettings {
    pub fn is_empty(&self) -> bool {
        self.updates.is_none()
    }
}

/// How updates are checked for and applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettings {
    pub mode: UpdateMode,
    pub automatic_checks: bool,
    pub check_interval_hours: u32,
}

/// Everything an export carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Payload {
    pub version: u32,
    /// Seconds since the Unix epoch.
    pub exported_at: i64,
    pub app_version: String,
    pub profiles: Vec<Profile>,
    /// Keyed by module id. Kept as text so that modules this build does not
    /// know are reported instead of failing the whole import.
    #[serde(default)]
    pub modules: BTreeMap<String, ModuleExport>,
    /// Logical resources the profiles use, with their kind where known.
    /// Machine-specific values are never exported.
    #[serde(default)]
    pub resources: BTreeMap<ResourceKey, Option<ResourceKind>>,
    /// Portable application settings; absent in exports of earlier builds.
    #[serde(default)]
    pub settings: AppSettings,
    /// Shared variables; absent in exports of earlier builds.
    #[serde(default, skip_serializing_if = "VariablesExport::is_empty")]
    pub variables: VariablesExport,
    /// Layouts no exported profile uses (an export of everything), with
    /// the actions and icons they use. Each profile carries the layouts it
    /// uses, in its order, with its default per model (`activeLayouts`);
    /// a layout two exported profiles use is in both with the same id and
    /// is shared again when both are imported. Payload version 3.
    #[serde(default, skip_serializing_if = "LibraryExport::is_empty")]
    pub library: LibraryExport,
    /// The scripts of the exported profiles: name, source and settings
    /// only. Whether a script is trusted, and its grants, never leave the
    /// computer; an imported script arrives untrusted, with no grants, and
    /// never runs until the user reviews it. Payload version 6.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<ExportedScript>,
    /// The project variables' definitions (database-wide), without
    /// machine-local defaults (`argv`): absent when only the built-in
    /// `environment` exists, as a new installation has it. Each project's
    /// own values travel with the project (`Project::variables`), without
    /// `argv` values. Payload version 7.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_variables: Vec<ProjectVariableDefinition>,
    /// The user's key effect profiles the exported configuration uses (an
    /// action's `keyFeedback`, a workflow's Set Key Effect); every one of
    /// them in an export of everything. Built-in profiles are never
    /// exported. An import adds those whose id no profile here has; a local
    /// one with the same id is kept. Payload version 10.
    #[serde(
        default,
        rename = "keyEffectProfiles",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub effect_profiles: Vec<EffectProfile>,
}

/// The custom key effect profiles `profiles` and `library` name, among
/// `known` (every custom profile's id): a reference is the id as a whole
/// JSON string anywhere in their configuration (an action's parameter, a
/// workflow node's), as an id is a UUID.
pub fn referenced_effect_profiles(
    profiles: &[Profile],
    library: &LibraryExport,
    known: &[EffectProfileId],
) -> Result<Vec<EffectProfileId>, PortabilityError> {
    let mut texts = Vec::new();
    for profile in profiles {
        texts.push(serde_json::to_string(profile)?);
    }
    texts.push(serde_json::to_string(library)?);
    let mut found = Vec::new();
    for id in known.iter().filter(|id| !id.is_builtin()) {
        let quoted = serde_json::to_string(id.as_str())?;
        if texts.iter().any(|text| text.contains(&quoted)) {
            found.push(id.clone());
        }
    }
    Ok(found)
}

/// One script of an exported profile ([`Payload::scripts`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportedScript {
    pub profile: ProfileId,
    /// Strict: a script record has no place for trust or grants.
    pub script: deckpilot_core::script::Script,
}

/// Layouts of no profile in an export ([`Payload::library`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryExport {
    #[serde(default)]
    pub layouts: Vec<deckpilot_core::DeviceLayout>,
    #[serde(default)]
    pub actions: Vec<deckpilot_core::ActionInstance>,
    #[serde(default)]
    pub icons: Vec<deckpilot_core::Icon>,
}

impl LibraryExport {
    pub fn is_empty(&self) -> bool {
        self.layouts.is_empty() && self.actions.is_empty() && self.icons.is_empty()
    }
}

/// Shared variables in an export (decision D5): the user's definitions and
/// the values of the exported profiles and their projects; global values
/// only together with the application settings. Values of sensitive
/// variables — and their defaults — are never exported. A `secretRef`
/// value is a credential name; the credential itself is never exported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariablesExport {
    #[serde(default)]
    pub definitions: Vec<VariableDefinition>,
    #[serde(default)]
    pub values: Vec<ExportedValue>,
}

impl VariablesExport {
    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty() && self.values.is_empty()
    }
}

/// One exported value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedValue {
    pub key: VariableKey,
    pub scope: ScopeKey,
    pub value: VariableValue,
}

/// The shared variables to export with `profiles`.
fn export_variables(
    store: &SqliteStore,
    profiles: &[Profile],
    global_values: bool,
) -> Result<VariablesExport, PortabilityError> {
    let stored = store.shared_variables()?;
    // Values are exported only for variables this build can read and that
    // are not sensitive; module variables travel as values only (the
    // module declares the definition on the other computer).
    let exportable: BTreeSet<VariableKey> = stored
        .iter()
        .filter(|s| !s.definition.sensitive)
        .map(|s| s.definition.key.clone())
        .collect();
    let definitions = stored
        .into_iter()
        .filter(|s| s.definition.module.is_none())
        .map(|s| {
            let mut definition = s.definition;
            if definition.sensitive {
                definition.default = None;
            }
            definition
        })
        .collect();
    let mut values = Vec::new();
    let mut add = |stored: Vec<deckpilot_storage::StoredValue>| {
        values.extend(
            stored
                .into_iter()
                .filter(|v| exportable.contains(&v.key))
                .map(|v| ExportedValue {
                    key: v.key,
                    scope: v.scope,
                    value: v.value,
                }),
        );
    };
    if global_values {
        add(store.global_variable_values()?);
    }
    for profile in profiles {
        add(store.profile_variable_values(profile.id)?);
    }
    Ok(VariablesExport {
        definitions,
        values,
    })
}

/// The projects of `profile` as an export carries them: a project whose
/// only repository is the one its `repository` role stands for (and is its
/// default) leaves it out, since the importer derives the same one again;
/// remotes leave out `connectionId`, IDE settings their `executable` and
/// `args`, repositories their commands, and projects their `argv` values
/// of project variables, which are machine-local
/// ([`deckpilot_core::Project::make_portable`]; an import drops them
/// too). Paths are never in a project (they are machine bindings); a
/// working directory is relative to one, so it travels, as does an IDE's
/// kind.
pub fn portable_projects(profile: &mut Profile) {
    // Database-wide, exported once ([`Payload::project_variables`]).
    profile.project_variables.clear();
    for project in &mut profile.projects {
        let derived = project.derived_repository();
        if derived.is_some_and(|derived| {
            project.repositories == [derived.clone()]
                && project.default_repository == Some(derived.id)
        }) {
            project.repositories.clear();
            project.default_repository = None;
        }
        project.make_portable();
    }
}

/// The project variables' definitions as an export carries them
/// ([`Payload::project_variables`]): none when only the untouched built-in
/// one exists.
fn export_project_variables(
    store: &SqliteStore,
) -> Result<Vec<ProjectVariableDefinition>, PortabilityError> {
    let mut definitions: Vec<ProjectVariableDefinition> = store
        .project_variable_definitions()?
        .iter()
        .map(ProjectVariableDefinition::portable)
        .collect();
    if definitions == [ProjectVariableDefinition::environment()] {
        definitions.clear();
    }
    Ok(definitions)
}

/// Resource keys of the repositories of `profile` (with the derived one).
fn repository_keys(profile: &Profile) -> BTreeSet<ResourceKey> {
    profile
        .projects
        .iter()
        .flat_map(|project| {
            project
                .effective_repositories()
                .iter()
                .map(|r| r.resource.clone())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Resource keys a profile refers to: project resources, the folders of
/// its repositories, and fixed resource parameters (including step
/// overrides).
pub fn resource_keys(profile: &Profile) -> BTreeSet<ResourceKey> {
    let mut keys: BTreeSet<ResourceKey> = profile
        .projects
        .iter()
        .flat_map(|project| project.resources.values().cloned())
        .collect();
    keys.extend(repository_keys(profile));
    let fixed = |parameters: &ActionParameters| -> Vec<ResourceKey> {
        parameters
            .iter()
            .filter_map(|(_, value)| match value {
                ParameterValue::Resource(ResourceRef::Fixed { key }) => Some(key.clone()),
                _ => None,
            })
            .collect()
    };
    for action in &profile.actions {
        keys.extend(fixed(&action.parameters));
    }
    for step in profile.workflows.iter().flat_map(|w| &w.steps) {
        keys.extend(fixed(&step.overrides));
    }
    keys
}

/// Collects the portable configuration. `profiles`: the profiles to export,
/// all when `None`. `include_modules`: export module settings.
/// What an export contains besides the selected profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportOptions {
    pub module_settings: bool,
    pub app_settings: bool,
}

/// The portable application settings stored in `store`.
pub fn app_settings(store: &SqliteStore) -> Result<AppSettings, PortabilityError> {
    let updates = store
        .setting(PREFERENCES_SETTING)?
        .and_then(|text| serde_json::from_str::<UpdatePreferences>(&text).ok())
        .map(|preferences| {
            let preferences = preferences.sanitized();
            UpdateSettings {
                mode: preferences.mode,
                automatic_checks: preferences.automatic_checks,
                check_interval_hours: preferences.check_interval_hours,
            }
        });
    Ok(AppSettings { updates })
}

pub fn export(
    store: &SqliteStore,
    modules: &ModuleRegistry,
    profiles: Option<&[ProfileId]>,
    options: ExportOptions,
    exported_at: i64,
    app_version: &str,
) -> Result<Payload, PortabilityError> {
    let include_modules = options.module_settings;
    let mut selected = Vec::new();
    for summary in store.list_profiles()? {
        if profiles.is_some_and(|wanted| !wanted.contains(&summary.id)) {
            continue;
        }
        if let Some(mut profile) = store.load_profile(summary.id)? {
            portable_projects(&mut profile);
            crate::workflow_file::strip_for_export(&mut profile.workflows);
            selected.push(profile);
        }
    }
    if let Some(wanted) = profiles
        && wanted.len() != selected.len()
    {
        return Err(PortabilityError::Invalid(
            "a selected profile does not exist".into(),
        ));
    }
    let machine = store.load_machine_config()?;
    let mut resources = BTreeMap::new();
    let folders: BTreeSet<ResourceKey> = selected.iter().flat_map(repository_keys).collect();
    for key in selected.iter().flat_map(resource_keys) {
        // A repository's resource is a folder, also where it is not bound.
        let kind = machine
            .as_ref()
            .and_then(|machine| machine.binding(&key))
            .map(|binding| binding.kind)
            .or_else(|| folders.contains(&key).then_some(ResourceKind::Directory));
        resources.insert(key, kind);
    }
    let mut exported_modules = BTreeMap::new();
    if include_modules {
        for info in modules.modules() {
            if let Some((version, enabled, settings)) = modules.export_settings(&info.manifest.id) {
                exported_modules.insert(
                    info.manifest.id.to_string(),
                    ModuleExport {
                        version,
                        enabled,
                        settings,
                    },
                );
            }
        }
    }
    let variables = export_variables(store, &selected, options.app_settings)?;
    let project_variables = export_project_variables(store)?;
    // Everything is exported: also the layouts no profile uses.
    let mut library = LibraryExport::default();
    if profiles.is_none() {
        for stored in store.shared_layouts()? {
            if !stored.profiles.is_empty() {
                continue;
            }
            let (actions, icons) = store.layout_library(&stored.layout)?;
            for action in actions {
                if !library.actions.iter().any(|a| a.id == action.id) {
                    library.actions.push(action);
                }
            }
            for icon in icons {
                if !library.icons.iter().any(|i| i.id == icon.id) {
                    library.icons.push(icon);
                }
            }
            library.layouts.push(stored.layout);
        }
    }
    let scripts = export_scripts(store, &selected)?;
    let effect_profiles = export_effect_profiles(store, profiles.is_none(), &selected, &library)?;
    Ok(Payload {
        variables,
        version: payload_version(
            &selected,
            &library,
            &scripts,
            &project_variables,
            &effect_profiles,
        ),
        effect_profiles,
        project_variables,
        scripts,
        library,
        exported_at,
        app_version: app_version.into(),
        profiles: selected,
        modules: exported_modules,
        resources,
        settings: if options.app_settings {
            app_settings(store)?
        } else {
            AppSettings::default()
        },
    })
}

/// The scripts of `profiles` as they are, without their trust or grants
/// (machine-local, `script_trust`), which this never reads.
fn export_scripts(
    store: &SqliteStore,
    profiles: &[Profile],
) -> Result<Vec<ExportedScript>, PortabilityError> {
    let mut scripts = Vec::new();
    for profile in profiles {
        for stored in store.scripts(profile.id)? {
            scripts.push(ExportedScript {
                profile: profile.id,
                script: deckpilot_core::script::Script {
                    revision: 1,
                    ..stored.script
                },
            });
        }
    }
    Ok(scripts)
}

/// The user's effect profiles the exported configuration uses; all of them
/// in an export of everything. Built-in ones are never exported.
fn export_effect_profiles(
    store: &SqliteStore,
    everything: bool,
    profiles: &[Profile],
    library: &LibraryExport,
) -> Result<Vec<EffectProfile>, PortabilityError> {
    let custom_ids = store.effect_profile_ids()?;
    let ids = if everything {
        custom_ids
    } else {
        referenced_effect_profiles(profiles, library, &custom_ids)?
    };
    Ok(store.effect_profiles_with_ids(&ids)?)
}

/// Encrypts a payload into archive bytes.
pub fn seal(
    payload: &Payload,
    password: &Password,
    kdf: KdfParams,
) -> Result<Vec<u8>, PortabilityError> {
    let plaintext = zeroize::Zeroizing::new(serde_json::to_vec(payload)?);
    archive::seal(
        &plaintext,
        password,
        kdf,
        payload.exported_at,
        &payload.app_version,
    )
}

/// Decrypts archive bytes and parses the payload.
pub fn open(bytes: &[u8], password: &Password) -> Result<Payload, PortabilityError> {
    let (_, plaintext) = archive::open(bytes, password)?;
    let payload: Payload = serde_json::from_slice(&plaintext)?;
    if payload.version == 0 || payload.version > PAYLOAD_VERSION {
        return Err(PortabilityError::UnsupportedVersion(payload.version));
    }
    Ok(payload)
}
