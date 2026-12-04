//! Normalized grants (architecture section 5.4) and the permission diff of
//! an update (section 13.2).
//!
//! A manifest's permissions become one [`GrantKey`] per normalized grant:
//! per host for `network` and `openUrl`, per ref for `credentials`, per
//! read entry for `variables`, one key for each other kind (two for
//! `device`, one extra for `privateNetwork`). Plugin API 1.9's privileged
//! kinds (first-party bundled plugins only) are one key per tool and
//! sub-grant (`tools:git`, `tools:git:network`, `tools:docker`,
//! `tools:docker:modify`), `resources` with `resources:paths` and
//! `resources:open`, `openUrl:from-params`, `projectContext` with
//! `projectContext:select`, and `hostViews`. Consent is stored per
//! (plugin, key), never per version.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use deckpilot_plugin_manifest::{
    CredentialScheme, HttpMethod, Manifest, Permission, PermissionKind, ProfileScope,
    ToolExecutable,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The key of the `privateNetwork` grant (no host has a name without a dot).
pub const PRIVATE_NETWORK_KEY: &str = "private-network";

/// The key of the `openUrl.fromParams` grant, `openUrl:from-params` (plugin
/// API 1.9, X5; no host has a name without a dot).
pub const OPEN_URL_FROM_PARAMS_KEY: &str = "from-params";

/// The key of the `openUrl.connections` grant, `openUrl:connections`
/// (plugin API 1.14): pages on the web origin of a connection the
/// invocation is bound to. No host has a name without a dot.
pub const OPEN_URL_CONNECTIONS_KEY: &str = "connections";
/// The key of the `calls:control` sub-grant (plugin API 1.16).
pub const CALLS_CONTROL_KEY: &str = "control";

pub(crate) const ALL_METHODS: [HttpMethod; 6] = [
    HttpMethod::Get,
    HttpMethod::Head,
    HttpMethod::Post,
    HttpMethod::Put,
    HttpMethod::Patch,
    HttpMethod::Delete,
];

const KINDS: [PermissionKind; 18] = [
    PermissionKind::Network,
    PermissionKind::Credentials,
    PermissionKind::Notifications,
    PermissionKind::Profile,
    PermissionKind::Variables,
    PermissionKind::Storage,
    PermissionKind::OpenUrl,
    PermissionKind::Background,
    PermissionKind::Device,
    PermissionKind::Dialogs,
    PermissionKind::Tools,
    PermissionKind::Resources,
    PermissionKind::ProjectContext,
    PermissionKind::HostViews,
    PermissionKind::Scripts,
    PermissionKind::Connections,
    PermissionKind::Calls,
    PermissionKind::KeyEffects,
];

pub(crate) fn parse_kind(text: &str) -> Option<PermissionKind> {
    KINDS.into_iter().find(|kind| kind.as_str() == text)
}

/// One normalized grant: the permission kind and its key (a host, a
/// credential ref, a variable entry, `state`/`icons` for `device`,
/// [`PRIVATE_NETWORK_KEY`], or empty for kinds with a single grant).
///
/// Written as `kind` or `kind:key` (`network:api.github.com`). It never
/// holds a secret, so it is what the audit log records as the target.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GrantKey {
    pub kind: PermissionKind,
    pub key: String,
}

impl GrantKey {
    pub fn new(kind: PermissionKind, key: impl Into<String>) -> Self {
        Self {
            kind,
            key: key.into(),
        }
    }

    /// Whether only a first-party plugin shipped inside the app may hold
    /// it (plugin API 1.9's privileged kinds, X12): the manifest rules
    /// refuse them for every other package, and the store refuses to
    /// install or grant them from any other source.
    pub fn is_first_party_only(&self) -> bool {
        self.kind.is_first_party_only()
            || (self.kind == PermissionKind::OpenUrl
                && (self.key == OPEN_URL_FROM_PARAMS_KEY || self.key == OPEN_URL_CONNECTIONS_KEY))
    }
}

impl fmt::Display for GrantKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.key.is_empty() {
            f.write_str(self.kind.as_str())
        } else {
            write!(f, "{}:{}", self.kind.as_str(), self.key)
        }
    }
}

impl FromStr for GrantKey {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (kind, key) = text.split_once(':').unwrap_or((text, ""));
        let kind =
            parse_kind(kind).ok_or_else(|| format!("unknown permission kind in {text:?}"))?;
        Ok(Self::new(kind, key))
    }
}

impl Serialize for GrantKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for GrantKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// What a grant allows, beyond its key (`grant_json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum GrantScope {
    /// A `network` host with its methods (all methods when the manifest
    /// lists none).
    Host {
        methods: Vec<HttpMethod>,
    },
    PrivateNetwork,
    /// A user-origin slot of the `network` permission (G2), keyed
    /// `network:user-origin:<setting>`: the plugin may ask the user for
    /// consent to an origin they enter there, with these methods, a path
    /// prefix (`path_prefix`) and a private network (`private_network`)
    /// if the slot allows them. The origin itself is consented to when the
    /// user saves it (`plugin_user_origins`).
    #[serde(rename_all = "camelCase")]
    UserOriginSlot {
        methods: Vec<HttpMethod>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        path_prefix: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        private_network: bool,
    },
    /// A credential ref, with the hosts and schemes of its slot, and the
    /// origin setting it is also sent to (G2).
    #[serde(rename_all = "camelCase")]
    Credential {
        hosts: Vec<String>,
        schemes: Vec<CredentialScheme>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_origin: Option<String>,
    },
    Notifications,
    Profile {
        read: Vec<ProfileScope>,
    },
    /// A `variables.read` entry.
    Variable,
    #[serde(rename_all = "camelCase")]
    Storage {
        quota_kb: u64,
    },
    /// An `openUrl` host, or (keyed `openUrl:user-origin:<setting>`) the
    /// server the user entered in an origin setting and allowed.
    OpenUrl,
    #[serde(rename_all = "camelCase")]
    Background {
        min_interval_seconds: u64,
    },
    DeviceState,
    DeviceIcons,
    /// Standard dialogs drawn by DeckPilot (plugin API 1.5).
    Dialogs,
    /// `tools:<git|docker>` (plugin API 1.9, X3): the declared
    /// subcommands, each with its declared options, of the host's policy.
    Tool {
        subcommands: BTreeMap<String, Vec<String>>,
    },
    /// `tools:git:network`: `ls-remote` with the user's SSH identity.
    ToolNetwork,
    /// `tools:docker:modify`: starting, stopping and restarting.
    ToolModify,
    /// `resources`: `resource.resolve` of roles, labels only (X2).
    Resources,
    /// `resources:paths`: the bound path with a resolved handle (X2).
    ResourcePaths,
    /// `resources:open`: opening a bound location in a bound application
    /// (X4).
    ResourceOpen,
    /// `openUrl:from-params`: the literal URL of the invocation's own
    /// parameter (X5).
    OpenUrlFromParams,
    /// `projectContext`: the active profile's projects and the active one
    /// (X6).
    ProjectRead,
    /// `projectContext:select`: switching the active project (X6).
    ProjectSelect,
    /// `hostViews`: the app's own views, status items and cards (X8).
    HostViews,
    /// `scripts` (plugin API 1.14): the Scripts bridge's ceiling; what one
    /// script may do is that script's own grant.
    Scripts {
        fs: bool,
        process: bool,
        shell: bool,
    },
    /// `connections` (plugin API 1.14, first-party bundled plugins only):
    /// the plugin may be offered connections of these types, each one
    /// created and consented to by the user in the app, sending at most
    /// these methods, on a private network only when `private_network`.
    /// High tier: a credential channel, never derived.
    #[serde(rename_all = "camelCase")]
    Connections {
        types: Vec<String>,
        methods: Vec<HttpMethod>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        private_network: bool,
    },
    /// `calls` (plugin API 1.16): the focused call's sanitised state
    /// (`call.state`), keyed `calls` and shown as `calls:observe`.
    CallsObserve,
    /// `calls:control` (plugin API 1.16): asking the host to control the
    /// focused call (`call.control`), consented to on its own.
    CallsControl,
    /// `keyEffects` (plugin API 1.15): temporary effects DeckPilot draws on
    /// the keys `scope` reaches. Its tier follows the scope: the key that
    /// started the run is low, the rest of its layout medium, any key high.
    /// A wider scope in an update is an escalation.
    KeyEffects {
        scope: deckpilot_plugin_manifest::KeyEffectsScope,
    },
}

/// The consent tier of a grant (architecture section 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Low,
    Medium,
    High,
}

impl GrantScope {
    pub fn tier(&self) -> Tier {
        match self {
            Self::Credential { .. }
            | Self::PrivateNetwork
            | Self::UserOriginSlot {
                private_network: true,
                ..
            }
            // Plugin API 1.9 (module-migration.md §7): process execution,
            // launching programs and switching the project are always
            // asked for, never derived.
            | Self::Tool { .. }
            | Self::ToolNetwork
            | Self::ToolModify
            | Self::ResourceOpen
            | Self::ProjectSelect
            | Self::Scripts { .. }
            // Plugin API 1.14: every connection is a server and a secret.
            | Self::Connections { .. }
            // Plugin API 1.16: controlling the user's calls is always
            // asked for, never derived.
            | Self::CallsControl
            // Plugin API 1.15: any key of any device.
            | Self::KeyEffects {
                scope: deckpilot_plugin_manifest::KeyEffectsScope::Devices,
            } => Tier::High,
            Self::Notifications
            | Self::Storage { .. }
            | Self::DeviceState
            | Self::DeviceIcons
            | Self::HostViews
            // Plugin API 1.15: only the key that started the run.
            | Self::KeyEffects {
                scope: deckpilot_plugin_manifest::KeyEffectsScope::Trigger,
            } => Tier::Low,
            Self::Host { .. }
            | Self::UserOriginSlot { .. }
            | Self::Profile { .. }
            | Self::Variable
            | Self::OpenUrl
            | Self::Background { .. }
            | Self::Dialogs
            | Self::Resources
            | Self::ResourcePaths
            | Self::OpenUrlFromParams
            | Self::ProjectRead
            | Self::CallsObserve
            // Plugin API 1.15: the keys of the trigger's layout.
            | Self::KeyEffects {
                scope: deckpilot_plugin_manifest::KeyEffectsScope::Layout,
            } => Tier::Medium,
        }
    }

    /// Whether `self` allows at least everything `other` allows.
    pub fn covers(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Host { methods: old }, Self::Host { methods: new }) => is_subset(new, old),
            (
                Self::UserOriginSlot {
                    methods: old,
                    path_prefix: old_path,
                    private_network: old_private,
                },
                Self::UserOriginSlot {
                    methods: new,
                    path_prefix: new_path,
                    private_network: new_private,
                },
            ) => is_subset(new, old) && (!new_path || *old_path) && (!new_private || *old_private),
            (
                Self::Credential {
                    hosts: old_hosts,
                    schemes: old_schemes,
                    user_origin: old_origin,
                },
                Self::Credential {
                    hosts: new_hosts,
                    schemes: new_schemes,
                    user_origin: new_origin,
                },
            ) => {
                // Bound to an origin setting it was not bound to before:
                // the secret may go somewhere new.
                (new_origin.is_none() || new_origin == old_origin)
                    && is_subset(new_schemes, old_schemes)
                    && new_hosts
                        .iter()
                        .all(|host| old_hosts.iter().any(|old| host_covers(old, host)))
            }
            (Self::Profile { read: old }, Self::Profile { read: new }) => is_subset(new, old),
            // A new type, method or private network is an escalation.
            (
                Self::Connections {
                    types: old_types,
                    methods: old_methods,
                    private_network: old_private,
                },
                Self::Connections {
                    types: new_types,
                    methods: new_methods,
                    private_network: new_private,
                },
            ) => {
                is_subset(new_types, old_types)
                    && is_subset(new_methods, old_methods)
                    && (!new_private || *old_private)
            }
            // Every subcommand, with every option, was covered before.
            (Self::Tool { subcommands: old }, Self::Tool { subcommands: new }) => {
                new.iter().all(|(name, options)| {
                    old.get(name)
                        .is_some_and(|granted| is_subset(options, granted))
                })
            }
            (Self::Storage { quota_kb: old }, Self::Storage { quota_kb: new }) => new <= old,
            (Self::KeyEffects { scope: old }, Self::KeyEffects { scope: new }) => new <= old,
            // The Scripts bridge's ceiling covers a narrower one.
            (
                Self::Scripts {
                    fs: old_fs,
                    process: old_process,
                    shell: old_shell,
                },
                Self::Scripts {
                    fs: new_fs,
                    process: new_process,
                    shell: new_shell,
                },
            ) => {
                (!new_fs || *old_fs) && (!new_process || *old_process) && (!new_shell || *old_shell)
            }
            (
                Self::Background {
                    min_interval_seconds: old,
                },
                Self::Background {
                    min_interval_seconds: new,
                },
            ) => new >= old,
            (a, b) => a == b,
        }
    }

    /// The broader of two declarations of the same key.
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Host { methods: a }, Self::Host { methods: b }) => Self::Host {
                methods: union(a, b),
            },
            (Self::Profile { read: a }, Self::Profile { read: b }) => {
                Self::Profile { read: union(a, b) }
            }
            (Self::Storage { quota_kb: a }, Self::Storage { quota_kb: b }) => {
                Self::Storage { quota_kb: a.max(b) }
            }
            (Self::KeyEffects { scope: a }, Self::KeyEffects { scope: b }) => {
                Self::KeyEffects { scope: a.max(b) }
            }
            (
                Self::Background {
                    min_interval_seconds: a,
                },
                Self::Background {
                    min_interval_seconds: b,
                },
            ) => Self::Background {
                min_interval_seconds: a.min(b),
            },
            (a, _) => a,
        }
    }
}

fn is_subset<T: PartialEq>(small: &[T], big: &[T]) -> bool {
    small.iter().all(|item| big.contains(item))
}

fn union<T: Ord>(a: Vec<T>, b: Vec<T>) -> Vec<T> {
    a.into_iter()
        .chain(b)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn sorted<T: Ord + Clone>(items: &[T]) -> Vec<T> {
    items
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Whether the host pattern `pattern` (`api.example.com`,
/// `*.example.com`, optionally with `:port`) matches every host `host`
/// matches.
pub fn host_covers(pattern: &str, host: &str) -> bool {
    let (pattern_name, pattern_port) = split_port(pattern);
    let (host_name, host_port) = split_port(host);
    if pattern_port != host_port {
        return false;
    }
    if pattern_name == host_name {
        return true;
    }
    pattern_name
        .strip_prefix('*')
        .is_some_and(|suffix| suffix.starts_with('.') && host_name.ends_with(suffix))
}

fn split_port(host: &str) -> (&str, Option<&str>) {
    match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    }
}

/// Whether the `variables.read` entry `pattern` (an id or `prefix.*`)
/// reads every variable `entry` reads.
pub fn variable_covers(pattern: &str, entry: &str) -> bool {
    if pattern == entry {
        return true;
    }
    pattern
        .strip_suffix('*')
        .is_some_and(|prefix| prefix.ends_with('.') && entry.starts_with(prefix))
}

/// Whether a stored grant for `old` also covers the declared key `new`
/// (same kind; a wildcard host or variable prefix).
fn key_covers(old: &GrantKey, new: &GrantKey) -> bool {
    if old.kind != new.kind {
        return false;
    }
    let special = |key: &GrantKey| {
        key.key == PRIVATE_NETWORK_KEY
            || key.key == OPEN_URL_FROM_PARAMS_KEY
            || key.key == OPEN_URL_CONNECTIONS_KEY
            || crate::origins::user_origin_setting(key).is_some()
            || crate::origins::open_url_user_origin_setting(key).is_some()
    };
    match old.kind {
        PermissionKind::Network | PermissionKind::OpenUrl if !special(old) && !special(new) => {
            host_covers(&old.key, &new.key)
        }
        PermissionKind::Variables => variable_covers(&old.key, &new.key),
        _ => old.key == new.key,
    }
}

/// The normalized grants a manifest declares, and which of them are
/// optional: the sub-grants its actions name in `requiresPermissions`
/// (plugin API 1.9). Enabling needs every other one; while an optional one
/// is not granted only the actions naming it are unavailable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantSet(BTreeMap<GrantKey, GrantScope>, BTreeSet<GrantKey>);

impl GrantSet {
    pub fn from_manifest(manifest: &Manifest) -> Self {
        let mut set = Self::declared(manifest);
        set.1 = manifest
            .optional_permissions()
            .into_iter()
            .filter_map(|key| key.parse::<GrantKey>().ok())
            .filter(|key| set.0.contains_key(key))
            .collect();
        set
    }

    /// Whether enabling can do without `key` (`requiresPermissions`).
    pub fn is_optional(&self, key: &GrantKey) -> bool {
        self.1.contains(key)
    }

    /// The optional keys ([`GrantSet::is_optional`]).
    pub fn optional(&self) -> impl Iterator<Item = &GrantKey> {
        self.1.iter()
    }

    fn declared(manifest: &Manifest) -> Self {
        let mut set = Self::default();
        for permission in &manifest.permissions {
            match permission {
                Permission::Network {
                    hosts,
                    methods,
                    private_network,
                    user_origins,
                    ..
                } => {
                    set.insert_user_origin_slots(
                        user_origins.as_deref().unwrap_or_default(),
                        methods.as_deref(),
                    );
                    let methods = methods.as_deref().map_or(ALL_METHODS.to_vec(), sorted);
                    for host in hosts {
                        set.insert(
                            GrantKey::new(PermissionKind::Network, host.clone()),
                            GrantScope::Host {
                                methods: methods.clone(),
                            },
                        );
                    }
                    if *private_network == Some(true) {
                        set.insert(
                            GrantKey::new(PermissionKind::Network, PRIVATE_NETWORK_KEY),
                            GrantScope::PrivateNetwork,
                        );
                    }
                }
                Permission::Credentials { refs, .. } => set.insert_credentials(manifest, refs),
                Permission::Notifications { .. } => set.insert(
                    GrantKey::new(PermissionKind::Notifications, ""),
                    GrantScope::Notifications,
                ),
                Permission::Profile { read, .. } => set.insert(
                    GrantKey::new(PermissionKind::Profile, ""),
                    GrantScope::Profile { read: sorted(read) },
                ),
                Permission::Variables { read, .. } => {
                    for entry in read {
                        set.insert(
                            GrantKey::new(PermissionKind::Variables, entry.clone()),
                            GrantScope::Variable,
                        );
                    }
                }
                Permission::Storage { quota_kb, .. } => set.insert(
                    GrantKey::new(PermissionKind::Storage, ""),
                    GrantScope::Storage {
                        quota_kb: *quota_kb,
                    },
                ),
                Permission::OpenUrl { hosts, .. } => {
                    // `fromParams` (plugin API 1.9) is one of the
                    // privileged grants.
                    set.insert_privileged(permission);
                    for host in hosts {
                        set.insert(
                            GrantKey::new(PermissionKind::OpenUrl, host.clone()),
                            GrantScope::OpenUrl,
                        );
                    }
                    // Pages on a server the user enters: one grant per
                    // origin setting, which follows the consent to the
                    // exact server (`plugin_user_origins`).
                    for setting in permission.open_url_user_origins() {
                        set.insert(
                            crate::origins::open_url_user_origin_key(setting),
                            GrantScope::OpenUrl,
                        );
                    }
                    // Pages on the web origin of a connection the
                    // invocation is bound to (plugin API 1.14).
                    if permission.opens_connections() {
                        set.insert(
                            GrantKey::new(PermissionKind::OpenUrl, OPEN_URL_CONNECTIONS_KEY),
                            GrantScope::OpenUrl,
                        );
                    }
                }
                Permission::Background {
                    min_interval_seconds,
                    ..
                } => set.insert(
                    GrantKey::new(PermissionKind::Background, ""),
                    GrantScope::Background {
                        min_interval_seconds: *min_interval_seconds,
                    },
                ),
                Permission::Dialogs { .. } => set.insert(
                    GrantKey::new(PermissionKind::Dialogs, ""),
                    GrantScope::Dialogs,
                ),
                Permission::KeyEffects { scope, .. } => set.insert_key_effects(*scope),
                Permission::Tools { .. }
                | Permission::Resources { .. }
                | Permission::ProjectContext { .. }
                | Permission::HostViews { .. }
                | Permission::Scripts { .. }
                | Permission::Calls { .. } => set.insert_privileged(permission),
                // Plugin API 1.14: one grant for being offered connections;
                // each connection is then the user's own consent to its
                // server (`plugin_connections`), passed to the broker
                // only while this grant holds.
                Permission::Connections { .. } => set.insert_connections(permission),
                Permission::Device { state, icons, .. } => set.insert_device(*state, *icons),
            }
        }
        set
    }

    /// `connections` (plugin API 1.14): its types, methods and private
    /// network.
    fn insert_connections(&mut self, permission: &Permission) {
        if let Permission::Connections {
            types,
            private_network,
            ..
        } = permission
        {
            self.insert(
                GrantKey::new(PermissionKind::Connections, ""),
                GrantScope::Connections {
                    types: sorted(types),
                    methods: sorted(&permission.connection_methods()),
                    private_network: *private_network == Some(true),
                },
            );
        }
    }

    /// `keyEffects` (plugin API 1.15): one key, its scope.
    fn insert_key_effects(&mut self, scope: deckpilot_plugin_manifest::KeyEffectsScope) {
        self.insert(
            GrantKey::new(PermissionKind::KeyEffects, ""),
            GrantScope::KeyEffects { scope },
        );
    }

    /// `device:state` and `device:icons`, each when set.
    fn insert_device(&mut self, state: Option<bool>, icons: Option<bool>) {
        if state == Some(true) {
            self.insert(
                GrantKey::new(PermissionKind::Device, "state"),
                GrantScope::DeviceState,
            );
        }
        if icons == Some(true) {
            self.insert(
                GrantKey::new(PermissionKind::Device, "icons"),
                GrantScope::DeviceIcons,
            );
        }
    }

    /// Plugin API 1.9's kinds (first-party bundled plugins only): one key
    /// per tool and sub-grant, `resources` with `paths` and `open`,
    /// `projectContext` with `select`, `hostViews`, and
    /// `openUrl:from-params`.
    fn insert_privileged(&mut self, permission: &Permission) {
        match permission {
            Permission::Tools { tools, .. } => {
                for tool in tools {
                    self.insert_tool(tool);
                }
            }
            Permission::Resources { paths, open, .. } => {
                self.insert(
                    GrantKey::new(PermissionKind::Resources, ""),
                    GrantScope::Resources,
                );
                if *paths == Some(true) {
                    self.insert(
                        GrantKey::new(PermissionKind::Resources, "paths"),
                        GrantScope::ResourcePaths,
                    );
                }
                if *open == Some(true) {
                    self.insert(
                        GrantKey::new(PermissionKind::Resources, "open"),
                        GrantScope::ResourceOpen,
                    );
                }
            }
            Permission::ProjectContext { select, .. } => {
                self.insert(
                    GrantKey::new(PermissionKind::ProjectContext, ""),
                    GrantScope::ProjectRead,
                );
                if *select == Some(true) {
                    self.insert(
                        GrantKey::new(PermissionKind::ProjectContext, "select"),
                        GrantScope::ProjectSelect,
                    );
                }
            }
            Permission::HostViews { .. } => self.insert(
                GrantKey::new(PermissionKind::HostViews, ""),
                GrantScope::HostViews,
            ),
            Permission::Scripts {
                fs, process, shell, ..
            } => self.insert(
                GrantKey::new(PermissionKind::Scripts, ""),
                GrantScope::Scripts {
                    fs: *fs == Some(true),
                    process: *process == Some(true),
                    shell: *shell == Some(true),
                },
            ),
            Permission::Calls { control, .. } => {
                self.insert(
                    GrantKey::new(PermissionKind::Calls, ""),
                    GrantScope::CallsObserve,
                );
                if *control == Some(true) {
                    self.insert(
                        GrantKey::new(PermissionKind::Calls, CALLS_CONTROL_KEY),
                        GrantScope::CallsControl,
                    );
                }
            }
            Permission::OpenUrl {
                from_params: Some(true),
                ..
            } => self.insert(
                GrantKey::new(PermissionKind::OpenUrl, OPEN_URL_FROM_PARAMS_KEY),
                GrantScope::OpenUrlFromParams,
            ),
            _ => {}
        }
    }

    /// `tools:<tool>` with its subcommands and options, and the tool's
    /// sub-grant (`tools:git:network`, `tools:docker:modify`) when it
    /// declares it, each consented to on its own.
    fn insert_tool(&mut self, tool: &deckpilot_plugin_manifest::ToolDeclaration) {
        let name = tool.executable.as_str();
        let subcommands = tool
            .subcommands
            .iter()
            .map(|s| (s.name.clone(), sorted(s.options())))
            .collect();
        self.insert(
            GrantKey::new(PermissionKind::Tools, name),
            GrantScope::Tool { subcommands },
        );
        match tool.executable {
            ToolExecutable::Git if tool.network() => self.insert(
                GrantKey::new(PermissionKind::Tools, format!("{name}:network")),
                GrantScope::ToolNetwork,
            ),
            ToolExecutable::Docker if tool.modify() => self.insert(
                GrantKey::new(PermissionKind::Tools, format!("{name}:modify")),
                GrantScope::ToolModify,
            ),
            _ => {}
        }
    }

    /// One grant per credential ref, with the hosts, schemes and origin
    /// setting of its slot.
    fn insert_credentials(&mut self, manifest: &Manifest, refs: &[String]) {
        for reference in refs {
            let slot = manifest
                .contributes
                .credentials()
                .iter()
                .find(|slot| slot.key == *reference);
            self.insert(
                GrantKey::new(PermissionKind::Credentials, reference.clone()),
                GrantScope::Credential {
                    hosts: slot.map(|s| sorted(&s.hosts)).unwrap_or_default(),
                    schemes: slot.map(|s| sorted(&s.schemes)).unwrap_or_default(),
                    user_origin: slot.and_then(|s| s.user_origin.clone()),
                },
            );
        }
    }

    /// One grant per origin setting of the `network` permission (G2), with
    /// the slot's methods (or the permission's).
    fn insert_user_origin_slots(
        &mut self,
        slots: &[deckpilot_plugin_manifest::UserOriginSlot],
        methods: Option<&[HttpMethod]>,
    ) {
        for slot in slots {
            let slot_methods = slot
                .methods
                .as_deref()
                .or(methods)
                .map_or(ALL_METHODS.to_vec(), sorted);
            self.insert(
                crate::origins::user_origin_key(&slot.setting),
                GrantScope::UserOriginSlot {
                    methods: slot_methods,
                    path_prefix: slot.path_prefix(),
                    private_network: slot.private_network(),
                },
            );
        }
    }

    fn insert(&mut self, key: GrantKey, scope: GrantScope) {
        let merged = match self.0.remove(&key) {
            Some(existing) => existing.merge(scope),
            None => scope,
        };
        self.0.insert(key, merged);
    }

    pub fn get(&self, key: &GrantKey) -> Option<&GrantScope> {
        self.0.get(key)
    }

    pub fn contains(&self, key: &GrantKey) -> bool {
        self.0.contains_key(key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &GrantKey> {
        self.0.keys()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&GrantKey, &GrantScope)> {
        self.0.iter()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Whether a stored grant allows or refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantStatus {
    Granted,
    Revoked,
}

impl GrantStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Revoked => "revoked",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "granted" => Some(Self::Granted),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

/// Where a grant decision was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantSource {
    /// The install dialog.
    Install,
    /// The approval of an update.
    Update,
    /// Settings › Plugins (a later grant or revocation).
    User,
    /// Copied from a broader stored grant that covers it (a wildcard host
    /// or variable prefix).
    Derived,
}

impl GrantSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Update => "update",
            Self::User => "user",
            Self::Derived => "derived",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "install" => Some(Self::Install),
            "update" => Some(Self::Update),
            "user" => Some(Self::User),
            "derived" => Some(Self::Derived),
            _ => None,
        }
    }
}

/// A row of `plugin_grants`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGrant {
    pub key: GrantKey,
    pub scope: GrantScope,
    pub status: GrantStatus,
    pub source: GrantSource,
    /// Who decided: the caller's label (`user`, `app:settings`…).
    pub decided_by: String,
    pub decided_at: i64,
    pub granted_for_version: String,
}

/// The user's consent: the grant keys they approved, and who they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consent {
    pub keys: BTreeSet<GrantKey>,
    pub decided_by: String,
}

impl Consent {
    /// No grant at all (the plugin installs but cannot be enabled until
    /// its permissions are granted).
    pub fn none(decided_by: impl Into<String>) -> Self {
        Self {
            keys: BTreeSet::new(),
            decided_by: decided_by.into(),
        }
    }

    /// Every grant of `set`.
    pub fn all(set: &GrantSet, decided_by: impl Into<String>) -> Self {
        Self {
            keys: set.keys().cloned().collect(),
            decided_by: decided_by.into(),
        }
    }

    pub fn of(keys: impl IntoIterator<Item = GrantKey>, decided_by: impl Into<String>) -> Self {
        Self {
            keys: keys.into_iter().collect(),
            decided_by: decided_by.into(),
        }
    }
}

/// A declared grant with its tier, for the consent dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredGrant {
    pub key: GrantKey,
    pub scope: GrantScope,
    pub tier: Tier,
}

/// A grant whose scope grows (more methods, hosts, schemes, quota…).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broadened {
    pub key: GrantKey,
    pub from: GrantScope,
    pub to: GrantScope,
    pub tier: Tier,
}

/// A candidate version's grants compared with the **stored consent**
/// (section 13.2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionDiff {
    /// Declared, and no stored decision covers it: escalation.
    pub added: Vec<DeclaredGrant>,
    /// A granted key whose scope grows: escalation.
    pub broadened: Vec<Broadened>,
    /// Same key, the stored decision is kept with the new scope: a
    /// narrower scope, or a revoked grant (which stays revoked).
    pub narrowed: Vec<GrantKey>,
    /// Same key, same scope.
    pub unchanged: Vec<GrantKey>,
    /// Covered by a broader stored grant (the second key); its decision
    /// is copied.
    pub covered: Vec<(GrantKey, GrantKey)>,
    /// Stored but no longer declared: deleted when applied.
    pub removed: Vec<GrantKey>,
}

impl PermissionDiff {
    pub fn compute(stored: &[StoredGrant], candidate: &GrantSet) -> Self {
        let mut diff = Self::default();
        for (key, scope) in candidate.iter() {
            if let Some(row) = stored.iter().find(|row| row.key == *key) {
                if row.scope == *scope {
                    diff.unchanged.push(key.clone());
                } else if row.scope.covers(scope) || row.status == GrantStatus::Revoked {
                    diff.narrowed.push(key.clone());
                } else {
                    diff.broadened.push(Broadened {
                        key: key.clone(),
                        from: row.scope.clone(),
                        to: scope.clone(),
                        tier: scope.tier(),
                    });
                }
            } else if let Some(row) = stored
                .iter()
                .find(|row| key_covers(&row.key, key) && row.scope.covers(scope))
            {
                diff.covered.push((key.clone(), row.key.clone()));
            } else {
                diff.added.push(DeclaredGrant {
                    key: key.clone(),
                    scope: scope.clone(),
                    tier: scope.tier(),
                });
            }
        }
        diff.removed = stored
            .iter()
            .filter(|row| !candidate.contains(&row.key))
            .map(|row| row.key.clone())
            .collect();
        diff
    }

    pub fn is_escalation(&self) -> bool {
        !self.added.is_empty() || !self.broadened.is_empty()
    }

    /// The keys that need fresh consent.
    pub fn escalations(&self) -> Vec<GrantKey> {
        self.added
            .iter()
            .map(|g| g.key.clone())
            .chain(self.broadened.iter().map(|g| g.key.clone()))
            .collect()
    }

    /// The highest tier among the escalations.
    pub fn highest_tier(&self) -> Option<Tier> {
        self.added
            .iter()
            .map(|g| g.tier)
            .chain(self.broadened.iter().map(|g| g.tier))
            .max()
    }
}

/// The declared keys that are not granted with at least the declared scope:
/// what blocks enabling. An optional key ([`GrantSet::is_optional`]) never
/// does: [`missing_optional_grants`] lists those. Nor does a widening
/// sub-grant ([`widened_from`]) that is not granted but has a row: one a
/// bundled update left for the user's approval ([`is_pending_widening`]) or
/// one the user revoked. The plugin runs with the narrower grant it has,
/// and the broker refuses what needs the wider one.
pub fn missing_grants(stored: &[StoredGrant], declared: &GrantSet) -> Vec<GrantKey> {
    not_granted(stored, declared)
        .filter(|key| !declared.is_optional(key) && !is_withheld_widening(stored, key))
        .collect()
}

/// `decided_by` of the not-granted row a bundled update writes for a scope
/// it widened (`PluginManager::apply_bundled_update_unchanged`): never a
/// grant, only the record that the update, not the user, left it open.
pub const WIDENING_PENDING: &str = "bundled-update:widening-pending";

/// The sub-grants that only widen a permission of the same kind, and the
/// key they widen: `resources:open` widens `resources`. An explicit list,
/// never derived from a key's text (a host with a port or a credential
/// reference may contain `:`).
const WIDENINGS: [(PermissionKind, &str, &str); 1] = [(PermissionKind::Resources, "open", "")];

/// The key a widening sub-grant widens ([`WIDENINGS`]): `resources:open` →
/// `resources`; `None` for every other key.
pub fn widened_from(key: &GrantKey) -> Option<GrantKey> {
    WIDENINGS
        .iter()
        .find(|(kind, sub, _)| key.kind == *kind && key.key == *sub)
        .map(|(kind, _, parent)| GrantKey::new(*kind, *parent))
}

/// Whether `key` is a widened scope a bundled update left for the user's
/// approval: its row is not granted and was written by that update. The
/// user's grant replaces the row.
pub fn is_pending_widening(stored: &[StoredGrant], key: &GrantKey) -> bool {
    stored.iter().any(|row| {
        row.key == *key && row.status == GrantStatus::Revoked && row.decided_by == WIDENING_PENDING
    })
}

/// Whether `key` is a widening sub-grant ([`widened_from`]) held back from
/// the plugin without stopping it: not granted, with a row (left pending by
/// a bundled update, or revoked by the user).
pub fn is_withheld_widening(stored: &[StoredGrant], key: &GrantKey) -> bool {
    widened_from(key).is_some()
        && stored
            .iter()
            .any(|row| row.key == *key && row.status == GrantStatus::Revoked)
}

/// The widened scopes of a bundled update, when they are its only change:
/// every permission the staged version declares is declared by the active
/// one with the same scope, or is a widening sub-grant ([`widened_from`])
/// of a permission the active version declares **and the user granted**,
/// not declared before and with no stored row of its own; the active
/// version's permissions are all still declared, and the optional ones are
/// the same. `None` for any other change (a new kind, a new required
/// permission, a changed scope, a removal): that update stays staged for
/// the user.
pub(crate) fn widenings(
    active: &GrantSet,
    staged: &GrantSet,
    stored: &[StoredGrant],
) -> Option<Vec<GrantKey>> {
    let granted = |key: &GrantKey| {
        stored
            .iter()
            .any(|row| row.key == *key && row.status == GrantStatus::Granted)
    };
    if active.keys().any(|key| !staged.contains(key))
        || active.optional().collect::<BTreeSet<_>>() != staged.optional().collect::<BTreeSet<_>>()
    {
        return None;
    }
    let mut widened = Vec::new();
    for (key, scope) in staged.iter() {
        if active.get(key) == Some(scope) {
            continue;
        }
        let parent = widened_from(key)?;
        if active.contains(key)
            || !active.contains(&parent)
            || !granted(&parent)
            || stored.iter().any(|row| row.key == *key)
        {
            return None;
        }
        widened.push(key.clone());
    }
    Some(widened)
}

/// The optional keys of `declared` that are not granted with at least the
/// declared scope: what the actions naming them wait for.
pub fn missing_optional_grants(stored: &[StoredGrant], declared: &GrantSet) -> Vec<GrantKey> {
    not_granted(stored, declared)
        .filter(|key| declared.is_optional(key))
        .collect()
}

fn not_granted<'a>(
    stored: &'a [StoredGrant],
    declared: &'a GrantSet,
) -> impl Iterator<Item = GrantKey> + 'a {
    declared
        .iter()
        .filter(|(key, scope)| {
            !stored.iter().any(|row| {
                row.key == **key && row.status == GrantStatus::Granted && row.scope.covers(scope)
            })
        })
        .map(|(key, _)| key.clone())
}

/// Every plugin API 1.9 privileged construct `manifest` declares (X12):
/// each privileged grant key (`tools:git`, `resources`, `hostViews`,
/// `openUrl:from-params`, …) and every other gated construct the manifest
/// rules name, by the label the rules use ("a \`resource\` parameter",
/// "\`node.changesContext\`", "the host source \`…\`", "the \`projects\`
/// view", "\`statusItems\`", "\`dashboardCards\`"), whether or not the
/// manifest is otherwise valid.
/// Empty: nothing privileged.
pub fn privileged_constructs(manifest: &deckpilot_plugin_manifest::Manifest) -> BTreeSet<String> {
    let mut found: BTreeSet<String> = GrantSet::from_manifest(manifest)
        .keys()
        .filter(|key| key.is_first_party_only())
        .map(ToString::to_string)
        .collect();
    if let Err(errors) = manifest.validate() {
        for issue in errors.0 {
            // Permissions are named by their grant keys above.
            if issue.code == deckpilot_plugin_manifest::IssueCode::FirstPartyOnly
                && !issue.path.starts_with("permissions[")
            {
                let what = issue
                    .message
                    .split(" is only for")
                    .next()
                    .unwrap_or(&issue.message);
                found.insert(what.to_owned());
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(methods: &[HttpMethod]) -> GrantScope {
        GrantScope::Host {
            methods: methods.to_vec(),
        }
    }

    fn row(key: &str, scope: GrantScope, status: GrantStatus) -> StoredGrant {
        StoredGrant {
            key: key.parse().unwrap(),
            scope,
            status,
            source: GrantSource::Install,
            decided_by: "user".into(),
            decided_at: 0,
            granted_for_version: "1.0.0".into(),
        }
    }

    /// Only the listed widening (`resources:open` of `resources`) counts,
    /// never a key split on `:`: a host with a port, a credential reference
    /// and an `openUrl` pattern with a port are not widenings.
    #[test]
    fn only_listed_sub_grants_are_widenings() {
        use PermissionKind as K;
        let key = |text: &str| text.parse::<GrantKey>().unwrap();
        assert_eq!(widened_from(&key("resources:open")), Some(key("resources")));
        for not in [
            key("resources"),
            key("resources:paths"),
            key("tools:git:network"),
            key("tools:docker:modify"),
            key("projectContext:select"),
            GrantKey::new(K::Network, "api.github.com:8443"),
            GrantKey::new(K::Network, "api.github.com"),
            GrantKey::new(K::Credentials, "token:github"),
            GrantKey::new(K::OpenUrl, "github.com:8443"),
            GrantKey::new(K::Resources, "paths:open"),
        ] {
            assert_eq!(widened_from(&not), None, "{not}");
        }
    }

    /// A pending widening, or one the user revoked, does not block
    /// enabling; the same key with no row (never decided) does.
    #[test]
    fn a_withheld_widening_does_not_block_enabling() {
        let key = |text: &str| text.parse::<GrantKey>().unwrap();
        let declared = set(&[
            ("resources", GrantScope::Resources),
            ("resources:open", GrantScope::ResourceOpen),
        ]);
        let base = row("resources", GrantScope::Resources, GrantStatus::Granted);
        assert_eq!(
            missing_grants(std::slice::from_ref(&base), &declared),
            [key("resources:open")]
        );
        let by_user = row(
            "resources:open",
            GrantScope::ResourceOpen,
            GrantStatus::Revoked,
        );
        assert!(!is_pending_widening(
            std::slice::from_ref(&by_user),
            &key("resources:open")
        ));
        assert!(is_withheld_widening(
            std::slice::from_ref(&by_user),
            &key("resources:open")
        ));
        assert_eq!(
            missing_grants(&[base.clone(), by_user.clone()], &declared),
            []
        );
        let mut pending = by_user;
        pending.decided_by = WIDENING_PENDING.into();
        assert!(is_pending_widening(
            std::slice::from_ref(&pending),
            &key("resources:open")
        ));
        assert_eq!(missing_grants(&[base, pending], &declared), []);
        // A revoked key that is not a widening still blocks.
        let declared = set(&[
            ("projectContext", GrantScope::ProjectRead),
            ("projectContext:select", GrantScope::ProjectSelect),
        ]);
        let stored = [
            row(
                "projectContext",
                GrantScope::ProjectRead,
                GrantStatus::Granted,
            ),
            row(
                "projectContext:select",
                GrantScope::ProjectSelect,
                GrantStatus::Revoked,
            ),
        ];
        assert_eq!(
            missing_grants(&stored, &declared),
            [key("projectContext:select")]
        );
    }

    /// `widenings`: only a pure widening of a granted permission; every
    /// other change is `None` (the update stays staged).
    #[test]
    fn only_a_pure_widening_of_a_granted_permission_is_one() {
        use deckpilot_plugin_manifest::HttpMethod as M;
        let key = |text: &str| text.parse::<GrantKey>().unwrap();
        let host = |methods: Vec<M>| GrantScope::Host { methods };
        let active = set(&[
            ("network:api.github.com", host(vec![M::Get])),
            ("resources", GrantScope::Resources),
            ("resources:paths", GrantScope::ResourcePaths),
        ]);
        let mut staged = active.clone();
        staged.insert(key("resources:open"), GrantScope::ResourceOpen);
        let granted: Vec<StoredGrant> = active
            .iter()
            .map(|(k, scope)| row(&k.to_string(), scope.clone(), GrantStatus::Granted))
            .collect();
        assert_eq!(
            widenings(&active, &staged, &granted),
            Some(vec![key("resources:open")])
        );
        assert_eq!(widenings(&active, &active, &granted), Some(vec![]));

        // The widened permission is not granted (never, or revoked).
        let without_base: Vec<StoredGrant> = granted
            .iter()
            .filter(|r| r.key != key("resources"))
            .cloned()
            .collect();
        assert_eq!(widenings(&active, &staged, &without_base), None);
        let mut revoked_base = granted.clone();
        revoked_base
            .iter_mut()
            .filter(|r| r.key == key("resources"))
            .for_each(|r| r.status = GrantStatus::Revoked);
        assert_eq!(widenings(&active, &staged, &revoked_base), None);
        // A row of the widened key exists already (the user's).
        let mut with_row = granted.clone();
        with_row.push(row(
            "resources:open",
            GrantScope::ResourceOpen,
            GrantStatus::Revoked,
        ));
        assert_eq!(widenings(&active, &staged, &with_row), None);
        // A new kind.
        let mut new_kind = staged.clone();
        new_kind.insert(key("notifications"), GrantScope::Notifications);
        assert_eq!(widenings(&active, &new_kind, &granted), None);
        // A host with a port is a new permission, not a widening.
        let mut port = active.clone();
        port.insert(
            GrantKey::new(PermissionKind::Network, "api.github.com:8443"),
            host(vec![M::Get]),
        );
        assert_eq!(widenings(&active, &port, &granted), None);
        // A changed scope.
        let mut changed = staged.clone();
        changed.insert(key("network:api.github.com"), host(vec![M::Get, M::Post]));
        assert_eq!(widenings(&active, &changed, &granted), None);
        // A removed permission.
        let mut removed = staged.clone();
        removed.0.remove(&key("resources:paths"));
        assert_eq!(widenings(&active, &removed, &granted), None);
        // A changed optional set.
        let mut optional = staged.clone();
        optional.1.insert(key("resources:open"));
        assert_eq!(widenings(&active, &optional, &granted), None);
    }

    fn set(items: &[(&str, GrantScope)]) -> GrantSet {
        let mut set = GrantSet::default();
        for (key, scope) in items {
            set.insert(key.parse().unwrap(), scope.clone());
        }
        set
    }

    #[test]
    fn grant_keys_round_trip_as_text() {
        for text in [
            "network:api.github.com",
            "network:private-network",
            "notifications",
            "credentials:token",
            "variables:git.*",
            "device:state",
            "dialogs",
        ] {
            let key: GrantKey = text.parse().unwrap();
            assert_eq!(key.to_string(), text);
            let json = serde_json::to_string(&key).unwrap();
            assert_eq!(serde_json::from_str::<GrantKey>(&json).unwrap(), key);
        }
        assert!("filesystem:/".parse::<GrantKey>().is_err());
    }

    #[test]
    fn host_patterns() {
        assert!(host_covers("api.github.com", "api.github.com"));
        assert!(host_covers("*.github.com", "api.github.com"));
        assert!(host_covers("*.github.com", "*.api.github.com"));
        assert!(!host_covers("*.github.com", "github.com"));
        assert!(!host_covers("api.github.com", "*.github.com"));
        assert!(!host_covers("*.github.com", "api.github.com:8443"));
        assert!(host_covers("*.github.com:8443", "api.github.com:8443"));
        assert!(!host_covers("*.github.com", "evilgithub.com"));
    }

    #[test]
    fn variable_patterns() {
        assert!(variable_covers("git.*", "git.branch"));
        assert!(variable_covers("git.*", "git.remote.*"));
        assert!(!variable_covers("git.branch", "git.*"));
        assert!(!variable_covers("git.*", "github.token"));
    }

    #[test]
    fn scope_coverage() {
        use HttpMethod::{Get, Post};
        assert!(host(&[Get, Post]).covers(&host(&[Get])));
        assert!(!host(&[Get]).covers(&host(&[Get, Post])));
        let storage = |q| GrantScope::Storage { quota_kb: q };
        assert!(storage(512).covers(&storage(256)));
        assert!(!storage(256).covers(&storage(512)));
        let bg = |s| GrantScope::Background {
            min_interval_seconds: s,
        };
        assert!(bg(60).covers(&bg(120)));
        assert!(!bg(120).covers(&bg(60)));
        let cred = |hosts: &[&str]| GrantScope::Credential {
            hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
            schemes: vec![CredentialScheme::Bearer],
            user_origin: None,
        };
        assert!(cred(&["*.github.com"]).covers(&cred(&["api.github.com"])));
        assert!(
            !cred(&["api.github.com"]).covers(&cred(&["api.github.com", "uploads.github.com"]))
        );
        assert!(!GrantScope::Notifications.covers(&GrantScope::OpenUrl));
        // A slot newly bound to an origin setting is a broader grant.
        let bound = |setting: Option<&str>| GrantScope::Credential {
            hosts: vec!["api.github.com".into()],
            schemes: vec![CredentialScheme::Bearer],
            user_origin: setting.map(str::to_owned),
        };
        assert!(!bound(None).covers(&bound(Some("apiUrl"))));
        assert!(!bound(Some("apiUrl")).covers(&bound(Some("other"))));
        assert!(bound(Some("apiUrl")).covers(&bound(Some("apiUrl"))));
        assert!(bound(Some("apiUrl")).covers(&bound(None)));
        // An origin slot: more methods, a path or a private network is
        // broader.
        let slot =
            |methods: &[HttpMethod], path_prefix, private_network| GrantScope::UserOriginSlot {
                methods: methods.to_vec(),
                path_prefix,
                private_network,
            };
        let narrow = slot(&[Get], false, false);
        assert!(slot(&[Get, Post], true, true).covers(&narrow));
        assert!(!narrow.covers(&slot(&[Get, Post], false, false)));
        assert!(!narrow.covers(&slot(&[Get], true, false)));
        assert!(!narrow.covers(&slot(&[Get], false, true)));
    }

    #[test]
    fn tiers() {
        assert_eq!(GrantScope::PrivateNetwork.tier(), Tier::High);
        assert_eq!(
            GrantScope::Credential {
                hosts: vec![],
                schemes: vec![],
                user_origin: None,
            }
            .tier(),
            Tier::High
        );
        let slot = |private_network| GrantScope::UserOriginSlot {
            methods: vec![HttpMethod::Get],
            path_prefix: false,
            private_network,
        };
        assert_eq!(slot(false).tier(), Tier::Medium);
        assert_eq!(slot(true).tier(), Tier::High);
        assert_eq!(GrantScope::Notifications.tier(), Tier::Low);
        assert_eq!(GrantScope::Variable.tier(), Tier::Medium);
        // Plugin dialogs (plugin API 1.5): medium, like opening a page.
        assert_eq!(GrantScope::Dialogs.tier(), Tier::Medium);
        assert_eq!(
            serde_json::to_value(GrantScope::Dialogs).unwrap(),
            serde_json::json!({"type": "dialogs"})
        );
        assert!(GrantScope::Dialogs.covers(&GrantScope::Dialogs));
    }

    #[test]
    fn the_dialogs_permission_is_one_medium_grant() {
        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/example-manifest.json")).unwrap();
        value["engines"]["pluginApi"] = "^1.5".into();
        value["permissions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"kind": "dialogs",
                "justification": "Asks which repository to open."}));
        let manifest = Manifest::from_json(&value.to_string()).unwrap();
        let set = GrantSet::from_manifest(&manifest);
        let key: GrantKey = "dialogs".parse().unwrap();
        let (_, scope) = set
            .iter()
            .find(|(k, _)| **k == key)
            .expect("a dialogs grant");
        assert_eq!(scope, &GrantScope::Dialogs);
        assert_eq!(scope.tier(), Tier::Medium);
    }

    /// Plugin API 1.15's `keyEffects`: one key; its tier follows the scope,
    /// and a wider scope in an update is an escalation that needs consent.
    #[test]
    fn the_key_effects_permission_is_tiered_by_its_scope() {
        use deckpilot_plugin_manifest::KeyEffectsScope::{Devices, Layout, Trigger};
        let scope = |scope| GrantScope::KeyEffects { scope };
        assert_eq!(scope(Trigger).tier(), Tier::Low);
        assert_eq!(scope(Layout).tier(), Tier::Medium);
        assert_eq!(scope(Devices).tier(), Tier::High);
        assert!(scope(Devices).covers(&scope(Layout)));
        assert!(scope(Layout).covers(&scope(Trigger)));
        assert!(!scope(Trigger).covers(&scope(Layout)));
        assert!(!scope(Layout).covers(&scope(Devices)));
        assert_eq!(
            serde_json::to_value(scope(Layout)).unwrap(),
            serde_json::json!({"type": "keyEffects", "scope": "layout"})
        );

        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/example-manifest.json")).unwrap();
        value["engines"]["pluginApi"] =
            format!("^{}", deckpilot_plugin_manifest::KEY_EFFECTS_API).into();
        value["permissions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"kind": "keyEffects", "scope": "trigger",
                "justification": "Shows a run's state on its key."}));
        let manifest = Manifest::from_json(&value.to_string()).unwrap();
        let set = GrantSet::from_manifest(&manifest);
        let key: GrantKey = "keyEffects".parse().unwrap();
        assert!(!key.is_first_party_only(), "every publisher may ask");
        let (_, granted) = set.iter().find(|(k, _)| **k == key).expect("a grant");
        assert_eq!(granted, &scope(Trigger));
    }

    /// Plugin API 1.14's `connections`: one high-tier key for being
    /// offered connections, first-party only; `openUrl.connections` its own
    /// key. A new type, method or private network is an escalation.
    #[test]
    fn the_connections_permission_is_one_high_tier_grant() {
        let manifest = Manifest::from_json(include_str!(
            "../../deckpilot-plugin-manifest/tests/fixtures/connections-manifest.json"
        ))
        .unwrap();
        let set = GrantSet::from_manifest(&manifest);
        let key = GrantKey::new(PermissionKind::Connections, "");
        let scope = set.get(&key).unwrap();
        assert_eq!(
            scope,
            &GrantScope::Connections {
                types: vec!["github".into(), "gitlab".into()],
                methods: vec![HttpMethod::Get, HttpMethod::Post, HttpMethod::Put],
                private_network: true,
            }
        );
        assert_eq!(scope.tier(), Tier::High);
        assert!(key.is_first_party_only());
        let open = GrantKey::new(PermissionKind::OpenUrl, OPEN_URL_CONNECTIONS_KEY);
        assert_eq!(set.get(&open), Some(&GrantScope::OpenUrl));
        assert!(open.is_first_party_only());
        assert_eq!(key.to_string(), "connections");
        assert_eq!(open.to_string(), "openUrl:connections");
        assert_eq!(parse_kind("connections"), Some(PermissionKind::Connections));
        let narrower = GrantScope::Connections {
            types: vec!["github".into()],
            methods: vec![HttpMethod::Get],
            private_network: false,
        };
        assert!(scope.covers(&narrower));
        assert!(!narrower.covers(scope));
        for wider in [
            GrantScope::Connections {
                types: vec!["github".into(), "bitbucket".into()],
                methods: vec![HttpMethod::Get],
                private_network: false,
            },
            GrantScope::Connections {
                types: vec!["github".into()],
                methods: vec![HttpMethod::Get, HttpMethod::Delete],
                private_network: false,
            },
            GrantScope::Connections {
                types: vec!["github".into()],
                methods: vec![HttpMethod::Get],
                private_network: true,
            },
        ] {
            assert!(!narrower.covers(&wider), "{wider:?}");
        }
        // Stored and read back exactly.
        let json = serde_json::to_string(scope).unwrap();
        assert_eq!(serde_json::from_str::<GrantScope>(&json).unwrap(), *scope);
    }

    /// Plugin API 1.9's privileged kinds (module-migration.md §7): one key
    /// per tool and sub-grant, the tiers of the security reviews, and all
    /// of them first-party only.
    #[test]
    fn a_scripts_ceiling_covers_a_narrower_one_only() {
        let scope = |fs, process, shell| GrantScope::Scripts { fs, process, shell };
        assert!(scope(true, true, false).covers(&scope(true, false, false)));
        assert!(scope(true, true, false).covers(&scope(true, true, false)));
        assert!(!scope(true, true, false).covers(&scope(true, true, true)));
        assert!(!scope(false, true, false).covers(&scope(true, false, false)));
        assert_eq!(scope(false, false, true).tier(), Tier::High);
    }

    #[test]
    fn the_privileged_kinds_of_1_9_have_the_reviewed_keys_and_tiers() {
        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/example-manifest.json")).unwrap();
        value["engines"]["pluginApi"] = "^1.9".into();
        let permissions = value["permissions"].as_array_mut().unwrap();
        permissions.retain(|p| p["kind"] != "network" && p["kind"] != "credentials");
        permissions.extend([
            serde_json::json!({"kind": "tools", "justification": "Runs git and docker for you.",
            "tools": [
                {"executable": "git", "network": true, "subcommands": [
                    {"name": "status", "options": ["-z", "--branch"]}, {"name": "ls-remote"}]},
                {"executable": "docker", "modify": true, "subcommands": [
                    {"name": "ps"}, {"name": "compose up", "options": ["--detach"]}]}
            ]}),
            serde_json::json!({"kind": "resources", "paths": true, "open": true,
                "justification": "Opens your folders."}),
            serde_json::json!({"kind": "projectContext", "select": true,
                "justification": "Switches the active project."}),
            serde_json::json!({"kind": "hostViews", "justification": "Shows the Projects screen."}),
            serde_json::json!({"kind": "openUrl", "hosts": [], "fromParams": true,
                "justification": "Opens the links you typed."}),
            serde_json::json!({"kind": "scripts", "fs": true, "process": true,
                "justification": "Runs your scripts on this computer."}),
        ]);
        let manifest = Manifest::from_json(&value.to_string()).unwrap();
        let set = GrantSet::from_manifest(&manifest);
        let tiers: BTreeMap<String, Tier> = set
            .iter()
            .filter(|(key, _)| key.is_first_party_only())
            .map(|(key, scope)| (key.to_string(), scope.tier()))
            .collect();
        let expected: BTreeMap<String, Tier> = [
            ("tools:git", Tier::High),
            ("tools:git:network", Tier::High),
            ("tools:docker", Tier::High),
            ("tools:docker:modify", Tier::High),
            ("resources", Tier::Medium),
            ("resources:paths", Tier::Medium),
            ("resources:open", Tier::High),
            ("projectContext", Tier::Medium),
            ("projectContext:select", Tier::High),
            ("hostViews", Tier::Low),
            ("openUrl:from-params", Tier::Medium),
            ("scripts", Tier::High),
        ]
        .into_iter()
        .map(|(k, t)| (k.to_owned(), t))
        .collect();
        assert_eq!(tiers, expected);
        // Every key reads back, and nothing else of the manifest is gated.
        for key in set.keys() {
            assert_eq!(key.to_string().parse::<GrantKey>().unwrap(), *key);
        }
        assert!(
            !"background"
                .parse::<GrantKey>()
                .unwrap()
                .is_first_party_only()
        );
        assert!(
            !"openUrl:github.com"
                .parse::<GrantKey>()
                .unwrap()
                .is_first_party_only()
        );

        // A tool grant covers a narrower declaration, never a new
        // subcommand or option.
        let git = set.get(&"tools:git".parse().unwrap()).unwrap();
        let tool = |entries: &[(&str, &[&str])]| GrantScope::Tool {
            subcommands: entries
                .iter()
                .map(|(n, o)| ((*n).to_owned(), o.iter().map(|s| (*s).to_owned()).collect()))
                .collect(),
        };
        assert!(git.covers(&tool(&[("status", &["-z"])])));
        assert!(!git.covers(&tool(&[("status", &["-z", "--porcelain=v2"])])));
        assert!(!git.covers(&tool(&[("log", &[])])));
        // `from-params` is not a host another openUrl grant could cover.
        let host: GrantKey = "openUrl:from-params".parse().unwrap();
        assert!(!key_covers(
            &"openUrl:*.example.com".parse().unwrap(),
            &host
        ));
    }

    fn diff_fixture() -> (Vec<StoredGrant>, GrantSet) {
        use HttpMethod::{Get, Post};
        let stored = vec![
            row(
                "network:api.github.com",
                host(&[Get, Post]),
                GrantStatus::Granted,
            ),
            row("network:*.example.com", host(&[Get]), GrantStatus::Granted),
            row(
                "storage",
                GrantScope::Storage { quota_kb: 512 },
                GrantStatus::Granted,
            ),
            row(
                "notifications",
                GrantScope::Notifications,
                GrantStatus::Granted,
            ),
            row(
                "background",
                GrantScope::Background {
                    min_interval_seconds: 60,
                },
                GrantStatus::Granted,
            ),
            row(
                "variables:git.*",
                GrantScope::Variable,
                GrantStatus::Revoked,
            ),
            row(
                "device:state",
                GrantScope::DeviceState,
                GrantStatus::Granted,
            ),
        ];
        let candidate = set(&[
            ("network:api.github.com", host(&[Get])),     // narrowed
            ("network:api.example.com", host(&[Get])),    // covered
            ("network:uploads.github.com", host(&[Get])), // added
            ("storage", GrantScope::Storage { quota_kb: 1024 }), // broadened
            ("notifications", GrantScope::Notifications), // unchanged
            (
                "background",
                GrantScope::Background {
                    min_interval_seconds: 30,
                },
            ), // broadened
            ("variables:git.branch", GrantScope::Variable), // covered (by a revoked grant)
            (
                "credentials:token",
                GrantScope::Credential {
                    hosts: vec!["api.github.com".into()],
                    schemes: vec![CredentialScheme::Bearer],
                    user_origin: None,
                },
            ), // added, high
        ]);
        (stored, candidate)
    }

    #[test]
    fn diff_classifies_every_change() {
        let (stored, candidate) = diff_fixture();
        let diff = PermissionDiff::compute(&stored, &candidate);
        assert_eq!(
            diff.narrowed,
            vec!["network:api.github.com".parse().unwrap()]
        );
        assert_eq!(
            diff.covered,
            vec![
                (
                    "network:api.example.com".parse().unwrap(),
                    "network:*.example.com".parse().unwrap()
                ),
                (
                    "variables:git.branch".parse().unwrap(),
                    "variables:git.*".parse().unwrap()
                ),
            ]
        );
        assert_eq!(diff.unchanged, vec!["notifications".parse().unwrap()]);
        let mut escalations = diff.escalations();
        escalations.sort();
        let mut expected: Vec<GrantKey> = [
            "network:uploads.github.com",
            "credentials:token",
            "storage",
            "background",
        ]
        .iter()
        .map(|k| k.parse().unwrap())
        .collect();
        expected.sort();
        assert_eq!(escalations, expected);
        assert!(diff.is_escalation());
        assert_eq!(diff.highest_tier(), Some(Tier::High));
        let mut removed = diff.removed.clone();
        removed.sort();
        assert_eq!(
            removed,
            vec![
                "network:*.example.com".parse().unwrap(),
                "variables:git.*".parse().unwrap(),
                "device:state".parse().unwrap(),
            ]
            .into_iter()
            .collect::<BTreeSet<GrantKey>>()
            .into_iter()
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn narrowing_only_is_not_an_escalation() {
        use HttpMethod::{Get, Post};
        let stored = vec![
            row(
                "network:api.github.com",
                host(&[Get, Post]),
                GrantStatus::Granted,
            ),
            row(
                "notifications",
                GrantScope::Notifications,
                GrantStatus::Granted,
            ),
        ];
        let candidate = set(&[("network:api.github.com", host(&[Get]))]);
        let diff = PermissionDiff::compute(&stored, &candidate);
        assert!(!diff.is_escalation());
        assert_eq!(diff.removed, vec!["notifications".parse().unwrap()]);
        assert_eq!(diff.highest_tier(), None);
    }

    #[test]
    fn broadening_a_revoked_grant_keeps_it_revoked_without_asking() {
        let stored = vec![row(
            "storage",
            GrantScope::Storage { quota_kb: 300 },
            GrantStatus::Revoked,
        )];
        let candidate = set(&[("storage", GrantScope::Storage { quota_kb: 900 })]);
        let diff = PermissionDiff::compute(&stored, &candidate);
        assert!(!diff.is_escalation());
        assert_eq!(diff.narrowed.len(), 1);
    }

    #[test]
    fn missing_requires_granted_rows_with_enough_scope() {
        use HttpMethod::{Get, Post};
        let declared = set(&[
            ("network:api.github.com", host(&[Get, Post])),
            ("notifications", GrantScope::Notifications),
            ("device:state", GrantScope::DeviceState),
        ]);
        let stored = vec![
            row("network:api.github.com", host(&[Get]), GrantStatus::Granted),
            row(
                "notifications",
                GrantScope::Notifications,
                GrantStatus::Revoked,
            ),
            row(
                "device:state",
                GrantScope::DeviceState,
                GrantStatus::Granted,
            ),
        ];
        let missing = missing_grants(&stored, &declared);
        assert_eq!(
            missing,
            vec![
                "network:api.github.com".parse().unwrap(),
                "notifications".parse().unwrap()
            ]
        );
    }

    /// Plugin API 1.9's `requiresPermissions`: a sub-grant an action names
    /// is optional, so it never blocks enabling and is listed on its own;
    /// every other grant still does.
    #[test]
    fn sub_grants_actions_name_are_optional_for_enabling() {
        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/example-manifest.json")).unwrap();
        value["engines"]["pluginApi"] = "^1.9".into();
        let permissions = value["permissions"].as_array_mut().unwrap();
        permissions.retain(|p| p["kind"] != "network" && p["kind"] != "credentials");
        permissions.push(
            serde_json::json!({"kind": "tools", "justification": "Runs docker.",
            "tools": [{"executable": "docker", "modify": true, "subcommands": [
                {"name": "ps"}, {"name": "compose up", "options": ["--detach"]}]}]}),
        );
        let manifest = |value: &serde_json::Value| Manifest::from_json(&value.to_string()).unwrap();
        let modify: GrantKey = "tools:docker:modify".parse().unwrap();
        let read: GrantKey = "tools:docker".parse().unwrap();

        // Not named: required, as before.
        let declared = GrantSet::from_manifest(&manifest(&value));
        assert!(!declared.is_optional(&modify));
        assert!(missing_grants(&[], &declared).contains(&modify));

        value["contributes"]["actions"][0]["requiresPermissions"] =
            serde_json::json!(["tools:docker:modify"]);
        let declared = GrantSet::from_manifest(&manifest(&value));
        assert!(declared.is_optional(&modify));
        assert!(!declared.is_optional(&read));
        assert_eq!(declared.optional().collect::<Vec<_>>(), [&modify]);
        let missing = missing_grants(&[], &declared);
        assert!(missing.contains(&read));
        assert!(!missing.contains(&modify));
        assert_eq!(
            missing_optional_grants(&[], &declared),
            std::slice::from_ref(&modify)
        );
        let granted: Vec<StoredGrant> = declared
            .iter()
            .filter(|(key, _)| **key != modify)
            .map(|(key, scope)| row(&key.to_string(), scope.clone(), GrantStatus::Granted))
            .collect();
        assert_eq!(missing_grants(&granted, &declared), []);
        assert_eq!(
            missing_optional_grants(&granted, &declared),
            std::slice::from_ref(&modify)
        );
        // Revoked is not granted either.
        let mut revoked = granted.clone();
        revoked.push(row(
            "tools:docker:modify",
            GrantScope::ToolModify,
            GrantStatus::Revoked,
        ));
        assert_eq!(missing_grants(&revoked, &declared), []);
        assert_eq!(
            missing_optional_grants(&revoked, &declared),
            std::slice::from_ref(&modify)
        );
        let mut all = granted;
        all.push(row(
            "tools:docker:modify",
            GrantScope::ToolModify,
            GrantStatus::Granted,
        ));
        assert_eq!(missing_optional_grants(&all, &declared), []);
    }

    #[test]
    fn duplicate_declarations_merge_to_the_broader_scope() {
        let mut set = GrantSet::default();
        let key: GrantKey = "network:api.github.com".parse().unwrap();
        set.insert(key.clone(), host(&[HttpMethod::Get]));
        set.insert(key.clone(), host(&[HttpMethod::Post]));
        assert_eq!(
            set.get(&key),
            Some(&host(&[HttpMethod::Get, HttpMethod::Post]))
        );
    }
}
