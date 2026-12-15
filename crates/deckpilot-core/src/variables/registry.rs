//! The unified variable registry: every read-only variable DeckPilot
//! provides, who owns it and how it is resolved (see `docs/variables.md`).
//!
//! Three kinds of owners exist:
//!
//! - **Core** owns the genuine system variables: `system.profile.…`,
//!   `system.device.current.id`, `system.platform` and `workflow.…`. They
//!   are registered by [`VariableRegistry::new`].
//! - **Modules** declare their variables in their manifest
//!   ([`crate::ModuleManifest::variables`]) and resolve them with a
//!   [`VariableSource`]. A module may only declare inside its own namespace
//!   ([`module_namespace`]): `projects.current.id` belongs to the `projects`
//!   module, `workSession.state` to `work-session`. Registration and
//!   unregistration follow the module's lifecycle in
//!   [`crate::ModuleRegistry`].
//! - **Users** own the shared variables (`shared.<key>`), which live in the
//!   configuration database and are not part of this registry.
//!
//! Older ids stay readable through explicit aliases ([`ALIASES`]): for
//! example `system.project.current.id` resolves as `projects.current.id`.
//! Stored references are never rewritten; the picker inserts canonical ids.
//!
//! The registry never stores a value. Every resolution asks the owner's
//! source again, so a module value can never be cached or persisted as a
//! user value.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use deckpilot_device::{DeviceDescriptor, DeviceId, ModelCatalog};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::catalog::{CatalogEntry, ReferenceAvailability, VariableGroup};
use super::resolution::{
    MissingReason, ProjectSource, Resolution, ResolutionContext, ResolutionPhase,
};
use super::{SystemVariable, VariableRef, VariableType, valid_segment};
use crate::work_session::WorkSessionSnapshot;
use crate::{MachineConfig, ModuleId, Os, Profile, Project};

/// Roots of the reference grammar that no module can use as its namespace:
/// node outputs, shared variables, the two namespaces of the core and the
/// root of every plugin's namespace ([`PLUGIN_ROOT`]).
pub const RESERVED_ROOTS: &[&str] = &["steps", "shared", "system", "workflow", PLUGIN_ROOT];
/// The root of plugin variables, `plugins.<publisherCamel>.<nameCamel>.<path>`
/// (`docs/marketplace/architecture.md` §2.3 item 3). Unlike
/// [`MODULE_NAMESPACES`] it is not a list: a reference under it parses
/// whenever it names a valid plugin id and a path of 1 to 3 segments,
/// whether or not the plugin is installed on this computer.
pub const PLUGIN_ROOT: &str = "plugins";
/// Segments of a plugin's namespace (`plugins.<publisher>.<name>`).
const PLUGIN_NAMESPACE_SEGMENTS: usize = 3;
/// The namespaces the core owns.
pub const CORE_NAMESPACES: &[&str] = &["system", "workflow"];
/// The namespaces of the modules that declare variables: the only roots a
/// module variable reference may have. Any other root is not a reference,
/// exactly as before the registry (`{{ env.home }}` stays invalid). A
/// module that declares variables adds its namespace here; the built-in
/// modules are checked against this list by `deckpilot-modules`.
pub const MODULE_NAMESPACES: &[&str] = &["projects", "workSession"];
/// Most segments of a declared [`VariableId`].
pub const MAX_ID_SEGMENTS: usize = 6;
/// Most segments of a reference to a module variable: a declared id and a
/// member path of a structured variable ([`super::MAX_MEMBER_SEGMENTS`]),
/// `plugins.deckpilot.projects.current.repositories.cms.remote.url`.
pub const MAX_REFERENCE_SEGMENTS: usize = MAX_ID_SEGMENTS + super::shape::MAX_MEMBER_SEGMENTS;

/// The canonical id of a registered variable, as written in a reference
/// without braces: `projects.current.id`, `system.platform`. The first
/// segment is its owner's namespace.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct VariableId(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error(
    "`{0}` is not a variable id: use namespace.name with letters, digits and `_`, \
     each part starting with a lowercase letter"
)]
pub struct InvalidVariableId(pub String);

impl VariableId {
    pub fn new(id: impl Into<String>) -> Result<Self, InvalidVariableId> {
        Self::with_max(id.into(), MAX_ID_SEGMENTS)
    }

    /// The id part of a reference as written: a declared id, or a declared
    /// id of a structured variable followed by a member path, up to
    /// [`MAX_REFERENCE_SEGMENTS`] segments. Which part is the id is decided
    /// by the registry ([`VariableRegistry::split_member`]), never by the
    /// text.
    pub fn reference(text: impl Into<String>) -> Result<Self, InvalidVariableId> {
        Self::with_max(text.into(), MAX_REFERENCE_SEGMENTS)
    }

    fn with_max(id: String, max: usize) -> Result<Self, InvalidVariableId> {
        let segments: Vec<&str> = id.split('.').collect();
        if !(2..=max).contains(&segments.len())
            || !segments.iter().all(|segment| valid_segment(segment))
        {
            return Err(InvalidVariableId(id));
        }
        Ok(Self(id))
    }

    /// The first `count` segments, if the id has more than that and they
    /// make a declared id.
    fn prefix(&self, count: usize) -> Option<(Self, &str)> {
        let (end, _) = self.0.match_indices('.').nth(count.checked_sub(1)?)?;
        Some((Self::new(&self.0[..end]).ok()?, &self.0[end + 1..]))
    }

    fn segments(&self) -> usize {
        self.0.split('.').count()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first segment: the root of the owner's namespace (`plugins` for
    /// every plugin variable; see [`VariableId::owner_namespace`]).
    pub fn namespace(&self) -> &str {
        self.0.split('.').next().unwrap_or_default()
    }

    /// The owner's whole namespace: the first segment, or for an id under
    /// [`PLUGIN_ROOT`] the first three (`plugins.acme.helloWeather`).
    pub fn owner_namespace(&self) -> &str {
        if self.namespace() != PLUGIN_ROOT {
            return self.namespace();
        }
        match self.0.match_indices('.').nth(PLUGIN_NAMESPACE_SEGMENTS - 1) {
            Some((end, _)) => &self.0[..end],
            None => &self.0,
        }
    }

    /// The plugin that owns this id, installed or not
    /// (`plugins.acme.githubPrs.open` → `acme.github-prs`). `None` for ids
    /// outside [`PLUGIN_ROOT`], and for ids under it that name no valid
    /// plugin id or no variable.
    pub fn plugin_owner(&self) -> Option<ModuleId> {
        let mut segments = self.0.split('.');
        if segments.next() != Some(PLUGIN_ROOT) {
            return None;
        }
        let publisher = kebab_case(segments.next()?)?;
        let name = kebab_case(segments.next()?)?;
        // At least one segment of the variable itself.
        segments.next()?;
        ModuleId::new(format!("{publisher}.{name}"))
            .ok()
            .filter(ModuleId::is_plugin)
    }

    /// Everything after the namespace, e.g. `current.id`.
    pub fn name(&self) -> &str {
        self.0.split_once('.').map_or("", |(_, name)| name)
    }

    /// Whether the id is in a namespace of the core.
    pub fn is_core(&self) -> bool {
        CORE_NAMESPACES.contains(&self.namespace())
    }

    /// The id of a variable in `namespace`.
    ///
    /// # Panics
    ///
    /// If the result is not a valid id: a mistake in a constant.
    pub fn of(namespace: &str, name: &str) -> Self {
        Self::new(format!("{namespace}.{name}")).expect("a valid variable id")
    }
}

impl TryFrom<String> for VariableId {
    type Error = InvalidVariableId;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<VariableId> for String {
    fn from(value: VariableId) -> Self {
        value.0
    }
}

impl fmt::Display for VariableId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The namespace of a module's variables: its id in lower camel case, so
/// that it is a valid reference segment (`work-session` → `workSession`).
/// A plugin's is under [`PLUGIN_ROOT`], with its publisher and name each
/// in lower camel case (`acme.github-prs` → `plugins.acme.githubPrs`).
pub fn module_namespace(module: &ModuleId) -> String {
    if module.is_plugin() {
        return format!("{PLUGIN_ROOT}.{}", lower_camel(module.as_str()));
    }
    lower_camel(module.as_str())
}

/// The inverse of [`lower_camel`] for one segment of a plugin namespace
/// (`githubPrs` → `github-prs`); `None` for anything but ASCII letters and
/// digits starting with a lowercase letter. The plugin id grammar decides
/// the rest.
fn kebab_case(segment: &str) -> Option<String> {
    if !segment.starts_with(|c: char| c.is_ascii_lowercase())
        || !segment.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return None;
    }
    let mut text = String::with_capacity(segment.len() + 4);
    for c in segment.chars() {
        if c.is_ascii_uppercase() {
            text.push('-');
            text.push(c.to_ascii_lowercase());
        } else {
            text.push(c);
        }
    }
    Some(text)
}

/// `work-session` → `workSession`; dots are kept.
fn lower_camel(text: &str) -> String {
    let mut namespace = String::with_capacity(text.len());
    let mut upper = false;
    for c in text.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            namespace.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            namespace.push(c);
        }
    }
    namespace
}

/// Who owns a variable, and so who may declare, change or remove it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum VariableOwner {
    /// DeckPilot itself: genuine system variables.
    Core,
    /// A feature module, inside its own namespace.
    Module { module: ModuleId },
    /// The user: shared variables.
    User,
}

impl VariableOwner {
    pub fn module(&self) -> Option<&ModuleId> {
        match self {
            Self::Module { module } => Some(module),
            Self::Core | Self::User => None,
        }
    }
}

/// What the value of a declared variable depends on: the scope the
/// variables page filters by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeclaredScope {
    /// This computer, the same everywhere (`system.platform`).
    Machine,
    /// The profile in the context.
    Profile,
    /// The project in the context.
    Project,
    /// The device whose control started the action.
    Device,
    /// The running workflow.
    Workflow,
    /// One run.
    Execution,
    /// The active work session.
    WorkSession,
}

impl DeclaredScope {
    pub fn name(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Profile => "profile",
            Self::Project => "project",
            Self::Device => "device",
            Self::Workflow => "workflow",
            Self::Execution => "execution",
            Self::WorkSession => "workSession",
        }
    }
}

/// What must be in the context for a declared variable to have a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Requirement {
    /// A project (the active one, or the run's).
    Project,
    /// The device whose control started the action.
    Device,
    /// A workflow.
    Workflow,
    /// A running workflow: no value in previews.
    Execution,
    /// An active work session.
    WorkSession,
}

/// A read-only variable a module or the core declares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariableDeclaration {
    /// Canonical id, inside the owner's namespace.
    pub id: VariableId,
    /// Short name shown in the catalog and the picker.
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub value_type: VariableType,
    pub scope: DeclaredScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Requirement>,
    /// The value is never shown: previews, logs, history and exports see it
    /// redacted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    /// Core and module variables are always read-only; a declaration that
    /// says otherwise is refused.
    #[serde(default = "read_only")]
    pub read_only: bool,
    /// The value is an identifier (a project's id, say), not text for
    /// people: it is never shown on a key ([`super::display_safe`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub identifier: bool,
}

fn read_only() -> bool {
    true
}

impl VariableDeclaration {
    /// A read-only, non-sensitive declaration.
    ///
    /// # Panics
    ///
    /// If `id` is not a valid id: a mistake in a constant.
    pub fn new(id: &str, name: &str, value_type: VariableType, scope: DeclaredScope) -> Self {
        Self {
            id: VariableId::new(id).expect("a valid variable id"),
            name: name.to_owned(),
            description: String::new(),
            value_type,
            scope,
            requires: Vec::new(),
            sensitive: false,
            read_only: true,
            identifier: false,
        }
    }

    #[must_use]
    pub fn describe(mut self, description: &str) -> Self {
        description.clone_into(&mut self.description);
        self
    }

    #[must_use]
    pub fn requires(mut self, requirement: Requirement) -> Self {
        if !self.requires.contains(&requirement) {
            self.requires.push(requirement);
        }
        self
    }
}

/// Deprecation metadata of an alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deprecation {
    /// The id to use instead.
    pub canonical: VariableId,
    /// The version in which the alias was deprecated.
    pub since: String,
}

/// An older id that keeps resolving as a canonical one. Stored references
/// with the old spelling are read, shown and saved as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VariableAlias {
    pub alias: SystemVariable,
    /// The canonical id.
    pub canonical: &'static str,
    /// The module that owns the canonical id.
    pub owner: &'static str,
    /// Version in which the alias was deprecated.
    pub since: &'static str,
}

/// Every alias. Project and work session values used to be core system
/// variables; they belong to the `projects` and `work-session` modules.
pub const ALIASES: [VariableAlias; 9] = {
    const fn alias(
        alias: SystemVariable,
        canonical: &'static str,
        owner: &'static str,
    ) -> VariableAlias {
        VariableAlias {
            alias,
            canonical,
            owner,
            since: "0.6.0",
        }
    }
    use SystemVariable as S;
    [
        alias(S::ProjectCurrentId, "projects.current.id", "projects"),
        alias(S::ProjectCurrentKey, "projects.current.key", "projects"),
        alias(S::ProjectCurrentName, "projects.current.name", "projects"),
        alias(S::WorkSessionId, "workSession.id", "work-session"),
        alias(S::WorkSessionState, "workSession.state", "work-session"),
        alias(
            S::WorkSessionStartedAt,
            "workSession.startedAt",
            "work-session",
        ),
        alias(
            S::WorkSessionElapsedSeconds,
            "workSession.elapsedSeconds",
            "work-session",
        ),
        alias(
            S::WorkSessionProjectId,
            "workSession.projectId",
            "work-session",
        ),
        alias(
            S::WorkSessionCanFinish,
            "workSession.canFinish",
            "work-session",
        ),
    ]
};

/// A module variable that moved to a first-party plugin with its module
/// (`docs/marketplace/module-migration.md` §5.4; the extraction of
/// 2026-11-20, WP-C2): the legacy id keeps parsing (its namespace stays in
/// [`MODULE_NAMESPACES`]) and resolving. While the legacy module provides
/// it, it is the module's; otherwise, when the plugin declares it, it
/// resolves as the plugin's `canonical` (unavailable with the plugin while
/// the plugin cannot run), and with neither it is unavailable as before.
/// Stored references are never rewritten. The core aliases
/// of [`ALIASES`] chain to these: `system.project.current.id` is
/// `projects.current.id`, which is the plugin's once the module is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleVariableAlias {
    /// The stored id, `projects.current.id`.
    pub legacy: &'static str,
    /// The plugin's id, `plugins.deckpilot.projects.current.id`.
    pub canonical: &'static str,
    /// The legacy owner, `projects`.
    pub module: &'static str,
    /// The plugin, `deckpilot.projects`.
    pub plugin: &'static str,
    /// The app version that added the alias.
    pub since: &'static str,
    /// The legacy module declared it, and it moved with the extraction;
    /// `false` for a short spelling no module ever had
    /// (`projects.current.repositories`, plugin API 1.12).
    pub moved: bool,
}

/// Every module variable alias: the `projects` module's
/// `projects.current.{id,key,name}`, which `deckpilot.projects` declares
/// as host-published variables (X7), and the short spellings of its
/// repositories (plugin API 1.12, `projects.current.repositories` and
/// `projects.current.repository`), which no module ever had.
pub const MODULE_VARIABLE_ALIASES: [ModuleVariableAlias; 5] = {
    const fn projects(legacy: &'static str, canonical: &'static str) -> ModuleVariableAlias {
        ModuleVariableAlias {
            legacy,
            canonical,
            module: "projects",
            plugin: "deckpilot.projects",
            since: "0.10.0",
            moved: true,
        }
    }
    const fn repositories(legacy: &'static str, canonical: &'static str) -> ModuleVariableAlias {
        ModuleVariableAlias {
            since: "0.16.0",
            moved: false,
            ..projects(legacy, canonical)
        }
    }
    [
        projects(
            "projects.current.id",
            "plugins.deckpilot.projects.current.id",
        ),
        projects(
            "projects.current.key",
            "plugins.deckpilot.projects.current.key",
        ),
        projects(
            "projects.current.name",
            "plugins.deckpilot.projects.current.name",
        ),
        repositories(
            "projects.current.repositories",
            "plugins.deckpilot.projects.current.repositories",
        ),
        repositories(
            "projects.current.repository",
            "plugins.deckpilot.projects.current.repository",
        ),
    ]
};

/// The module variable alias of `id`, if it has one.
pub fn module_variable_alias(id: &VariableId) -> Option<&'static ModuleVariableAlias> {
    MODULE_VARIABLE_ALIASES
        .iter()
        .find(|alias| alias.legacy == id.as_str())
}

impl SystemVariable {
    /// The alias entry of a deprecated id, `None` for a core variable.
    pub fn alias(self) -> Option<&'static VariableAlias> {
        ALIASES.iter().find(|alias| alias.alias == self)
    }

    /// The canonical id this resolves as: its own path for a core variable,
    /// the module-owned id for an alias.
    ///
    /// # Panics
    ///
    /// Never: every path and alias target is a valid id (tested).
    pub fn canonical(self) -> VariableId {
        VariableId::new(self.alias().map_or(self.path(), |alias| alias.canonical))
            .expect("built-in ids are valid")
    }

    /// Deprecation metadata, for an alias.
    pub fn deprecation(self) -> Option<Deprecation> {
        self.alias().map(|alias| Deprecation {
            canonical: self.canonical(),
            since: alias.since.to_owned(),
        })
    }
}

/// Values that change while the agent runs and are not part of the
/// resolution context. The agent supplies them; everything else uses
/// [`NoLiveState`].
pub trait LiveState: Send + Sync {
    /// The work session now, if the agent has one.
    fn work_session(&self) -> Option<WorkSessionSnapshot> {
        None
    }

    /// The generic descriptor of `device`, if it is known.
    fn device(&self, _device: &DeviceId) -> Option<DeviceDescriptor> {
        None
    }

    /// Wall clock, milliseconds since the Unix epoch.
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    }
}

/// No live state: no work session.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoLiveState;

impl LiveState for NoLiveState {}

/// The core's live state: devices described by the model catalog
/// (`ModelCatalog::describe`, without a driver), and no work session. The
/// agent's live state adds the driver (`Agent::device_descriptor`) and the
/// session.
impl LiveState for ModelCatalog {
    fn device(&self, device: &DeviceId) -> Option<DeviceDescriptor> {
        self.describe(device, None)
    }
}

/// The device in the context, as variables see it.
///
/// This is the device slot of the resolver, kept small and generic on
/// purpose. It is implemented by the generic [`DeviceDescriptor`] (vendor,
/// model, display name, serial, capabilities, driver), which the live state
/// supplies ([`LiveState::device`]), and by the bare [`DeviceId`]
/// (`model#serial`) for a device nobody can describe.
pub trait ContextDevice: Send + Sync {
    /// Stable id, the value of `system.device.current.id`: `model#serial`.
    fn reference_id(&self) -> String;

    /// A name for people, if the device has one.
    fn display_name(&self) -> Option<String> {
        None
    }
}

impl ContextDevice for DeviceId {
    fn reference_id(&self) -> String {
        self.to_string()
    }
}

impl ContextDevice for DeviceDescriptor {
    fn reference_id(&self) -> String {
        self.device_id().to_string()
    }

    fn display_name(&self) -> Option<String> {
        Some(self.display_name.clone())
    }
}

/// Everything a variable is resolved from: the explicit context, the data
/// it names, and live state.
#[derive(Clone, Copy)]
pub struct VariableEnvironment<'a> {
    pub context: &'a ResolutionContext,
    /// The profile the context names.
    pub profile: &'a Profile,
    pub os: Os,
    pub live: &'a dyn LiveState,
    /// This computer's resource bindings, where the resolver has them
    /// (repository folders); `None` resolves every folder as unbound.
    pub machine: Option<&'a MachineConfig>,
    /// Whether whoever reads the value may see this computer's folder paths
    /// ([`super::Member::private_path`]): `false` for key titles and for
    /// the parameters of a plugin without `resources:paths`, which read
    /// `null` instead.
    pub private_paths: bool,
}

impl fmt::Debug for VariableEnvironment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VariableEnvironment")
            .field("context", self.context)
            .field("profile", &self.profile.id)
            .field("os", &self.os)
            .finish_non_exhaustive()
    }
}

impl<'a> VariableEnvironment<'a> {
    /// The project in the context. In a preview of a run's project it is
    /// unavailable until the run: the active project never stands in for
    /// it.
    pub fn project(&self) -> Result<&'a Project, Resolution> {
        let context = self.context;
        if context.phase == ResolutionPhase::Preview
            && context.project_source == ProjectSource::Execution
        {
            return Err(Resolution::UnavailableUntilRuntime);
        }
        let id = context
            .project
            .ok_or(Resolution::Missing(MissingReason::NoProject))?;
        self.profile
            .project(id)
            .ok_or(Resolution::Missing(MissingReason::OtherProfile))
    }

    /// The device in the context (the device slot, see
    /// [`ContextDevice`]): its descriptor from the live state, or its bare
    /// id when nobody can describe it.
    pub fn device(&self) -> Option<Box<dyn ContextDevice>> {
        let device = self.context.device.as_ref()?;
        Some(match self.live.device(device) {
            Some(descriptor) => Box::new(descriptor),
            None => Box::new(device.clone()),
        })
    }
}

/// Resolves the variables of one owner. Called for every resolution; never
/// cached by the registry.
pub trait VariableSource: Send + Sync {
    /// The value of `declaration` in `environment`. The registry checks the
    /// type and applies the declared sensitivity afterwards.
    fn resolve(
        &self,
        declaration: &VariableDeclaration,
        environment: &VariableEnvironment<'_>,
    ) -> Resolution;

    /// Whether this source provides project variables
    /// (`projects.current.<key>`, resolved by the core from the profile):
    /// `Some(true)` while it may read the project context, `Some(false)`
    /// while it may not (they have no value), `None` when it never does.
    /// Only the Projects plugin's source says so.
    fn project_variables(&self) -> Option<bool> {
        None
    }

    /// The value of the structured variable `declaration` for a read of
    /// its `member` (`cms.name`): the registry reads the member from it.
    /// A source may build only what that member needs (the one repository,
    /// and no folder check unless `exists` is read), since a key's title
    /// resolves on every redraw. The whole value by default.
    fn resolve_member(
        &self,
        declaration: &VariableDeclaration,
        member: &super::MemberPath,
        environment: &VariableEnvironment<'_>,
    ) -> Resolution {
        let _ = member;
        self.resolve(declaration, environment)
    }
}

/// Why a declaration was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VariableRegistryError {
    #[error("variable `{id}` is outside the namespace `{namespace}` of module `{module}`")]
    Namespace {
        module: ModuleId,
        namespace: String,
        id: VariableId,
    },
    #[error("module `{module}` cannot declare variables: `{namespace}` is reserved")]
    ReservedNamespace { module: ModuleId, namespace: String },
    #[error(
        "the variable namespace `{namespace}` of module `{module}` is already owned by `{owner}`"
    )]
    NamespaceTaken {
        module: ModuleId,
        namespace: String,
        owner: ModuleId,
    },
    #[error("variable `{0}` is declared more than once")]
    Duplicate(VariableId),
    #[error("variable `{0}` must be read-only")]
    Writable(VariableId),
    #[error("module `{0}` declares variables but no source resolves them")]
    NoSource(ModuleId),
}

#[derive(Clone)]
struct Registered {
    declaration: VariableDeclaration,
    owner: VariableOwner,
}

#[derive(Clone)]
struct ModuleEntry {
    namespace: String,
    source: Arc<dyn VariableSource>,
    /// `None` while the module can run; else why not (shown to users).
    unavailable: Option<String>,
}

/// One registered variable, as listed.
#[derive(Debug, Clone, Copy)]
pub struct RegisteredVariable<'a> {
    pub declaration: &'a VariableDeclaration,
    pub owner: &'a VariableOwner,
    /// Why its owner cannot provide it now, if it cannot.
    pub unavailable: Option<&'a str>,
}

/// The core's and the modules' variables, by canonical id.
#[derive(Clone)]
pub struct VariableRegistry {
    variables: BTreeMap<VariableId, Registered>,
    modules: BTreeMap<ModuleId, ModuleEntry>,
    core: Arc<dyn VariableSource>,
}

impl fmt::Debug for VariableRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VariableRegistry")
            .field("variables", &self.variables.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Default for VariableRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl VariableRegistry {
    /// A registry with the core's variables and no module.
    pub fn new() -> Self {
        let variables = core_declarations()
            .into_iter()
            .map(|declaration| {
                (
                    declaration.id.clone(),
                    Registered {
                        declaration,
                        owner: VariableOwner::Core,
                    },
                )
            })
            .collect();
        Self {
            variables,
            modules: BTreeMap::new(),
            core: Arc::new(CoreVariables),
        }
    }

    /// Registers the variables of `module`, all or none. A module may only
    /// declare inside [`module_namespace`] of its id; a namespace has one
    /// owner. Registering a module again replaces its declarations.
    pub fn register_module(
        &mut self,
        module: &ModuleId,
        declarations: &[VariableDeclaration],
        source: Option<Arc<dyn VariableSource>>,
    ) -> Result<(), VariableRegistryError> {
        let namespace = module_namespace(module);
        if declarations.is_empty() {
            self.unregister_module(module);
            return Ok(());
        }
        if RESERVED_ROOTS.contains(&namespace.as_str()) {
            return Err(VariableRegistryError::ReservedNamespace {
                module: module.clone(),
                namespace,
            });
        }
        if let Some((owner, _)) = self
            .modules
            .iter()
            .find(|(other, entry)| *other != module && entry.namespace == namespace)
        {
            return Err(VariableRegistryError::NamespaceTaken {
                module: module.clone(),
                namespace,
                owner: owner.clone(),
            });
        }
        let source = source.ok_or_else(|| VariableRegistryError::NoSource(module.clone()))?;
        let mut seen = std::collections::BTreeSet::new();
        for declaration in declarations {
            if declaration.id.owner_namespace() != namespace {
                return Err(VariableRegistryError::Namespace {
                    module: module.clone(),
                    namespace,
                    id: declaration.id.clone(),
                });
            }
            if !seen.insert(&declaration.id) {
                return Err(VariableRegistryError::Duplicate(declaration.id.clone()));
            }
            if !declaration.read_only {
                return Err(VariableRegistryError::Writable(declaration.id.clone()));
            }
        }
        let unavailable = self.unregister_module(module);
        let owner = VariableOwner::Module {
            module: module.clone(),
        };
        for declaration in declarations {
            self.variables.insert(
                declaration.id.clone(),
                Registered {
                    declaration: declaration.clone(),
                    owner: owner.clone(),
                },
            );
        }
        self.modules.insert(
            module.clone(),
            ModuleEntry {
                namespace,
                source,
                unavailable: unavailable.flatten(),
            },
        );
        Ok(())
    }

    /// Removes the variables of `module`. References to them stay as they
    /// are and resolve as unavailable. Returns whether the module was
    /// registered, with its availability then.
    pub fn unregister_module(&mut self, module: &ModuleId) -> Option<Option<String>> {
        let entry = self.modules.remove(module)?;
        self.variables
            .retain(|_, registered| registered.owner.module() != Some(module));
        Some(entry.unavailable)
    }

    /// Marks the variables of `module` as available or not, e.g. while the
    /// module is disabled. `reason` is shown to users.
    pub fn set_available(&mut self, module: &ModuleId, reason: Option<String>) {
        if let Some(entry) = self.modules.get_mut(module) {
            entry.unavailable = reason;
        }
    }

    /// Whether `module` has registered variables.
    pub fn has_module(&self, module: &ModuleId) -> bool {
        self.modules.contains_key(module)
    }

    /// The owner of `namespace`, if any.
    pub fn namespace_owner(&self, namespace: &str) -> Option<VariableOwner> {
        if CORE_NAMESPACES.contains(&namespace) {
            return Some(VariableOwner::Core);
        }
        self.modules
            .iter()
            .find(|(_, entry)| entry.namespace == namespace)
            .map(|(module, _)| VariableOwner::Module {
                module: module.clone(),
            })
    }

    /// The registered variable `id`.
    pub fn get(&self, id: &VariableId) -> Option<RegisteredVariable<'_>> {
        let registered = self.variables.get(id)?;
        Some(self.view(registered))
    }

    /// Every registered variable, by id.
    pub fn variables(&self) -> impl Iterator<Item = RegisteredVariable<'_>> {
        self.variables
            .values()
            .map(|registered| self.view(registered))
    }

    fn view<'a>(&'a self, registered: &'a Registered) -> RegisteredVariable<'a> {
        let unavailable = registered
            .owner
            .module()
            .and_then(|module| self.modules.get(module))
            .and_then(|entry| entry.unavailable.as_deref());
        RegisteredVariable {
            declaration: &registered.declaration,
            owner: &registered.owner,
            unavailable,
        }
    }

    /// The value of `id` now. A variable of a module that is disabled,
    /// unavailable or not registered at all is [`Resolution::Unavailable`];
    /// an unknown id in a known namespace is missing.
    pub fn resolve(&self, id: &VariableId, environment: &VariableEnvironment<'_>) -> Resolution {
        if environment.context.profile != environment.profile.id {
            return Resolution::Missing(MissingReason::OtherProfile);
        }
        if let Some((base, member)) = self.split_member(id) {
            return read_member(
                self.resolve_for(&base, Some(&member), environment),
                &member,
                environment,
            );
        }
        self.resolve_for(id, None, environment)
    }

    /// The value of `id` (no member of it), built for a read of `member`
    /// when there is one ([`VariableSource::resolve_member`]).
    fn resolve_for(
        &self,
        id: &VariableId,
        member: Option<&super::MemberPath>,
        environment: &VariableEnvironment<'_>,
    ) -> Resolution {
        if id.segments() > MAX_ID_SEGMENTS {
            // A member of nothing structured: no such variable (or its
            // owner is not here, which the namespace tells).
            return self.unknown(id);
        }
        if let Some(alias) = module_variable_alias(id)
            && let Some(resolution) = self.resolve_moved(id, alias, member, environment)
        {
            return resolution;
        }
        let Some(registered) = self.variables.get(id) else {
            return self
                .resolve_project_variable(id, environment)
                .unwrap_or_else(|| self.unknown(id));
        };
        let source = match registered.owner.module() {
            None => &self.core,
            Some(module) => match self.modules.get(module) {
                Some(entry) if entry.unavailable.is_none() => &entry.source,
                _ => {
                    return Resolution::Unavailable {
                        owner: module.to_string(),
                    };
                }
            },
        };
        checked(
            &registered.declaration,
            source.as_ref(),
            member,
            environment,
        )
    }

    /// A project variable (`projects.current.<key>`,
    /// [`super::project_variables`]), which the host resolves for the
    /// Projects plugin: unavailable with the plugin (not installed,
    /// disabled), no value while the plugin may not read the project
    /// context, else the effective value in the context's project
    /// (`unknownVariable` when no such variable is defined). `None`: not
    /// a project variable's id, or the plugin's source does not provide
    /// them.
    fn resolve_project_variable(
        &self,
        id: &VariableId,
        environment: &VariableEnvironment<'_>,
    ) -> Option<Resolution> {
        let key = super::project_variables::reference_key(id.as_str())?;
        let unavailable = || Resolution::Unavailable {
            owner: super::project_variables::PROJECTS_PLUGIN.to_owned(),
        };
        let module = ModuleId::new(super::project_variables::PROJECTS_PLUGIN).ok()?;
        let Some(entry) = self.modules.get(&module) else {
            return Some(unavailable());
        };
        if entry.unavailable.is_some() {
            return Some(unavailable());
        }
        if entry.source.project_variables()? {
            Some(
                super::project_variables::resolve(environment, key)
                    .unwrap_or(Resolution::Missing(MissingReason::UnknownVariable)),
            )
        } else {
            Some(Resolution::Missing(MissingReason::NoValue))
        }
    }

    /// Whether project variables can have a value now: the Projects plugin
    /// is registered, enabled and may read the project context.
    pub fn project_variables_available(&self) -> bool {
        ModuleId::new(super::project_variables::PROJECTS_PLUGIN)
            .ok()
            .and_then(|module| self.modules.get(&module))
            .is_some_and(|entry| {
                entry.unavailable.is_none() && entry.source.project_variables() == Some(true)
            })
    }

    /// An id nothing declares: missing in a namespace someone owns, else
    /// unavailable with the namespace's owner (a plugin named by its id).
    fn unknown(&self, id: &VariableId) -> Resolution {
        match self.namespace_owner(id.owner_namespace()) {
            Some(_) => Resolution::Missing(MissingReason::UnknownVariable),
            // Nothing owns the namespace: its module is not installed (a
            // plugin is named by its id).
            None => Resolution::Unavailable {
                owner: id
                    .plugin_owner()
                    .map_or_else(|| id.owner_namespace().to_owned(), |m| m.to_string()),
            },
        }
    }

    /// The declared type of `id`, a declared id or a legacy alias of one
    /// ([`ModuleVariableAlias`]), whoever provides it now.
    fn declared_type(&self, id: &VariableId) -> Option<VariableType> {
        if let Some(registered) = self.variables.get(id) {
            return Some(registered.declaration.value_type);
        }
        let alias = module_variable_alias(id)?;
        let canonical = VariableId::new(alias.canonical).ok()?;
        self.variables
            .get(&canonical)
            .map(|registered| registered.declaration.value_type)
    }

    /// Splits a reference's id into the declared id of a structured
    /// variable and a member path (`projects.current.repositories.cms.path`
    /// → `projects.current.repositories`, `cms.path`): at the longest
    /// prefix that names a declared structured variable (or a legacy alias
    /// of one). `None` when the id names a variable itself, or no prefix
    /// is structured: the reference then resolves exactly as before.
    pub fn split_member(&self, id: &VariableId) -> Option<(VariableId, super::MemberPath)> {
        if self.variables.contains_key(id) {
            return None;
        }
        let segments = id.segments();
        (2..segments.min(MAX_ID_SEGMENTS + 1))
            .rev()
            .filter(|count| segments - count <= super::shape::MAX_MEMBER_SEGMENTS)
            .find_map(|count| {
                let (base, rest) = id.prefix(count)?;
                self.declared_type(&base)
                    .filter(|value_type| value_type.is_structured())?;
                Some((base, super::MemberPath::new(rest)?))
            })
    }

    /// The declaration `id` names, with the member path when it names a
    /// member of a structured variable: what [`super::display_safe`] judges
    /// a reference by before resolving it.
    pub fn declaration_of(
        &self,
        id: &VariableId,
    ) -> Option<(RegisteredVariable<'_>, Option<super::MemberPath>)> {
        let (base, member) = match self.split_member(id) {
            Some((base, member)) => (base, Some(member)),
            None => (id.clone(), None),
        };
        let registered = self.get(&base).or_else(|| {
            let alias = module_variable_alias(&base)?;
            self.get(&VariableId::new(alias.canonical).ok()?)
        })?;
        Some((registered, member))
    }

    /// A module variable that moved to a plugin ([`ModuleVariableAlias`]),
    /// when its legacy module cannot provide it (disabled, or not
    /// registered) and the plugin declares it: the plugin's resolution,
    /// available or not. `None`: the legacy module provides it, or the
    /// plugin is not registered either, which resolves as before (the
    /// legacy owner unavailable).
    fn resolve_moved(
        &self,
        id: &VariableId,
        alias: &ModuleVariableAlias,
        member: Option<&super::MemberPath>,
        environment: &VariableEnvironment<'_>,
    ) -> Option<Resolution> {
        let provided = self.variables.get(id).is_some_and(|registered| {
            registered
                .owner
                .module()
                .and_then(|module| self.modules.get(module))
                .is_some_and(|entry| entry.unavailable.is_none())
        });
        if provided {
            return None;
        }
        let canonical = VariableId::new(alias.canonical).ok()?;
        self.variables
            .contains_key(&canonical)
            .then(|| self.resolve_for(&canonical, member, environment))
    }

    /// The value of a legacy id, exactly as before the registry, whatever
    /// the state of the module that owns its canonical id: project values
    /// from the context (the core's resolution), work session values from
    /// the work session module's source even while the module is disabled,
    /// and none without that module (as without the agent). Existing
    /// references keep working; only canonical ids follow their module's
    /// availability.
    pub fn resolve_legacy(
        &self,
        variable: SystemVariable,
        environment: &VariableEnvironment<'_>,
    ) -> Resolution {
        if variable.alias().is_none() {
            return self.resolve(&variable.canonical(), environment);
        }
        if environment.context.profile != environment.profile.id {
            return Resolution::Missing(MissingReason::OtherProfile);
        }
        if variable.work_session().is_none() {
            return crate::resolution::system_value(
                variable,
                environment.profile,
                environment.os,
                environment.context,
            );
        }
        let canonical = variable.canonical();
        let source = self.variables.get(&canonical).and_then(|registered| {
            let module = registered.owner.module()?;
            Some((registered, self.modules.get(module)?))
        });
        match source {
            Some((registered, entry)) => checked(
                &registered.declaration,
                entry.source.as_ref(),
                None,
                environment,
            ),
            None => Resolution::Missing(MissingReason::NoValue),
        }
    }
}

/// The member `member` of what a structured variable resolved to. A
/// member that is not of the shape is missing (`unknownMember`), a key not
/// in the map is missing (`repositoryNotInProject`), `null` has no value.
/// Private paths stay `null` for a reader that may not see them, whatever
/// the source gave.
fn read_member(
    resolution: Resolution,
    member: &super::MemberPath,
    environment: &VariableEnvironment<'_>,
) -> Resolution {
    use super::{MemberValue, Scalar, VariableValue};
    let Resolution::Value {
        value,
        source,
        sensitive,
    } = resolution
    else {
        return resolution;
    };
    let read = match &value {
        VariableValue::Object(object) => object.member(member),
        VariableValue::Map(map) => map.member(member),
        _ => MemberValue::UnknownMember,
    };
    let private = match &value {
        VariableValue::Object(object) => object.shape.member(member.as_str()),
        VariableValue::Map(map) => member
            .as_str()
            .split_once('.')
            .and_then(|(_, rest)| map.shape.member(rest)),
        _ => None,
    }
    .is_some_and(|m| m.private_path);
    let value = match read {
        MemberValue::UnknownMember => return Resolution::Missing(MissingReason::UnknownMember),
        MemberValue::NoEntry => return Resolution::Missing(MissingReason::RepositoryNotInProject),
        _ if private && !environment.private_paths => {
            return Resolution::Missing(MissingReason::NoValue);
        }
        MemberValue::Scalar(Scalar::String(text)) => VariableValue::String(text),
        MemberValue::Scalar(Scalar::Integer(number)) => VariableValue::Integer(number),
        MemberValue::Scalar(Scalar::Boolean(flag)) => VariableValue::Boolean(flag),
        MemberValue::Object(object) if environment.private_paths => VariableValue::Object(object),
        MemberValue::Object(object) => VariableValue::Object(object.without_paths()),
        MemberValue::Scalar(Scalar::Null | Scalar::Object(_)) | MemberValue::Null => {
            return Resolution::Missing(MissingReason::NoValue);
        }
    };
    Resolution::Value {
        value,
        source,
        sensitive,
    }
}

/// `value` as a reader that may not see this computer's folders gets it:
/// every private path of a structured value `null`.
fn without_private_paths(
    value: super::VariableValue,
    environment: &VariableEnvironment<'_>,
) -> super::VariableValue {
    use super::VariableValue;
    match value {
        _ if environment.private_paths => value,
        VariableValue::Object(object) => VariableValue::Object(object.without_paths()),
        VariableValue::Map(map) => VariableValue::Map(map.without_paths()),
        other => other,
    }
}

/// What `source` gives for `declaration` (for a read of `member`, when
/// there is one), with the declared type enforced and the declared
/// sensitivity applied.
fn checked(
    declaration: &VariableDeclaration,
    source: &dyn VariableSource,
    member: Option<&super::MemberPath>,
    environment: &VariableEnvironment<'_>,
) -> Resolution {
    let resolution = match member {
        Some(member) => source.resolve_member(declaration, member, environment),
        None => source.resolve(declaration, environment),
    };
    match resolution {
        Resolution::Value {
            value,
            source,
            sensitive,
        } => {
            if value.is_of(declaration.value_type) {
                Resolution::Value {
                    value: without_private_paths(value, environment),
                    source,
                    sensitive: sensitive || declaration.sensitive,
                }
            } else {
                // A source that breaks its declaration provides nothing
                // rather than a value of the wrong type.
                Resolution::Missing(MissingReason::NoValue)
            }
        }
        other => other,
    }
}

impl VariableRegistry {
    /// Catalog entries of every core variable, every alias (flagged
    /// deprecated) and every module variable in `context`: metadata only,
    /// never a value. `work_session`: whether a work session is active now.
    /// Core variables and aliases come first, in the order older clients
    /// listed them.
    ///
    /// # Panics
    ///
    /// Never: alias owners are valid module ids (tested).
    pub fn catalog(&self, context: &ResolutionContext, work_session: bool) -> Vec<CatalogEntry> {
        let mut entries: Vec<CatalogEntry> = SystemVariable::ALL
            .into_iter()
            .map(|variable| {
                let canonical = variable.canonical();
                let registered = self.get(&canonical);
                // Core variables are always registered; an alias whose
                // module is not installed still names its owner.
                let owner = registered.map_or_else(
                    || VariableOwner::Module {
                        module: ModuleId::new(variable.alias().map_or("", |a| a.owner))
                            .expect("alias owners are valid module ids"),
                    },
                    |r| r.owner.clone(),
                );
                CatalogEntry {
                    reference: VariableRef::System(variable),
                    label: registered.map_or_else(
                        || variable.path().to_owned(),
                        |r| r.declaration.name.clone(),
                    ),
                    description: variable.description().to_owned(),
                    group: if variable.path().starts_with("workflow.") {
                        VariableGroup::Workflow
                    } else {
                        VariableGroup::System
                    },
                    value_type: variable.value_type(),
                    scope: None,
                    module: owner.module().cloned(),
                    sensitive: registered.is_some_and(|r| r.declaration.sensitive),
                    dynamic: variable.dynamic(),
                    availability: match registered {
                        // Legacy ids resolve whatever their module's state.
                        _ if variable.alias().is_some() => {
                            legacy_availability(variable, context, work_session)
                        }
                        Some(registered) => availability(registered, context, work_session),
                        None => ReferenceAvailability::Unavailable,
                    },
                    owner: Some(owner),
                    read_only: true,
                    deprecated: variable.deprecation(),
                    declared_scope: registered.map(|r| r.declaration.scope),
                    members: Vec::new(),
                    map_keys: Vec::new(),
                    members_only: false,
                    member_of: None,
                }
            })
            .collect();
        for registered in self.variables() {
            let Some(module) = registered.owner.module() else {
                continue;
            };
            let declaration = registered.declaration;
            entries.push(CatalogEntry {
                reference: VariableRef::Module(declaration.id.clone()),
                label: declaration.name.clone(),
                description: declaration.description.clone(),
                group: VariableGroup::Module,
                value_type: declaration.value_type,
                scope: None,
                module: Some(module.clone()),
                sensitive: declaration.sensitive,
                dynamic: declaration.scope != DeclaredScope::Machine,
                availability: availability(registered, context, work_session),
                owner: Some(registered.owner.clone()),
                read_only: true,
                deprecated: None,
                declared_scope: Some(declaration.scope),
                members: Vec::new(),
                map_keys: Vec::new(),
                members_only: false,
                member_of: None,
            });
        }
        entries
    }

    /// The catalog entries of `profile`'s project variables
    /// ([`super::project_variables`]), as `projects.current.<key>` (the
    /// spelling the picker inserts), metadata only: available in a context
    /// with a project while the Projects plugin provides them, else
    /// unavailable.
    ///
    /// # Panics
    ///
    /// Never: the Projects plugin's id is a valid module id.
    pub fn project_variable_catalog(
        &self,
        profile: &crate::Profile,
        context: &ResolutionContext,
    ) -> Vec<CatalogEntry> {
        let available = self.project_variables_available();
        let module = ModuleId::new(super::project_variables::PROJECTS_PLUGIN)
            .expect("the Projects plugin id is a valid module id");
        profile
            .project_variables
            .iter()
            .filter_map(|definition| {
                let id = VariableId::new(format!("projects.current.{}", definition.key)).ok()?;
                Some(CatalogEntry {
                    reference: VariableRef::Module(id),
                    label: definition.label.clone(),
                    description: definition.description.clone(),
                    group: VariableGroup::Project,
                    value_type: definition.value_type.variable_type(),
                    scope: None,
                    module: Some(module.clone()),
                    sensitive: false,
                    dynamic: true,
                    availability: if !available {
                        ReferenceAvailability::Unavailable
                    } else if context.project.is_some() {
                        ReferenceAvailability::Available
                    } else {
                        ReferenceAvailability::NotInContext
                    },
                    owner: Some(VariableOwner::Module {
                        module: module.clone(),
                    }),
                    read_only: true,
                    deprecated: None,
                    declared_scope: Some(DeclaredScope::Project),
                    members: Vec::new(),
                    map_keys: Vec::new(),
                    members_only: false,
                    member_of: None,
                })
            })
            .collect()
    }
}

/// Whether a legacy id can have a value in `context`, as the catalog said
/// before the registry.
fn legacy_availability(
    variable: SystemVariable,
    context: &ResolutionContext,
    work_session: bool,
) -> ReferenceAvailability {
    if variable.work_session().is_some() {
        return if work_session {
            ReferenceAvailability::Available
        } else {
            ReferenceAvailability::RuntimeOnly
        };
    }
    if context.phase == ResolutionPhase::Preview
        && context.project_source == ProjectSource::Execution
    {
        ReferenceAvailability::RuntimeOnly
    } else if context.project.is_none() {
        ReferenceAvailability::NotInContext
    } else {
        ReferenceAvailability::Available
    }
}

/// Whether a registered variable can have a value in `context`.
fn availability(
    registered: RegisteredVariable<'_>,
    context: &ResolutionContext,
    work_session: bool,
) -> ReferenceAvailability {
    if registered.unavailable.is_some() {
        return ReferenceAvailability::Unavailable;
    }
    let requires = &registered.declaration.requires;
    let preview = context.phase == ResolutionPhase::Preview;
    for requirement in requires {
        let available = match requirement {
            Requirement::Execution => return ReferenceAvailability::RuntimeOnly,
            // Listed without a session too: a workflow that reads them
            // runs during one.
            Requirement::WorkSession if !work_session => {
                return ReferenceAvailability::RuntimeOnly;
            }
            Requirement::WorkSession => true,
            Requirement::Project
                if preview && context.project_source == ProjectSource::Execution =>
            {
                return ReferenceAvailability::RuntimeOnly;
            }
            Requirement::Project => context.project.is_some(),
            Requirement::Device => context.device.is_some(),
            Requirement::Workflow => context.workflow.is_some(),
        };
        if !available {
            return ReferenceAvailability::NotInContext;
        }
    }
    ReferenceAvailability::Available
}

/// The variables the core owns, in a stable order.
pub fn core_declarations() -> Vec<VariableDeclaration> {
    SystemVariable::ALL
        .into_iter()
        .filter(|variable| variable.alias().is_none())
        .map(|variable| {
            let (name, scope, requires) = match variable {
                SystemVariable::ProfileCurrentId => ("Profile id", DeclaredScope::Profile, None),
                SystemVariable::ProfileCurrentName => {
                    ("Profile name", DeclaredScope::Profile, None)
                }
                SystemVariable::DeviceCurrentId => {
                    ("Device", DeclaredScope::Device, Some(Requirement::Device))
                }
                SystemVariable::Platform => ("Platform", DeclaredScope::Machine, None),
                SystemVariable::WorkflowId => (
                    "Workflow id",
                    DeclaredScope::Workflow,
                    Some(Requirement::Workflow),
                ),
                SystemVariable::WorkflowState => (
                    "Run state",
                    DeclaredScope::Execution,
                    Some(Requirement::Execution),
                ),
                SystemVariable::WorkflowRevision => (
                    "Workflow revision",
                    DeclaredScope::Execution,
                    Some(Requirement::Execution),
                ),
                trigger if trigger.is_trigger() => (
                    trigger_name(trigger),
                    DeclaredScope::Execution,
                    Some(Requirement::Execution),
                ),
                _ => (
                    "Run id",
                    DeclaredScope::Execution,
                    Some(Requirement::Execution),
                ),
            };
            let declaration =
                VariableDeclaration::new(variable.path(), name, variable.value_type(), scope)
                    .describe(variable.description());
            match requires {
                Some(requirement) => declaration.requires(requirement),
                None => declaration,
            }
        })
        .collect()
}

/// The name the picker shows for a `workflow.trigger.…` variable.
fn trigger_name(variable: SystemVariable) -> &'static str {
    match variable {
        SystemVariable::TriggerType => "Trigger type",
        SystemVariable::TriggerGesture => "Trigger gesture",
        SystemVariable::TriggerKeyId => "Trigger key",
        SystemVariable::TriggerKeyIndex => "Trigger key index",
        SystemVariable::TriggerDeviceId => "Trigger device",
        SystemVariable::TriggerDeviceModel => "Trigger device model",
        SystemVariable::TriggerPageId => "Trigger page",
        SystemVariable::TriggerLayoutId => "Trigger layout",
        SystemVariable::TriggerProfileId => "Trigger profile",
        _ => "Trigger",
    }
}

/// Resolves the core's variables from the context.
struct CoreVariables;

impl VariableSource for CoreVariables {
    fn resolve(
        &self,
        declaration: &VariableDeclaration,
        environment: &VariableEnvironment<'_>,
    ) -> Resolution {
        let variable = SystemVariable::ALL
            .into_iter()
            .find(|variable| variable.path() == declaration.id.as_str());
        match variable {
            // The device slot: whatever describes the device in the context.
            Some(SystemVariable::DeviceCurrentId) => match environment.device() {
                Some(device) => Resolution::Value {
                    value: super::VariableValue::String(device.reference_id()),
                    source: super::ValueSource::System,
                    sensitive: false,
                },
                None => Resolution::Missing(MissingReason::NoDevice),
            },
            Some(variable) => crate::resolution::system_value(
                variable,
                environment.profile,
                environment.os,
                environment.context,
            ),
            None => Resolution::Missing(MissingReason::UnknownVariable),
        }
    }
}

#[cfg(test)]
mod tests;
