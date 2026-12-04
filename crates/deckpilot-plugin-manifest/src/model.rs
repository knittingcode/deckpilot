//! The typed manifest, field for field as `schema/plugin-manifest.schema.json`.
//!
//! Every struct refuses unknown fields. Optional fields stay `Option` (even
//! where the schema has a default) so a manifest serializes back to the same
//! JSON value it was read from; accessors return the effective default.

use std::collections::{BTreeMap, BTreeSet};

pub use deckpilot_device::{ControlKind, InputCapability};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::compat::{ApiLevel, ApiRequirement, Platform, VersionRange};
use crate::identity::PluginId;
use crate::unique_map;

/// A plugin manifest, `manifest.json` (`manifestVersion` 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub manifest_version: u64,
    pub id: PluginId,
    pub name: String,
    pub version: Version,
    pub publisher: Publisher,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<Repository>,
    /// SPDX license expression.
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<Category>>,
    pub engines: Engines,
    /// How the package's code runs (`docs/marketplace/artifact-contract.md`).
    /// Absent means the #191 JavaScript contract (`plugin.js`), which this
    /// version of DeckPilot reads but refuses to install; see
    /// [`Manifest::runtime_contract`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    /// Source entry module the builder compiles or bundles (e.g.
    /// `src/lib.rs`). Informational: the package always holds the
    /// executable artifact under a fixed name ([`Manifest::artifact_file`]).
    pub entry: String,
    /// `None` means every platform.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<Platform>>,
    pub icons: Icons,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<Assets>,
    /// Everything the plugin may ever ask for. Deny by default: an operation
    /// not covered here is refused whatever the user consents to.
    pub permissions: Vec<Permission>,
    /// Plugins and built-in modules this plugin needs (plugin API 1.4;
    /// `dependency.rs`). Absent: none. A dependency grants nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Vec<crate::dependency::Dependency>>,
    /// The language of the manifest's own texts, the last locale tried
    /// before English (plugin API 1.6, `locale.rs`). Absent: `en`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_locale: Option<String>,
    /// The locales the package carries as `locales/<tag>.json` (plugin
    /// API 1.6): canonical tags such as `en`, `pl` or `pl-PL`. Each is a
    /// package file the manifest names, hashed and checked like the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locales: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports: Option<Supports>,
    pub contributes: Contributes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publisher {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepositoryKind {
    Git,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Repository {
    #[serde(rename = "type")]
    pub kind: RepositoryKind,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    DeveloperTools,
    Productivity,
    Communication,
    Monitoring,
    Media,
    SmartHome,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Engines {
    pub deckpilot: VersionRange,
    pub plugin_api: ApiRequirement,
    /// Exact `@deckpilot/plugin-sdk` version used to build. Informational.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk: Option<Version>,
}

/// The executable artifact a package ships and the runtime contract it
/// implements (`"runtime": {"kind": "wasm", "abi": 1}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Runtime {
    pub kind: RuntimeKind,
    /// The plugin ABI version the module implements (`deckpilot_v1`
    /// imports, `dp_*` exports). Only [`WASM_ABI_VERSION`] exists.
    pub abi: u64,
    /// Plugin API 1.14, `deckpilot.scripts` only (a privileged construct):
    /// the continuous-CPU deadline between two host calls that wait on
    /// the agent, in place of the default 250 ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<RuntimeLimits>,
    /// Plugin API 1.14, `deckpilot.scripts` only (a privileged construct):
    /// host calls per invocation (`script.poll` counted apart), in place of
    /// the default 256.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_calls: Option<u32>,
}

/// `runtime.limits` (plugin API 1.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeLimits {
    /// Milliseconds, [`MIN_CONTINUOUS_MS`] to [`MAX_CONTINUOUS_MS`].
    pub continuous_ms: u64,
}

/// The bounds of `runtime.limits.continuousMs` (design §5.4: at most
/// 10 s) and `runtime.hostCalls` (at most 4,096).
pub const MIN_CONTINUOUS_MS: u64 = 250;
pub const MAX_CONTINUOUS_MS: u64 = 10_000;
pub const MAX_RUNTIME_HOST_CALLS: u32 = 4_096;

/// Plugin API 1.14: the Scripts plugin's kinds (`docs/scripts-bridge.md`).
pub const SCRIPTS_API: ApiLevel = ApiLevel::new(1, 14);
/// The only plugin that may declare the `scripts` permission, the
/// `runtime.limits` and `runtime.hostCalls` constructs.
pub const SCRIPTS_PLUGIN: &str = "deckpilot.scripts";

/// Kinds of executable artifact. A JavaScript plugin of the future is also
/// a `wasm` module (`QuickJS` and the bundle compiled into one ABI module),
/// so there is deliberately no `js` kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeKind {
    /// A WebAssembly module, `plugin.wasm`.
    Wasm,
}

/// The plugin ABI version of `"runtime": {"kind": "wasm"}`.
pub const WASM_ABI_VERSION: u64 = 1;
/// The package file of a `wasm` runtime.
pub const WASM_ARTIFACT: &str = "plugin.wasm";
/// The package file of the #191 JavaScript contract (no `runtime`).
pub const LEGACY_JS_ARTIFACT: &str = "plugin.js";

/// What a manifest's `runtime` amounts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeContract {
    /// A WebAssembly module implementing plugin ABI `abi`.
    Wasm { abi: u64 },
    /// No `runtime`: the #191 JavaScript bundle (`plugin.js`). Not
    /// installable by this version of DeckPilot.
    LegacyJs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Icons {
    #[serde(rename = "32", default, skip_serializing_if = "Option::is_none")]
    pub size32: Option<String>,
    #[serde(rename = "128")]
    pub size128: String,
    #[serde(rename = "256", default, skip_serializing_if = "Option::is_none")]
    pub size256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Assets {
    #[serde(
        default,
        deserialize_with = "unique_map::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_icons: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshots: Option<Vec<String>>,
    /// Always `README.md` when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readme: Option<String>,
    /// Always `CHANGELOG.md` when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileScope {
    Profile,
    Project,
}

/// One declared permission (architecture section 5.2).
///
/// Only these kinds exist in plugin API 1. General file system, process
/// execution or inspection, clipboard, raw device access, workflow
/// triggering and custom UI are never grantable, so they have no variant:
/// a manifest that names them does not parse. The one exception is the
/// `scripts` ceiling of plugin API 1.14, for `deckpilot.scripts` only,
/// whose file and process operations each script's own grant decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Permission {
    /// HTTPS to the listed hosts, with the listed methods.
    #[serde(rename_all = "camelCase")]
    Network {
        /// May be empty only when `user_origins` names at least one slot.
        hosts: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        methods: Option<Vec<HttpMethod>>,
        /// Also hosts the user enters (high tier).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        private_network: Option<bool>,
        /// Origins the user enters in a setting (G2,
        /// `docs/marketplace/module-migration.md` §7): a GitHub Enterprise
        /// server, a self-managed GitLab, a Jira site. Never granted at
        /// install: the user consents to the exact origin they entered
        /// when they save it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_origins: Option<Vec<UserOriginSlot>>,
        justification: String,
    },
    /// Secret slots, injected by the agent; never readable.
    Credentials {
        refs: Vec<String>,
        justification: String,
    },
    /// Notifications, titled with the plugin's name. Without `routing`
    /// they reach the status bar only; with it, the agent shows them where
    /// the user's settings say (G9).
    Notifications {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routing: Option<NotificationRouting>,
        justification: String,
    },
    Profile {
        read: Vec<ProfileScope>,
        justification: String,
    },
    /// Variable ids or `prefix.*` the plugin may read.
    Variables {
        read: Vec<String>,
        justification: String,
    },
    /// A larger key-value storage quota.
    #[serde(rename_all = "camelCase")]
    Storage {
        quota_kb: u64,
        justification: String,
    },
    /// Opening https URLs on the listed hosts in the browser.
    #[serde(rename_all = "camelCase")]
    OpenUrl {
        /// May be empty only when `user_origins` names at least one
        /// setting.
        hosts: Vec<String>,
        /// Settings of the `network` permission's user-origin slots (G2):
        /// pages on the server the user entered there, and allowed, may be
        /// opened too. Never granted at install: it follows the user's
        /// consent to that exact server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_origins: Option<Vec<String>>,
        /// Plugin API 1.9, first-party bundled plugins only (X5,
        /// `docs/marketplace/module-migration.md` §7): the agent may open
        /// the literal http or https URL the user stored in one of the
        /// invocation's own parameters (`url.openParam`). The plugin never
        /// names the URL. `hosts` may then be empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_params: Option<bool>,
        /// Plugin API 1.14, with the `connections` permission: pages on the
        /// web origin of a connection the invocation is bound to may be
        /// opened too. `hosts` may then be empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connections: Option<bool>,
        justification: String,
    },
    /// Timers while the plugin is active.
    #[serde(rename_all = "camelCase")]
    Background {
        min_interval_seconds: u64,
        justification: String,
    },
    /// Button state and key icons for the plugin's own keys.
    Device {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icons: Option<bool>,
        justification: String,
    },
    /// Standard dialogs DeckPilot draws for the plugin (plugin API 1.5,
    /// `docs/dialogs.md`): confirm, alert, form and selection, described
    /// as data and titled with the plugin's name, only in runs the user
    /// started. Not plugin UI code (`ui` stays forbidden) and never a
    /// secret field.
    Dialogs { justification: String },
    /// Plugin API 1.9, first-party bundled plugins only (X3): brokered runs
    /// of the user's own `git` or `docker`, limited to the declared
    /// subcommands and options of the host's policy
    /// ([`crate::tools`]). Arguments are an array, never a shell string;
    /// the working directory is a resource handle. High tier.
    Tools {
        tools: Vec<ToolDeclaration>,
        justification: String,
    },
    /// Plugin API 1.9, first-party bundled plugins only (X2, X4):
    /// `resource.resolve` of the active project's roles (medium), with
    /// the bound path (`paths`, medium) and `resource.open` of a bound
    /// location in a bound application (`open`, high).
    Resources {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paths: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open: Option<bool>,
        justification: String,
    },
    /// Plugin API 1.9, first-party bundled plugins only (X6): reading the
    /// active profile's projects and the active project (medium), and
    /// with `select` switching it (high), only in runs the user started.
    ProjectContext {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        select: Option<bool>,
        justification: String,
    },
    /// Plugin API 1.9, first-party bundled plugins only (X8): the
    /// host-drawn views `workflows` and `projects`, and the
    /// `contributes.statusItems` and `contributes.dashboardCards` the app
    /// draws from core data. Placement only, no data. Low tier.
    HostViews { justification: String },
    /// Plugin API 1.14, `deckpilot.scripts` only: the Scripts host
    /// bridge's ceiling (`docs/scripts-bridge.md`). `fs` the file system
    /// operations, `process` `process.run`, `shell` `shell.run`; what one
    /// script may do is that script's own machine-local grant. High tier.
    Scripts {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fs: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        process: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shell: Option<bool>,
        justification: String,
    },
    /// Plugin API 1.16, the bundled Calls plugin (`deckpilot.calls`) only
    /// (`docs/calls.md`): the state of the user's calls and meetings as the
    /// host's providers observe it (`call.state`, `calls:observe`, medium),
    /// and with `control` asking the host to answer, reject, end, mute or
    /// switch the camera of the focused call (`call.control`,
    /// `calls:control`, high, asked for on its own). The plugin never sees
    /// provider traffic, process names or tokens; a meeting title only with
    /// the user's opt-in.
    Calls {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        control: Option<bool>,
        justification: String,
    },
    /// Plugin API 1.15 (`docs/key-effects.md`): temporary effects
    /// DeckPilot draws on keys (`keyEffect.set`, `keyEffect.clear`), on
    /// the keys `scope` reaches: the key that started the run (`trigger`,
    /// low), every key of its device and layout (`layout`, medium) or any
    /// key (`devices`, high). Never pixels, never a device, never the
    /// key's stored configuration. Every publisher.
    KeyEffects {
        scope: crate::key_effects::KeyEffectsScope,
        justification: String,
    },
    /// Plugin API 1.14, first-party bundled plugins only (connections):
    /// the plugin may be offered connections of the listed
    /// `contributes.connectionTypes`, each one created, consented to and
    /// signed in by the user in the app, with its own server, secret and
    /// status. The host makes every request; the secret never reaches the
    /// plugin. High tier, never derived.
    #[serde(rename_all = "camelCase")]
    Connections {
        /// Ids of `contributes.connectionTypes`, every declared type.
        types: Vec<String>,
        /// The most a connection may be allowed; a new connection gets
        /// `GET` only until the user allows changes. Absent: `GET`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        methods: Option<Vec<HttpMethod>>,
        /// Whether the user may connect a server on a private network
        /// (each such connection consented to on its own); loopback and
        /// link-local addresses are never reachable.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        private_network: Option<bool>,
        justification: String,
    },
}

impl Permission {
    /// The methods of a `connections` permission (`GET` when absent);
    /// empty for every other kind.
    pub fn connection_methods(&self) -> Vec<HttpMethod> {
        match self {
            Self::Connections { methods, .. } => {
                methods.clone().unwrap_or_else(|| vec![HttpMethod::Get])
            }
            _ => Vec::new(),
        }
    }

    /// Whether an `openUrl` permission names `connections` at all (`true`
    /// or `false`): a plugin API 1.14 field, gated like the other
    /// constructs of the level.
    pub fn names_connections(&self) -> bool {
        matches!(
            self,
            Self::OpenUrl {
                connections: Some(_),
                ..
            }
        )
    }

    /// Whether an `openUrl` permission names `fromParams` at all: a plugin
    /// API 1.9 field, gated like the other privileged constructs.
    pub fn names_from_params(&self) -> bool {
        matches!(
            self,
            Self::OpenUrl {
                from_params: Some(_),
                ..
            }
        )
    }

    /// Whether an `openUrl` permission declares `connections` (plugin API
    /// 1.14): pages on the web origin of a connection the invocation is
    /// bound to.
    pub fn opens_connections(&self) -> bool {
        matches!(
            self,
            Self::OpenUrl {
                connections: Some(true),
                ..
            }
        )
    }
}

/// One executable of the `tools` permission, with the subcommands and
/// options of the host's policy the plugin may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolDeclaration {
    /// `git` or `docker`: nothing else exists. The path is the user's own
    /// host-held setting, never the plugin's.
    pub executable: ToolExecutable,
    pub subcommands: Vec<ToolSubcommand>,
    /// `git` only: `ls-remote`, which uses the user's SSH identity and
    /// credential helpers (`tools:git:network`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<bool>,
    /// `docker` only: the subcommands that start, stop or restart
    /// containers (`tools:docker:modify`, off by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modify: Option<bool>,
}

impl ToolDeclaration {
    pub fn network(&self) -> bool {
        self.network == Some(true)
    }

    pub fn modify(&self) -> bool {
        self.modify == Some(true)
    }
}

/// The executables of the `tools` permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolExecutable {
    Git,
    Docker,
}

impl ToolExecutable {
    pub const ALL: [Self; 2] = [Self::Git, Self::Docker];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Docker => "docker",
        }
    }
}

/// A subcommand (`status`, `compose up`) and the options of it the plugin
/// passes, each an exact token (`-z`) or the name of an option whose value
/// the host checks (`--format`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolSubcommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

impl ToolSubcommand {
    pub fn options(&self) -> &[String] {
        self.options.as_deref().unwrap_or_default()
    }
}

/// Where a plugin's notifications go, as the user sets it in the plugin's
/// settings (G9): each member names one of the manifest's own settings,
/// which the **agent** reads when it shows a notification, never the
/// plugin. A member that is absent keeps what a plugin without routing
/// gets: no desktop notifications, the status bar, every severity.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationRouting {
    /// A boolean setting: also show them as notifications of the
    /// operating system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<String>,
    /// A boolean setting: show them in the status bar of an open window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_bar: Option<String>,
    /// A choice setting of severities (`info`, `success`, `warning`,
    /// `error`): less severe notifications are not shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_severity: Option<String>,
}

/// The severities a [`NotificationRouting::minimum_severity`] setting
/// chooses from, least severe first.
pub const NOTIFICATION_SEVERITIES: [&str; 4] = ["info", "success", "warning", "error"];

impl NotificationRouting {
    /// The members that are set, as `(member, setting key)`.
    pub fn members(&self) -> Vec<(&'static str, &str)> {
        [
            ("desktop", self.desktop.as_deref()),
            ("statusBar", self.status_bar.as_deref()),
            ("minimumSeverity", self.minimum_severity.as_deref()),
        ]
        .into_iter()
        .filter_map(|(member, key)| Some((member, key?)))
        .collect()
    }
}

impl Manifest {
    /// The notification routing the `notifications` permission declares.
    pub fn notification_routing(&self) -> Option<&NotificationRouting> {
        self.permissions.iter().find_map(|p| match p {
            Permission::Notifications { routing, .. } => routing.as_ref(),
            _ => None,
        })
    }
}

/// A user-origin slot of the `network` permission: a `text` setting the
/// user enters one origin into (`https://ghe.example.com`). The agent asks
/// for consent to exactly that origin when the user saves it, and the
/// grant ends when the setting changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserOriginSlot {
    /// The key of a `text` setting in `contributes.settings`.
    pub setting: String,
    /// A subset of the permission's methods; absent means all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub methods: Option<Vec<HttpMethod>>,
    /// Whether the user may enter a path prefix with the origin
    /// (`https://ghe.example.com/api/v3`); requests are then limited to
    /// that path and below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<bool>,
    /// Whether the user may enter a server on a private network (a LAN
    /// address, a `.internal` name, or a name that resolves to a private
    /// address). Each such origin needs its own explicit consent (high
    /// tier); loopback and link-local addresses are never reachable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_network: Option<bool>,
}

impl Permission {
    /// Whether an `openUrl` permission declares `fromParams` (X5).
    pub fn opens_from_params(&self) -> bool {
        matches!(
            self,
            Self::OpenUrl {
                from_params: Some(true),
                ..
            }
        )
    }

    /// The origin settings whose server's pages an `openUrl` permission
    /// may open.
    pub fn open_url_user_origins(&self) -> &[String] {
        match self {
            Self::OpenUrl {
                user_origins: Some(settings),
                ..
            } => settings,
            _ => &[],
        }
    }
}

impl Manifest {
    /// Whether pages on the server the user entered in `setting` may be
    /// opened in the browser (`openUrl.userOrigins`).
    pub fn opens_user_origin(&self, setting: &str) -> bool {
        self.permissions
            .iter()
            .flat_map(Permission::open_url_user_origins)
            .any(|s| s == setting)
    }
}

impl UserOriginSlot {
    pub fn path_prefix(&self) -> bool {
        self.path_prefix == Some(true)
    }

    pub fn private_network(&self) -> bool {
        self.private_network == Some(true)
    }
}

/// The kind of a [`Permission`], without its scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PermissionKind {
    Network,
    Credentials,
    Notifications,
    Profile,
    Variables,
    Storage,
    OpenUrl,
    Background,
    Device,
    Dialogs,
    Tools,
    Resources,
    ProjectContext,
    HostViews,
    Scripts,
    Connections,
    Calls,
    KeyEffects,
}

impl PermissionKind {
    /// The `kind` text in the manifest.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Credentials => "credentials",
            Self::Notifications => "notifications",
            Self::Profile => "profile",
            Self::Variables => "variables",
            Self::Storage => "storage",
            Self::OpenUrl => "openUrl",
            Self::Background => "background",
            Self::Device => "device",
            Self::Dialogs => "dialogs",
            Self::Tools => "tools",
            Self::Resources => "resources",
            Self::ProjectContext => "projectContext",
            Self::HostViews => "hostViews",
            Self::Scripts => "scripts",
            Self::Connections => "connections",
            Self::Calls => "calls",
            Self::KeyEffects => "keyEffects",
        }
    }

    /// Whether the kind is one of the privileged kinds only first-party
    /// bundled plugins may declare: plugin API 1.9's (X12), 1.14's
    /// `connections` and 1.16's `calls`.
    pub fn is_first_party_only(self) -> bool {
        matches!(
            self,
            Self::Tools
                | Self::Resources
                | Self::ProjectContext
                | Self::HostViews
                | Self::Scripts
                | Self::Connections
                | Self::Calls
        )
    }
}

impl Permission {
    pub fn kind(&self) -> PermissionKind {
        match self {
            Self::Network { .. } => PermissionKind::Network,
            Self::Credentials { .. } => PermissionKind::Credentials,
            Self::Notifications { .. } => PermissionKind::Notifications,
            Self::Profile { .. } => PermissionKind::Profile,
            Self::Variables { .. } => PermissionKind::Variables,
            Self::Storage { .. } => PermissionKind::Storage,
            Self::OpenUrl { .. } => PermissionKind::OpenUrl,
            Self::Background { .. } => PermissionKind::Background,
            Self::Device { .. } => PermissionKind::Device,
            Self::Dialogs { .. } => PermissionKind::Dialogs,
            Self::Tools { .. } => PermissionKind::Tools,
            Self::Resources { .. } => PermissionKind::Resources,
            Self::ProjectContext { .. } => PermissionKind::ProjectContext,
            Self::HostViews { .. } => PermissionKind::HostViews,
            Self::Scripts { .. } => PermissionKind::Scripts,
            Self::Connections { .. } => PermissionKind::Connections,
            Self::Calls { .. } => PermissionKind::Calls,
            Self::KeyEffects { .. } => PermissionKind::KeyEffects,
        }
    }

    /// The user-origin slots of a `network` permission.
    pub fn user_origins(&self) -> &[UserOriginSlot] {
        match self {
            Self::Network { user_origins, .. } => user_origins.as_deref().unwrap_or_default(),
            _ => &[],
        }
    }

    pub fn justification(&self) -> &str {
        match self {
            Self::Network { justification, .. }
            | Self::Credentials { justification, .. }
            | Self::Notifications { justification, .. }
            | Self::Profile { justification, .. }
            | Self::Variables { justification, .. }
            | Self::Storage { justification, .. }
            | Self::OpenUrl { justification, .. }
            | Self::Background { justification, .. }
            | Self::Device { justification, .. }
            | Self::Tools { justification, .. }
            | Self::Resources { justification, .. }
            | Self::ProjectContext { justification, .. }
            | Self::Scripts { justification, .. }
            | Self::Connections { justification, .. }
            | Self::Calls { justification, .. }
            | Self::KeyEffects { justification, .. }
            | Self::Dialogs { justification }
            | Self::HostViews { justification } => justification,
        }
    }

    /// The justification, to translate it (`Manifest::localized`).
    pub fn justification_mut(&mut self) -> &mut String {
        match self {
            Self::Network { justification, .. }
            | Self::Credentials { justification, .. }
            | Self::Notifications { justification, .. }
            | Self::Profile { justification, .. }
            | Self::Variables { justification, .. }
            | Self::Storage { justification, .. }
            | Self::OpenUrl { justification, .. }
            | Self::Background { justification, .. }
            | Self::Device { justification, .. }
            | Self::Tools { justification, .. }
            | Self::Resources { justification, .. }
            | Self::ProjectContext { justification, .. }
            | Self::Scripts { justification, .. }
            | Self::Connections { justification, .. }
            | Self::Calls { justification, .. }
            | Self::KeyEffects { justification, .. }
            | Self::Dialogs { justification }
            | Self::HostViews { justification } => justification,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceFamily {
    Keys,
    KeyDisplays,
    Dials,
    TouchStrip,
    Brightness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Supports {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceSupport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceSupport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<Vec<DeviceFamily>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uses: Option<Vec<DeviceFamily>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contributes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<Action>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<Variable>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<Vec<Credential>>,
    #[serde(
        default,
        deserialize_with = "unique_map::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub error_codes: Option<BTreeMap<String, String>>,
    /// Toolbar entries (plugin API 1.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation: Option<Vec<NavigationEntry>>,
    /// Host-rendered views the navigation entries open (plugin API 1.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub views: Option<Vec<View>>,
    /// Icons and backgrounds for the shared libraries (plugin API 1.8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_assets: Option<crate::visual::VisualAssets>,
    /// Status-bar items the app draws from core data (plugin API 1.9,
    /// first-party bundled plugins with `hostViews` only, X8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_items: Option<Vec<StatusItem>>,
    /// Dashboard cards the app draws from core data (plugin API 1.9,
    /// first-party bundled plugins with `hostViews` only, X8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboard_cards: Option<Vec<DashboardCard>>,
    /// The Calls presentation overlay (plugin API 1.16, the bundled Calls
    /// plugin with the `calls` permission only): the pages the host shows
    /// on a device during a call. Placement only: the host decides when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_overlay: Option<crate::calls::CallOverlay>,
    /// The managed Calls layouts, per device capability class (plugin API
    /// 1.16, with `callOverlay`). Data only: the host generates one layout
    /// per connected model from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_templates: Option<Vec<crate::calls::LayoutTemplate>>,
    /// The kinds of server the user can connect (plugin API 1.14,
    /// first-party bundled plugins with `connections` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_types: Option<Vec<crate::connections::ConnectionType>>,
    /// The shapes of the plugin's `records` outputs (plugin API 1.14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_schemas: Option<Vec<crate::connections::RecordSchema>>,
    /// Gesture presets (plugin API 1.10): several of the plugin's own
    /// actions on the gestures of one control at once. Data only: a preset
    /// grants nothing, and each action keeps its own permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gesture_presets: Option<Vec<GesturePreset>>,
}

/// The plugin API level that introduced `contributes.gesturePresets`.
pub const GESTURE_PRESETS_API: ApiLevel = ApiLevel::new(1, 10);

/// Most gesture presets a manifest declares.
pub const MAX_GESTURE_PRESETS: usize = 16;

/// Most gestures one preset assigns.
pub const MAX_PRESET_GESTURES: usize = 6;

/// The gestures a preset may assign (`deckpilot_core::PresetGesture`).
pub const PRESET_GESTURES: [&str; 6] = [
    "click",
    "doubleClick",
    "longPress",
    "release",
    "rotateClockwise",
    "rotateCounterClockwise",
];

/// `contributes.gesturePresets[]` (plugin API 1.10): one Action Library
/// entry that assigns several gestures of a control, each to one of the
/// plugin's own actions with predefined parameters. Registered as
/// `<plugin id>.<preset id>`. Applying it creates ordinary actions and key
/// bindings; nothing of the preset runs or is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GesturePreset {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub category: String,
    /// Whether a control that cannot produce every gesture still takes the
    /// others (default `false`: such a control refuses the preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_partial: Option<bool>,
    pub gestures: Vec<PresetAssignment>,
}

/// One gesture of a [`GesturePreset`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresetAssignment {
    /// One of [`PRESET_GESTURES`].
    pub gesture: String,
    /// The id of one of the plugin's own actions (`contributes.actions[].id`).
    pub action: String,
    /// Over the action's defaults, checked against its parameters.
    #[serde(
        default,
        deserialize_with = "crate::unique_map::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub parameters: Option<BTreeMap<String, ParameterValue>>,
    /// What the gesture does, in words: the name of the action it creates.
    pub label: String,
}

/// A status-bar item the host draws (X8). A closed list: the plugin names
/// one, the app decides what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatusItem {
    /// The active project's key and name.
    ActiveProject,
}

/// A dashboard card the host draws (X8). A closed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DashboardCard {
    /// The active project, with the switcher.
    ActiveProject,
}

impl Contributes {
    /// `visualAssets`, empty when absent.
    pub fn visual_assets(&self) -> &crate::visual::VisualAssets {
        static NONE: crate::visual::VisualAssets = crate::visual::VisualAssets {
            icons: None,
            backgrounds: None,
        };
        self.visual_assets.as_ref().unwrap_or(&NONE)
    }

    pub fn navigation(&self) -> &[NavigationEntry] {
        self.navigation.as_deref().unwrap_or_default()
    }

    pub fn status_items(&self) -> &[StatusItem] {
        self.status_items.as_deref().unwrap_or_default()
    }

    pub fn dashboard_cards(&self) -> &[DashboardCard] {
        self.dashboard_cards.as_deref().unwrap_or_default()
    }

    pub fn views(&self) -> &[View] {
        self.views.as_deref().unwrap_or_default()
    }

    /// The view a navigation entry opens.
    pub fn view_of(&self, entry: &NavigationEntry) -> Option<&View> {
        self.views().iter().find(|v| v.id == entry.view)
    }

    pub fn actions(&self) -> &[Action] {
        self.actions.as_deref().unwrap_or_default()
    }

    /// `gesturePresets`, empty when absent.
    pub fn gesture_presets(&self) -> &[GesturePreset] {
        self.gesture_presets.as_deref().unwrap_or_default()
    }

    pub fn variables(&self) -> &[Variable] {
        self.variables.as_deref().unwrap_or_default()
    }

    pub fn settings(&self) -> &[Setting] {
        self.settings
            .as_ref()
            .and_then(|s| s.fields.as_deref())
            .unwrap_or_default()
    }

    pub fn credentials(&self) -> &[Credential] {
        self.credentials.as_deref().unwrap_or_default()
    }

    /// `connectionTypes`, empty when absent.
    pub fn connection_types(&self) -> &[crate::connections::ConnectionType] {
        self.connection_types.as_deref().unwrap_or_default()
    }

    /// `recordSchemas`, empty when absent.
    pub fn record_schemas(&self) -> &[crate::connections::RecordSchema] {
        self.record_schemas.as_deref().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairSeparator {
    #[serde(rename = "=")]
    Equals,
    #[serde(rename = ":")]
    Colon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodeLanguage {
    Json,
    Text,
    Yaml,
    Markdown,
    /// Plugin API 1.14: a script's source (the Scripts plugin's `check`).
    Javascript,
}

/// The value a parameter accepts: `deckpilot-core`'s `ParameterKind` minus
/// `credential` (not available to plugins), and with `resource` as plugin
/// API 1.9 defines it for first-party bundled plugins (X1). The
/// tag and field names match it, so the JSON maps one to one; the types are
/// mirrored rather than imported to keep this crate free of core.
///
/// Variants without fields are empty structs, not unit variants, so unknown
/// fields next to `type` are refused for them too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum ParameterKind {
    #[serde(rename_all = "camelCase")]
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        multiline: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<u64>,
    },
    Integer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
    },
    Boolean {},
    Choice {
        options: Vec<String>,
    },
    Project {},
    /// Plugin API 1.9, first-party bundled plugins only (X1): a resource
    /// of one of `kinds`, fixed or a role of the active project. The guest
    /// receives an opaque handle with the binding's label, never the path.
    Resource {
        kinds: Vec<ResourceKind>,
    },
    #[serde(rename_all = "camelCase")]
    Lines {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_items: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    Pairs {
        separator: PairSeparator,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_items: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        case_insensitive: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        no_secrets: Option<bool>,
    },
    /// Plugin API 1.14, `deckpilot.scripts` only: a script of the active
    /// profile, by id; the editor offers the profile's scripts.
    Script {},
    #[serde(rename_all = "camelCase")]
    Code {
        language: CodeLanguage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<u64>,
    },
    /// Plugin API 1.14, first-party bundled plugins with `connections`
    /// only: one of the user's connections of one of `types`, picked in
    /// the app. The stored value is the connection's id, never a URL or a
    /// secret, and never a dynamic reference; the host binds the
    /// invocation to exactly that connection.
    Connection {
        types: Vec<String>,
        /// Only connections whose last test found this capability (a key
        /// of what the plugin reports for the connection) are offered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capability: Option<String>,
    },
}

/// The kinds of machine resource a `resource` parameter accepts (X1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    Directory,
    File,
    Application,
    DockerEnvironment,
}

impl ResourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Directory => "directory",
            Self::File => "file",
            Self::Application => "application",
            Self::DockerEnvironment => "dockerEnvironment",
        }
    }
}

/// A literal default value (`$defs/parameterValue`). References and
/// templates are never defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "camelCase",
    try_from = "RawParameterValue"
)]
pub enum ParameterValue {
    Text(String),
    Integer(i64),
    Boolean(bool),
    Choice(String),
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum ValueTag {
    Text,
    Integer,
    Boolean,
    Choice,
}

/// Read through a plain struct: serde's adjacently tagged enums word an
/// unknown field as "invalid value: string …", which is no help to authors.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawParameterValue {
    #[serde(rename = "type")]
    tag: ValueTag,
    value: serde_json::Value,
}

impl TryFrom<RawParameterValue> for ParameterValue {
    type Error = String;

    fn try_from(raw: RawParameterValue) -> Result<Self, String> {
        let value = match (raw.tag, raw.value) {
            (ValueTag::Text, serde_json::Value::String(s)) => Self::Text(s),
            (ValueTag::Choice, serde_json::Value::String(s)) => Self::Choice(s),
            (ValueTag::Boolean, serde_json::Value::Bool(b)) => Self::Boolean(b),
            (ValueTag::Integer, serde_json::Value::Number(n)) if n.as_i64().is_some() => {
                Self::Integer(n.as_i64().unwrap_or_default())
            }
            (tag, _) => {
                let expected = match tag {
                    ValueTag::Text | ValueTag::Choice => "a string",
                    ValueTag::Integer => "a whole number",
                    ValueTag::Boolean => "true or false",
                };
                return Err(format!(
                    "a default of type `{}` needs {expected} as its value",
                    format!("{tag:?}").to_lowercase()
                ));
            }
        };
        Ok(value)
    }
}

/// One parameter of an action (`ParameterSpec`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Parameter {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: ParameterKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<ParameterValue>,
    /// Plugin API 1.14: a picker of values one of the plugin's read-only
    /// internal actions lists (text parameters only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<crate::connections::ParameterOptions>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Portability {
    Portable,
    #[default]
    MachineSpecific,
    Sensitive,
}

/// One plugin setting: a parameter plus how it travels in exports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: ParameterKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<ParameterValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portability: Option<Portability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portability_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<Setting>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputKind {
    #[default]
    Text,
    Integer,
    Boolean,
    Path,
    Url,
    ProjectKey,
    /// Plugin API 1.14: a list of records of `schema` (at most
    /// [`MAX_RECORDS`](crate::MAX_RECORDS) and
    /// [`MAX_RECORDS_BYTES`](crate::MAX_RECORDS_BYTES)). Never shown on a
    /// key.
    Records,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Output {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<OutputKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<bool>,
    /// For a `records` output (plugin API 1.14): the id of one of
    /// `contributes.recordSchemas`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Effect {
    #[default]
    ReadOnly,
    Opens,
    Modifies,
}

/// Workflow node contract (`NodeSpec`). `changesContext` came with plugin
/// API 1.9 and only with a `projectContext` permission that may `select`
/// (first-party bundled plugins, X6).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Node {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs: Option<Vec<Output>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_safe: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancellable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<Effect>,
    /// The action selects a project: a workflow node after it runs in the
    /// project it selected, and a workflow saved without a project scope
    /// changes the active project (the built-in project actions'
    /// contract). Plugin API 1.9, with `projectContext.select` (X6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes_context: Option<bool>,
}

impl Node {
    pub fn effect(&self) -> Effect {
        self.effect.unwrap_or_default()
    }

    /// Schema default: 30 seconds.
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(30_000)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefreshMode {
    OnEvents,
    Every,
}

/// Button-state refresh for keys bound to the action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StateRefresh {
    pub refresh: RefreshMode,
    pub interval_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDevice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<Vec<DeviceFamily>>,
}

/// An action type the plugin contributes; registered as
/// `<plugin id>.<action id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Action {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub parameters: Vec<Parameter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_project: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<Node>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<StateRefresh>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<ActionDevice>,
    /// The controls and inputs the action can be bound to (plugin API
    /// 1.3). Absent: keys only, with press, release, click, double click
    /// and long press (`ActionControls::legacy` in `deckpilot-core`);
    /// `device.requires` never adds a control kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<ActionControls>,
    /// Declared dependencies (by id) this action needs besides the
    /// plugin's required ones, typically optional integrations (plugin API
    /// 1.4): while one is missing or disabled only this action is
    /// unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_dependencies: Option<Vec<String>>,
    /// Optional sub-grants this action needs (plugin API 1.9): grant keys
    /// of [`OPTIONAL_PERMISSIONS`](crate::OPTIONAL_PERMISSIONS) the
    /// manifest declares. A sub-grant an action names here is optional:
    /// the plugin is enabled without it, and while it is not granted only
    /// the actions naming it are unavailable ("needs the permission …").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_permissions: Option<Vec<String>>,
    /// What running the action does to the page or layout a device shows,
    /// for the editor's interactive preview (plugin API 1.7): data only.
    /// The editor moves its own view; the plugin is never called for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_navigation: Option<EditorNavigation>,
    /// What the action suggests for its keys' titles (plugin API 1.8):
    /// data only, the user's own title and look always win.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<ActionTitle>,
    /// Where the action makes sense (plugin API 1.11): some of
    /// [`ACTION_CONTEXTS`], each at most once (`docs/action-contexts.md`).
    /// Absent: all five, as before. Advisory: the app offers the action
    /// where it belongs, and a use elsewhere is reported, never refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contexts: Option<Vec<String>>,
    /// Plugin API 1.14: not in the Action Library, never on a key or a
    /// workflow node. The app (the plugin's screen, its pickers, a
    /// connection test) and the plugin's own parameter `options` invoke
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal: Option<bool>,
}

impl Action {
    /// `internal` (plugin API 1.14).
    pub fn is_internal(&self) -> bool {
        self.internal == Some(true)
    }
}

/// The plugin API level that introduced `contributes.actions[].contexts`.
pub const ACTION_CONTEXTS_API: ApiLevel = ApiLevel::new(1, 11);

/// The contexts `contributes.actions[].contexts` may name (the core's
/// `ActionContext`).
pub const ACTION_CONTEXTS: [&str; 5] = ["key", "gesture", "display", "sequence", "workflow"];

/// The plugin API level that introduced `contributes.actions[].title`.
pub const TITLE_API: ApiLevel = ApiLevel::new(1, 8);

/// The positions `title.position` may name (the core's `TitleAlign`).
pub const TITLE_POSITIONS: [&str; 3] = ["top", "middle", "bottom"];

/// The parts of the look `title.supports` may name (the core's
/// `TitleFeature`).
pub const TITLE_FEATURES: [&str; 6] =
    ["visibility", "position", "font", "style", "color", "layout"];

/// Longest suggested title, in characters (a key label's limit).
pub const MAX_TITLE_DEFAULT: usize = 32;

/// `contributes.actions[].title` (plugin API 1.8): a suggested title, whether
/// the action sets its title while it runs (its state's `label`), a
/// suggested position and the parts of the look the editor offers for its
/// keys. The editor is always DeckPilot's own; a plugin cannot replace it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionTitle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports: Option<Vec<String>>,
}

/// The plugin API level that introduced `contributes.actions[].editorNavigation`.
pub const EDITOR_NAVIGATION_API: ApiLevel = ApiLevel::new(1, 7);

/// The operations `editorNavigation.operation` may name, and whether each
/// takes a `targetParameter`. The same allowlist as
/// `deckpilot_core::NavigationOperation`.
pub const EDITOR_NAVIGATION_OPERATIONS: [(&str, bool); 6] = [
    ("folder.open", true),
    ("folder.back", false),
    ("page.next", false),
    ("page.previous", false),
    ("layout.switch", true),
    ("layout.back", false),
];

/// `contributes.actions[].editorNavigation` (plugin API 1.7): which
/// allowlisted navigation the action performs, and which of its own text
/// parameters holds the target (a page id for `folder.open`, a layout id
/// for `layout.switch`, optionally with `pageParameter`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditorNavigation {
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_parameter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_parameter: Option<String>,
}

/// Most inputs an action may declare for one control kind (the core's
/// `MAX_INPUTS_PER_KIND`).
pub const MAX_INPUTS_PER_KIND: usize = 8;

/// `contributes.actions[].controls`: per control kind, the inputs the
/// action can be bound to, e.g. `{"key": ["press", "click"], "encoder":
/// ["rotate-clockwise"]}`. A kind that is absent is not supported. The
/// same shape as `deckpilot_core::ActionControls`; the lists keep their
/// order (and any repeated input) so validation can report them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActionControls {
    #[serde(deserialize_with = "unique_map::deserialize_keyed")]
    pub bindings: BTreeMap<ControlKind, Vec<InputCapability>>,
}

impl ActionControls {
    /// The declaration as sets, the form the agent registers.
    pub fn as_sets(&self) -> BTreeMap<ControlKind, BTreeSet<InputCapability>> {
        self.bindings
            .iter()
            .map(|(kind, inputs)| (*kind, inputs.iter().copied().collect()))
            .collect()
    }
}

/// The plugin API level that introduced `controls`, `navigation` and
/// `views`.
pub const NAVIGATION_API: ApiLevel = ApiLevel::new(1, 3);

/// The plugin API level that introduced `contributes.views[].context`.
pub const VIEW_CONTEXT_API: ApiLevel = ApiLevel::new(1, 4);

/// The plugin API level that introduced the `dialogs` permission
/// (`dialog.open`).
pub const DIALOGS_API: ApiLevel = ApiLevel::new(1, 5);

/// The plugin API level of the privileged kinds only first-party bundled
/// plugins may declare (`docs/marketplace/module-migration.md` §7, X1 to
/// X12): the `tools`, `resources`, `projectContext` and `hostViews`
/// permissions, `openUrl.fromParams`, `resource` parameters, the view
/// kinds `workflows` and `projects`, `contributes.statusItems` and
/// `contributes.dashboardCards`.
pub const PRIVILEGED_API: ApiLevel = ApiLevel::new(1, 9);

/// Most `contributes.navigation` entries.
pub const MAX_NAVIGATION_ENTRIES: usize = 4;
/// Most `contributes.views`.
pub const MAX_VIEWS: usize = 8;
/// Longest navigation label, in characters.
pub const MAX_NAVIGATION_LABEL: usize = 24;
/// Longest navigation entry and view id.
pub const MAX_NAVIGATION_ID: usize = 32;

/// One entry the plugin adds to the app's toolbar (plugin API 1.3). It
/// opens a host-rendered view; the plugin ships no UI code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavigationEntry {
    pub id: String,
    pub label: String,
    pub icon: NavigationIcon,
    /// The id of one of `contributes.views`.
    pub view: String,
}

/// A navigation icon: one file for both themes, or one per theme (at least
/// one of them). Files are package-relative PNG, WebP or SVG under
/// `assets/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NavigationIcon {
    Single(String),
    Themed(ThemedIcon),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThemedIcon {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<String>,
}

/// The theme an icon is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IconTheme {
    Light,
    Dark,
}

impl NavigationIcon {
    /// The file for `theme`: the theme's own, else the other theme's.
    pub fn file(&self, theme: IconTheme) -> Option<&str> {
        match self {
            Self::Single(path) => Some(path),
            Self::Themed(ThemedIcon { light, dark }) => match theme {
                IconTheme::Light => light.as_deref().or(dark.as_deref()),
                IconTheme::Dark => dark.as_deref().or(light.as_deref()),
            },
        }
    }

    /// Every file the icon names, with its field (`""` for a single file,
    /// `light`, `dark`).
    pub fn files(&self) -> Vec<(&'static str, &str)> {
        match self {
            Self::Single(path) => vec![("", path.as_str())],
            Self::Themed(ThemedIcon { light, dark }) => [("light", light), ("dark", dark)]
                .into_iter()
                .filter_map(|(field, path)| Some((field, path.as_deref()?)))
                .collect(),
        }
    }
}

/// What a view shows. Host-rendered only: no HTML, URLs or plugin code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewKind {
    /// The plugin's variables, live.
    Variables,
    /// The Action Library filtered to the plugin's actions.
    Actions,
    /// The plugin's configuration page.
    Settings,
    /// The app's Workflows screen (plugin API 1.9, `hostViews`, X8).
    Workflows,
    /// The app's Projects screen (plugin API 1.9, `hostViews`, X8).
    Projects,
    /// The app's Scripts page (plugin API 1.14, `hostViews`,
    /// `deckpilot.scripts` only).
    Scripts,
}

impl ViewKind {
    /// The name in manifests and over IPC.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Variables => "variables",
            Self::Actions => "actions",
            Self::Settings => "settings",
            Self::Workflows => "workflows",
            Self::Projects => "projects",
            Self::Scripts => "scripts",
        }
    }

    /// Whether the view is one of the app's own screens a first-party
    /// plugin activates (`hostViews`).
    pub fn is_host_view(self) -> bool {
        matches!(self, Self::Workflows | Self::Projects | Self::Scripts)
    }
}

/// What a view works on (plugin API 1.4), and so which of the app's
/// toolbar selectors it shows: the device, the profile being edited, both
/// or neither. It changes only the app's own chrome: the plugin is given
/// no device or profile data for it, and it grants no permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ViewContext {
    /// Neither (the default).
    #[default]
    #[serde(rename = "none")]
    None,
    #[serde(rename = "device")]
    Device,
    #[serde(rename = "profile")]
    Profile,
    #[serde(rename = "device+profile")]
    DeviceProfile,
}

impl ViewContext {
    /// The name in manifests and over IPC.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Device => "device",
            Self::Profile => "profile",
            Self::DeviceProfile => "device+profile",
        }
    }
}

/// A view a navigation entry opens (plugin API 1.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct View {
    pub id: String,
    pub kind: ViewKind,
    /// Which toolbar selectors the view shows (plugin API 1.4); `none`
    /// when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ViewContext>,
}

impl View {
    /// [`View::context`], `none` when absent.
    pub fn context(&self) -> ViewContext {
        self.context.unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariableValueKind {
    String,
    Integer,
    Boolean,
    Json,
    /// Plugin API 1.12, host sources only: one object of a shape
    /// (`{"type": "object", "shape": "repository"}`).
    Object,
    /// Plugin API 1.12, host sources only: objects of a shape by key
    /// (`{"type": "map", "of": "repository"}`).
    Map,
}

/// The shapes of structured variable values (plugin API 1.12): the
/// core's closed list (`deckpilot_core::variables::Shape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VariableShape {
    Repository,
}

impl VariableShape {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Repository => "repository",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableValueType {
    #[serde(rename = "type")]
    pub kind: VariableValueKind,
    /// The shape of an `object` (plugin API 1.12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<VariableShape>,
    /// The shape of a `map`'s objects (plugin API 1.12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<VariableShape>,
}

impl VariableValueType {
    /// Whether the type is `object` or `map`: never published by a
    /// plugin, only a host source's.
    pub fn is_structured(&self) -> bool {
        matches!(
            self.kind,
            VariableValueKind::Object | VariableValueKind::Map
        )
    }
}

/// The plugin API level that introduced structured variables and the
/// repository host sources (`host:project.repositories`,
/// `host:project.repository`).
pub const REPOSITORY_VARIABLES_API: ApiLevel = ApiLevel::new(1, 12);

/// The plugin API level that introduced the capability operation
/// `repository.open`, which opens a repository of a project in its IDE
/// (`docs/marketplace/sdk/capabilities.md`). The manifest declares nothing
/// new for it: it rides on the `resources` permission with `open`, and
/// the agent passes it to the broker only for a manifest of `^1.13` or
/// later, so an older manifest's `resources:open` never reaches it.
pub const REPOSITORY_OPEN_API: ApiLevel = ApiLevel::new(1, 13);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariableScope {
    Machine,
    Profile,
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariableRequirement {
    Project,
}

/// A variable the plugin publishes, as `plugins.<ns>.<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Variable {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub value_type: VariableValueType,
    pub scope: VariableScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<Vec<VariableRequirement>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<bool>,
    /// Plugin API 1.9, first-party bundled plugins with `projectContext`
    /// only (X7): the host computes and publishes the value from the
    /// project in the context; the plugin never writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<VariableHostSource>,
}

/// Where the host takes a host-published variable's value from (X7):
/// the id, key or name of the project in the context (plugin API 1.9),
/// and its repositories (plugin API 1.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VariableHostSource {
    #[serde(rename = "host:project.id")]
    ProjectId,
    #[serde(rename = "host:project.key")]
    ProjectKey,
    #[serde(rename = "host:project.name")]
    ProjectName,
    /// Every repository of the project, by key (`map<repository>`). Plugin
    /// API 1.12.
    #[serde(rename = "host:project.repositories")]
    ProjectRepositories,
    /// The project's default repository (`object<repository>`, decision
    /// OD-3). Plugin API 1.12.
    #[serde(rename = "host:project.repository")]
    ProjectRepository,
}

impl VariableHostSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProjectId => "host:project.id",
            Self::ProjectKey => "host:project.key",
            Self::ProjectName => "host:project.name",
            Self::ProjectRepositories => "host:project.repositories",
            Self::ProjectRepository => "host:project.repository",
        }
    }

    /// The value type a variable with this source declares.
    pub fn value_type(self) -> VariableValueType {
        let (kind, shape, of) = match self {
            Self::ProjectId | Self::ProjectKey | Self::ProjectName => {
                (VariableValueKind::String, None, None)
            }
            Self::ProjectRepositories => (
                VariableValueKind::Map,
                None,
                Some(VariableShape::Repository),
            ),
            Self::ProjectRepository => (
                VariableValueKind::Object,
                Some(VariableShape::Repository),
                None,
            ),
        };
        VariableValueType { kind, shape, of }
    }

    /// The plugin API level that introduced the source.
    pub fn api(self) -> ApiLevel {
        match self {
            Self::ProjectId | Self::ProjectKey | Self::ProjectName => PRIVILEGED_API,
            Self::ProjectRepositories | Self::ProjectRepository => REPOSITORY_VARIABLES_API,
        }
    }

    /// How the type is written in a manifest, for messages.
    pub fn type_name(self) -> &'static str {
        match self {
            Self::ProjectId | Self::ProjectKey | Self::ProjectName => "a string",
            Self::ProjectRepositories => "`{\"type\": \"map\", \"of\": \"repository\"}`",
            Self::ProjectRepository => "`{\"type\": \"object\", \"shape\": \"repository\"}`",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CredentialScheme {
    Bearer,
    Basic,
    Header,
    Query,
}

/// A secret slot the user fills; the plugin only ever holds a handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Credential {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The only hosts the secret is ever sent to (besides the user origin
    /// below). May be empty only with `user_origin`.
    pub hosts: Vec<String>,
    /// The setting of a user-origin slot (G2): the secret is also sent to
    /// the origin the user entered there, once they consented to it, and
    /// nowhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_origin: Option<String>,
    pub schemes: Vec<CredentialScheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_url: Option<String>,
}
