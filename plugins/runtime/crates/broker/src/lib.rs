//! Permission broker for DeckPilot plugins (design §5).
//!
//! Pure decision logic: no I/O, no network, no storage. The agent's
//! capability executors carry out what the broker allows, using the
//! normalized data in [`Allowed`] (never the plugin's raw strings).
//!
//! * **Deny by default.** A plugin without grants can only log and use its
//!   own storage (always-on, low-tier capabilities, still rate limited).
//! * **Identity from the channel.** The only way to ask for a decision is a
//!   [`Session`], created by the supervisor for the process it spawned. No
//!   request carries a plugin id.
//! * **Grants read per call.** [`Broker::set_grants`] and the revoke
//!   functions take effect on the next call of any session.
//! * **Audit without values** ([`audit`]) and **rate limits** ([`rate`]).
//! * **Never grantable**: file system, process, clipboard (see
//!   [`permissions::NEVER_GRANTABLE`]); there is no request type for them.
//!   Plugin API 1.9's brokered `tool.run` is not a process capability: it
//!   names `git` or `docker`, an argument array and a resource handle, and
//!   the agent's policy builds and checks the command (X3).
#![forbid(unsafe_code)]

pub mod addr;
pub mod audit;
pub mod origin;
pub mod permissions;
pub mod plugin_id;
pub mod rate;

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};

pub use deckpilot_plugin_abi::capability::RunContext;
use deckpilot_plugin_abi::capability::{Header, HttpAuth, HttpFetch, LogLevel, NotifySeverity};
use deckpilot_plugin_abi::dialog::DialogRequest;
use deckpilot_plugin_abi::privileged::{
    OpenUrlParam, ProjectCycle, RepositoryOpen, ResourceOpen, ResourceResolve, ToolAccess, ToolRun,
};
pub use deckpilot_plugin_abi::scripts::ScriptScope;
use deckpilot_plugin_abi::{CallErrorCode, CapabilityRequest, HttpMethod, NetworkErrorKind};
use serde_json::Value;
use url::Url;

pub use addr::{BlockedAddr, check_connect_addr, check_private_network_addr};
pub use audit::{AuditDecision, AuditRecord, AuditSink, MemoryAudit};
pub use origin::{Origin, OriginError, UserOrigin};
pub use permissions::{
    ApprovedPermission, ApprovedPermissions, ConnectionGrant, CredentialGrant,
    DEFAULT_STORAGE_QUOTA_BYTES, GrantError, Grants, MAX_CONNECTION_GRANTS, MAX_STORAGE_KEYS,
    MAX_STORAGE_QUOTA_BYTES, ProfileScope, ResourceGrant, ScriptsGrant, StorageQuota, ToolGrant,
    UserOriginGrant,
};
pub use plugin_id::PluginId;
pub use rate::{Clock, ManualClock, Rate, RateLimits, SystemClock};

use rate::Bucket;

/// Most redirects one brokered fetch may follow.
pub const MAX_REDIRECTS: u32 = 5;

/// The only plugin plugin API 1.16's `call.*` operations exist for
/// (`docs/calls.md`). The broker refuses them for every other plugin id,
/// whatever it was granted.
pub const CALLS_PLUGIN: &str = "deckpilot.calls";

/// Headers a plugin may never set. Credentials are injected by the agent
/// from handles (design §5.5); framing and routing headers belong to the
/// HTTP client.
const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "authorization",
    "proxy-authorization",
    "cookie",
    "cookie2",
    "set-cookie",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "content-length",
    "expect",
    "forwarded",
    "via",
    "origin",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
    "x-http-method-override",
    "x-http-method",
    "x-method-override",
];
const FORBIDDEN_HEADER_PREFIXES: &[&str] = &["proxy-", "sec-"];

/// Why a request was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    /// No grants were ever set for this plugin, or it was removed.
    UnknownPlugin,
    /// The capability kind is not granted (or was revoked).
    NotGranted,
    OriginNotGranted,
    /// The origin is a granted user origin, but the path is outside its
    /// path prefix (G2).
    PathNotGranted,
    MethodNotGranted,
    Url(OriginError),
    ForbiddenHeader,
    /// A size bound of ABI 1 was broken.
    TooLarge,
    RateLimited,
    TooManyRedirects,
    /// A redirect from https to plain http (refused like every http URL,
    /// named apart so the plugin can tell it as the built-in modules do).
    InsecureRedirect,
    /// The credential slot is not granted (or was revoked).
    CredentialNotGranted,
    /// The credential slot may not be sent to this origin (including a
    /// redirect that left the original origin).
    CredentialOriginNotAllowed,
    /// The credential slot may not be sent in this scheme.
    CredentialSchemeNotAllowed,
    /// The operation is allowed only in a run the user started directly
    /// (a key, a gesture, the app, or a workflow the user started), and
    /// this one was not: a schedule, an event, the agent's start, a work
    /// session, or a run nobody said anything about (`url.open`, G8).
    NotUserInitiated,
    /// The operation is not available while a key's state is read: a
    /// state call only reads (plugin API 1.2).
    NotInStateCall,
    /// A dialog was asked for in a run the user did not start directly
    /// (`dialog.open`, plugin API 1.5; the gate of `url.open`).
    DialogNotUserInitiated,
    /// A plugin API 1.9 operation that only runs the user started may use
    /// (`resource.open`, `url.openParam`, `project.select`,
    /// `project.cycle`, and `tool.run` with `tools:docker:modify`, which a
    /// work session the user started may use too) came from a schedule, an
    /// event, the agent's start or an unknown run.
    PrivilegedNotUserInitiated,
    /// A `tool.run` argument array that does not start with a subcommand
    /// (an option of the tool itself is the host's alone).
    NoSubcommand,
    /// An operation of a plugin API level this broker knows but the agent
    /// does not carry out: answered as an unsupported operation, never
    /// allowed.
    NotImplemented,
    /// Plugin API 1.14: the connection is not one the invocation is bound
    /// to, or it does not exist (removed, or of another plugin). The
    /// message carries the code `connection-missing`.
    ConnectionMissing,
    /// Plugin API 1.14: the user turned the connection off
    /// (`connection-disabled`).
    ConnectionDisabled,
    /// Plugin API 1.15: the `keyEffects` grant's scope does not reach the
    /// target (`effect-target-not-permitted`): a key other than the
    /// trigger under `trigger`.
    EffectTargetNotPermitted,
    /// Plugin API 1.14: a request on a connection was redirected off its
    /// origin or path prefix (`redirect-refused`). A provider API has no
    /// legitimate cross-origin redirect, so the request ends there; the
    /// secret never leaves its server.
    RedirectRefused,
}

impl DenyReason {
    /// The error code the guest sees.
    pub fn call_error_code(self) -> CallErrorCode {
        match self {
            Self::RateLimited => CallErrorCode::Throttled,
            Self::TooLarge | Self::ForbiddenHeader => CallErrorCode::BadRequest,
            Self::NotImplemented => CallErrorCode::UnsupportedOp,
            Self::ConnectionDisabled => CallErrorCode::Unavailable,
            _ => CallErrorCode::NotPermitted,
        }
    }

    /// The network kind the guest sees with the denial
    /// ([`CallError::kind`](deckpilot_plugin_abi::CallError::kind)): a
    /// redirect refused for what the built-in modules' transport refuses
    /// it for too. Only the kind; where the redirect led is never named.
    pub fn network_kind(self) -> Option<NetworkErrorKind> {
        match self {
            Self::TooManyRedirects => Some(NetworkErrorKind::TooManyRedirects),
            Self::InsecureRedirect => Some(NetworkErrorKind::InsecureRedirect),
            _ => None,
        }
    }
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPlugin => f.write_str("plugin has no grants"),
            Self::NotGranted => f.write_str("not granted"),
            Self::OriginNotGranted => f.write_str("origin not granted"),
            Self::PathNotGranted => f.write_str("path outside the granted path prefix"),
            Self::MethodNotGranted => f.write_str("method not granted"),
            Self::Url(e) => write!(f, "url refused: {e}"),
            Self::ForbiddenHeader => f.write_str("header not allowed"),
            Self::TooLarge => f.write_str("request exceeds a size limit"),
            Self::RateLimited => f.write_str("rate limited"),
            Self::TooManyRedirects => f.write_str("too many redirects"),
            Self::InsecureRedirect => f.write_str("redirect from https to http"),
            Self::CredentialNotGranted => f.write_str("credential not granted"),
            Self::CredentialOriginNotAllowed => {
                f.write_str("credential may not be sent to this origin")
            }
            Self::CredentialSchemeNotAllowed => {
                f.write_str("credential may not be sent in this scheme")
            }
            Self::NotInStateCall => f.write_str("not available while a key's state is read"),
            Self::DialogNotUserInitiated => f.write_str(
                "dialogs open only in an action the user started (a key, a gesture or the app), \
                 not in one a schedule, an event or the agent's start ran",
            ),
            Self::NotUserInitiated => f.write_str(
                "pages open only in an action the user started (a key, a gesture or the app), \
                 not in one a schedule, an event or the agent's start ran",
            ),
            Self::PrivilegedNotUserInitiated => f.write_str(
                "this runs only in an action the user started (a key, a gesture or the app), \
                 not in one a schedule, an event or the agent's start ran",
            ),
            Self::NoSubcommand => {
                f.write_str("the arguments must start with a subcommand, not an option")
            }
            Self::NotImplemented => f.write_str("not supported by this version of DeckPilot"),
            Self::ConnectionMissing => f.write_str(
                "connection-missing: the connection is not one this action was given, or it was \
                 removed",
            ),
            Self::ConnectionDisabled => {
                f.write_str("connection-disabled: the connection is turned off in DeckPilot")
            }
            Self::EffectTargetNotPermitted => f.write_str(
                "effect-target-not-permitted: the plugin's key effects may not reach this key",
            ),
            Self::RedirectRefused => f.write_str(
                "redirect-refused: the server redirected the request away from the connection's \
                 address",
            ),
        }
    }
}

/// A fetch the network layer may perform, already normalized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedFetch {
    /// The normalized URL. The network layer must request exactly this URL,
    /// check every resolved address with [`check_connect_addr`], and send
    /// any redirect through [`Session::authorize_redirect`].
    pub url: Url,
    pub origin: Origin,
    pub method: HttpMethod,
    pub headers: Vec<Header>,
    pub body: Option<String>,
    /// A credential handle the broker allowed for this origin and scheme.
    /// The executor looks the secret up by `credential` (never from the
    /// plugin) and adds it as `scheme` prescribes.
    pub auth: Option<HttpAuth>,
    /// The request is within a user origin (G2) the user allowed on a
    /// private network: the network layer may then connect to private
    /// ranges (RFC 1918, carrier NAT, unique local IPv6;
    /// [`check_private_network_addr`]) besides public addresses. `false`
    /// for every other request: only public addresses
    /// ([`check_connect_addr`]). Loopback and link-local are never
    /// reachable either way.
    pub private_network: bool,
    /// Plugin API 1.14: the request is on this connection, bound to the
    /// invocation. The executor injects the connection's secret (never
    /// `auth`'s, which is then `None`), and every redirect must stay
    /// within the connection's origin and path prefix.
    pub connection: Option<String>,
}

/// What the agent may carry out.
#[derive(Debug, Clone, PartialEq)]
pub enum Allowed {
    Fetch(AllowedFetch),
    /// The executor must prefix the title with the plugin's display name.
    /// `severity` changes how it looks, never where it goes.
    Notify {
        title: String,
        body: String,
        severity: NotifySeverity,
    },
    Log {
        level: LogLevel,
        message: String,
    },
    /// The plugin's own storage (always granted while it is enabled). The
    /// executor scopes every storage operation by the session's plugin.
    StorageGet {
        key: String,
    },
    /// The executor must refuse the write when it would exceed `quota`
    /// (read per call, so a revoked `storage` grant applies at once).
    StorageSet {
        key: String,
        value: Value,
        quota: StorageQuota,
    },
    StorageDelete {
        key: String,
    },
    StorageKeys {
        prefix: Option<String>,
    },
    StorageUsage {
        quota: StorageQuota,
    },
    /// Whether a secret is stored for a granted credential slot. The
    /// executor answers `true` or `false`, never the secret.
    CredentialHas {
        key: String,
    },
    /// The plugin's own settings.
    SettingsGet,
    /// One of the plugin's own variables (relative id, always allowed for
    /// a plugin that has grants, rate limited). The executor checks the id
    /// and type against the manifest's declarations and adds the plugin's
    /// namespace; a plugin can never name another owner's variable.
    VariablePublish {
        id: String,
        value: Value,
    },
    /// Clears one of the plugin's variables, or (`None`) all of them.
    VariableClear {
        id: Option<String>,
    },
    /// Opens `url` in the user's browser. The URL is normalized (WHATWG,
    /// IDNA), `https`, without userinfo, and its origin is one the plugin
    /// was granted `openUrl` for; the executor must open exactly this URL
    /// and log at most its origin (the path and query may carry tokens).
    OpenUrl {
        url: Url,
        origin: Origin,
    },
    /// The invocation's run context (G8): what the caller handed to
    /// [`Session::authorize_in`], within the ABI's bounds, or
    /// [`RunContext::unknown`]. The executor returns exactly this.
    RunContext(RunContext),
    /// The agent's wall clock and local UTC offset (plugin API 1.1). The
    /// executor reads the clock; the broker has none of its own to give.
    TimeNow,
    /// `length` bytes (1 to 64, already checked and counted against the
    /// plugin's byte budget) from the operating system's CSPRNG, fresh for
    /// this call.
    RandomBytes {
        length: usize,
    },
    /// Shows a dialog the plugin was granted (`dialogs`, plugin API 1.5):
    /// `request` passed every bound of [`DialogRequest::validate`], and the
    /// run was started by the user. The executor shows it titled with the
    /// plugin's own name, at most one per plugin at a time, and checks the
    /// answer against `request` before the plugin sees it.
    DialogOpen {
        request: DialogRequest,
    },
    /// The app's language (plugin API 1.6). Always allowed.
    LocaleGet,
    /// `resource.resolve` (plugin API 1.9, X2): the executor resolves one
    /// handle for the invocation and adds the bound path only when
    /// `paths` is granted.
    ResourceResolve {
        request: ResourceResolve,
        paths: bool,
    },
    /// `resource.open` (X4), granted and in a run the user started.
    ResourceOpen {
        request: ResourceOpen,
    },
    /// `repository.open` (plugin API 1.13): `resources:open` of a manifest
    /// of `^1.13` or later, in a run the user started, within the rate of
    /// `resource.open`. The executor finds the project and the repository
    /// and opens its folder with the user's IDE settings.
    RepositoryOpen {
        request: RepositoryOpen,
    },
    /// `tool.run` (X3): granted for its tool and for `access`, within the
    /// run-origin rule. The executor checks the argument array against
    /// its policy before it runs anything.
    ToolRun {
        request: ToolRun,
        access: ToolAccess,
    },
    /// `url.openParam` (X5), granted and in a run the user started.
    OpenUrlParam {
        request: OpenUrlParam,
    },
    /// `project.current` (X6).
    ProjectCurrent,
    /// `project.list` (X6).
    ProjectList,
    /// `project.select` (X6), granted and in a run the user started.
    ProjectSelect {
        id: String,
    },
    /// `project.cycle` (X6), granted and in a run the user started.
    ProjectCycle {
        request: ProjectCycle,
    },
    /// `profile.read` (X9) with the granted scopes only.
    ProfileRead {
        scopes: std::collections::BTreeSet<ProfileScope>,
    },
    /// `call.state` (plugin API 1.16): granted `calls`, and the plugin is
    /// [`CALLS_PLUGIN`]. The executor answers the focused call's sanitised
    /// state only while the user's consent to observe calls holds.
    CallState,
    /// `call.control` (plugin API 1.16): granted `calls:control`, the
    /// plugin is [`CALLS_PLUGIN`], and the user started the run. The agent
    /// passes it through the state engine's gate (the call's state, the
    /// provider's capabilities, the user's consent to control calls) and
    /// answers the confirmed outcome.
    CallControl {
        action: deckpilot_plugin_abi::calls::CallAction,
    },
    /// `keyEffect.set` (plugin API 1.15): granted `keyEffects` with a
    /// scope that reaches the kind of target. The executor resolves the
    /// target against the invocation's trigger key, checks `scope` once
    /// more against the key it names, every bound of the effect, and the
    /// plugin's limits and rate.
    KeyEffectSet {
        request: deckpilot_plugin_abi::key_effects::KeyEffectSet,
        scope: deckpilot_plugin_abi::key_effects::KeyEffectsScope,
    },
    /// `keyEffect.clear` (plugin API 1.15): the plugin's own effects only.
    KeyEffectClear {
        request: deckpilot_plugin_abi::key_effects::KeyEffectClear,
        scope: deckpilot_plugin_abi::key_effects::KeyEffectsScope,
    },
    /// One of the plugin's own translation keys (plugin API 1.6): the
    /// executor resolves it against the locale files of the plugin the
    /// session belongs to, and nothing else. Always allowed.
    LocaleTranslate {
        request: deckpilot_plugin_abi::locale::Translate,
    },
    /// `connections.get` (plugin API 1.14): a connection the invocation is
    /// bound to. The executor answers its record without the secret.
    ConnectionGet {
        connection: String,
    },
    /// `connections.reportStatus` (plugin API 1.14): a reportable status
    /// and a detail code for a bound connection.
    ConnectionReportStatus {
        connection: String,
        status: deckpilot_plugin_abi::connections::ConnectionStatus,
        detail: Option<String>,
    },
    /// `time.sleep` (plugin API 1.14): at most
    /// [`MAX_SLEEP_MS`](deckpilot_plugin_abi::connections::MAX_SLEEP_MS).
    /// The executor also keeps a second of the invocation's deadline free
    /// and wakes at once when the invocation is interrupted.
    Sleep {
        ms: u32,
    },
    /// A Scripts bridge operation (plugin API 1.14) of `deckpilot.scripts`
    /// within its `scripts` ceiling. The agent's executor checks it again
    /// against the script's own grants (read at the call), the run's
    /// origin and the limits before anything happens.
    Script(Box<ScriptCall>),
}

/// The plugin the Scripts bridge answers, and no other
/// (`docs/scripts-bridge.md`).
pub const SCRIPTS_PLUGIN: &str = "deckpilot.scripts";

/// A Scripts bridge call the broker allowed.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptCall {
    /// The request as the guest sent it (validated).
    pub request: CapabilityRequest,
    /// The sub-ceiling it was allowed under.
    pub scope: ScriptScope,
    /// The plugin's `scripts` ceiling at the call.
    pub ceiling: ScriptsGrant,
}

#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "one short-lived value per capability call; boxing would only add an allocation"
)]
pub enum Decision {
    Allow(Allowed),
    Deny(DenyReason),
}

impl Decision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow(_))
    }

    pub fn denial(&self) -> Option<DenyReason> {
        match self {
            Self::Deny(r) => Some(*r),
            Self::Allow(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RateClass {
    Any,
    Http,
    Notify,
    Log,
    Storage,
    Variables,
    OpenUrl,
    OpenUrlWindow,
    Time,
    RandomBytes,
    Dialog,
    ToolRun,
    ToolModify,
    ResourceOpen,
    OpenUrlParam,
    ProjectSwitch,
    Scripts,
    /// Requests on connections, per plugin (plugin API 1.14).
    ConnectionHttp,
    Sleep,
    ConnectionReport,
    CallControl,
}

#[derive(Debug)]
struct Inner {
    grants: RwLock<HashMap<PluginId, Arc<Grants>>>,
    buckets: Mutex<HashMap<(PluginId, RateClass), Bucket>>,
    /// Requests per connection (plugin API 1.14): one slow or busy
    /// connection cannot starve another.
    connection_buckets: Mutex<HashMap<(PluginId, String), Bucket>>,
    limits: RateLimits,
    audit: Arc<dyn AuditSink>,
    clock: Arc<dyn Clock>,
    seq: Mutex<u64>,
}

/// The broker. Cheap to clone; all clones share grants, limits and audit.
#[derive(Debug, Clone)]
pub struct Broker {
    inner: Arc<Inner>,
}

impl Broker {
    pub fn new(audit: Arc<dyn AuditSink>, clock: Arc<dyn Clock>, limits: RateLimits) -> Self {
        Self {
            inner: Arc::new(Inner {
                grants: RwLock::new(HashMap::new()),
                buckets: Mutex::new(HashMap::new()),
                connection_buckets: Mutex::new(HashMap::new()),
                limits,
                audit,
                clock,
                seq: Mutex::new(0),
            }),
        }
    }

    /// Replaces a plugin's grants with those derived from its approved
    /// permissions. On error the previous grants stay unchanged.
    pub fn set_grants(
        &self,
        plugin: &PluginId,
        approved: &ApprovedPermissions,
    ) -> Result<(), GrantError> {
        let grants = Grants::derive(approved)?;
        self.write_grants().insert(plugin.clone(), Arc::new(grants));
        Ok(())
    }

    /// Revokes one origin. Effective on the next call. A credential slot
    /// that targets it is withheld from it too (and is unusable when it
    /// had no other origin); every other grant stays.
    pub fn revoke_origin(&self, plugin: &PluginId, origin: &Origin) {
        self.update(plugin, |g| {
            g.network.remove(origin);
            g.suspend_unreachable_credentials();
        });
    }

    /// Revokes one user-entered origin (G2), as granted (origin and path
    /// prefix). Effective on the next call. A credential slot that only
    /// this origin bound is unusable afterwards; one with a fixed origin
    /// keeps that origin.
    pub fn revoke_user_origin(&self, plugin: &PluginId, origin: &UserOrigin) {
        self.update(plugin, |g| {
            g.user_origins.retain(|u| u.origin != *origin);
            g.suspend_unreachable_credentials();
        });
    }

    /// Revokes one credential slot. Effective on the next call.
    pub fn revoke_credential(&self, plugin: &PluginId, key: &str) {
        self.update(plugin, |g| {
            g.credentials.remove(key);
            // No user origin injects it any more either.
            g.suspend_unreachable_credentials();
        });
    }

    /// Revokes opening URLs of one origin. Effective on the next call.
    pub fn revoke_open_url(&self, plugin: &PluginId, origin: &Origin) {
        self.update(plugin, |g| {
            g.open_url.remove(origin);
        });
    }

    /// Revokes showing dialogs. Effective on the next call.
    pub fn revoke_dialogs(&self, plugin: &PluginId) {
        self.update(plugin, |g| g.dialogs = false);
    }

    pub fn revoke_notifications(&self, plugin: &PluginId) {
        self.update(plugin, |g| g.notifications = false);
    }

    /// Revokes reporting key state. Effective on the next state call.
    pub fn revoke_key_state(&self, plugin: &PluginId) {
        self.update(plugin, |g| g.key_state = false);
    }

    /// Revokes everything; the plugin is unknown afterwards (only the
    /// always-on capabilities are denied too).
    pub fn remove_plugin(&self, plugin: &PluginId) {
        self.write_grants().remove(plugin);
        self.inner
            .connection_buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(owner, _), _| owner != plugin);
    }

    /// The plugin's **current** grant of `tool` (plugin API 1.9, X3), read
    /// per call: the agent checks it while a `tool.run` process runs and
    /// stops the process once the grant (or the sub-grant it used) is
    /// revoked.
    pub fn tool_grant(
        &self,
        plugin: &PluginId,
        tool: deckpilot_plugin_abi::privileged::Tool,
    ) -> Option<ToolGrant> {
        self.grants(plugin)?.tool(tool)
    }

    /// The plugin's `scripts` ceiling now (plugin API 1.14), for a
    /// running process's watcher: `None` once it is revoked.
    pub fn scripts_grant(&self, plugin: &PluginId) -> Option<ScriptsGrant> {
        self.grants(plugin)?.scripts
    }

    /// A session for the plugin whose host process the caller spawned. The
    /// session is the plugin's identity for every later decision.
    pub fn session(&self, plugin: PluginId) -> Session {
        Session {
            broker: self.clone(),
            plugin,
        }
    }

    fn update(&self, plugin: &PluginId, f: impl FnOnce(&mut Grants)) {
        let mut map = self.write_grants();
        if let Some(g) = map.get_mut(plugin) {
            let mut next = (**g).clone();
            f(&mut next);
            *g = Arc::new(next);
        }
    }

    fn write_grants(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<PluginId, Arc<Grants>>> {
        self.inner.grants.write().unwrap_or_else(|e| e.into_inner())
    }

    fn grants(&self, plugin: &PluginId) -> Option<Arc<Grants>> {
        self.inner
            .grants
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin)
            .cloned()
    }

    fn take(&self, plugin: &PluginId, class: RateClass) -> bool {
        self.take_n(plugin, class, 1)
    }

    /// Takes `n` tokens of `class` together, or none.
    fn take_n(&self, plugin: &PluginId, class: RateClass, n: u32) -> bool {
        let rate = match class {
            RateClass::Any => self.inner.limits.any,
            RateClass::Http => self.inner.limits.http,
            RateClass::Notify => self.inner.limits.notify,
            RateClass::Log => self.inner.limits.log,
            RateClass::Storage => self.inner.limits.storage,
            RateClass::Variables => self.inner.limits.variables,
            RateClass::OpenUrl => self.inner.limits.open_url,
            RateClass::OpenUrlWindow => self.inner.limits.open_url_window,
            RateClass::Time => self.inner.limits.time,
            RateClass::RandomBytes => self.inner.limits.random_bytes,
            RateClass::Dialog => self.inner.limits.dialog,
            RateClass::ToolRun => self.inner.limits.tool_run,
            RateClass::ToolModify => self.inner.limits.tool_modify,
            RateClass::ResourceOpen => self.inner.limits.resource_open,
            RateClass::OpenUrlParam => self.inner.limits.open_url_param,
            RateClass::ProjectSwitch => self.inner.limits.project_switch,
            RateClass::Scripts => self.inner.limits.scripts,
            RateClass::ConnectionHttp => self.inner.limits.connections_http,
            RateClass::Sleep => self.inner.limits.sleep,
            RateClass::ConnectionReport => self.inner.limits.connection_report,
            RateClass::CallControl => self.inner.limits.call_control,
        };
        let now = self.inner.clock.now();
        let mut buckets = self.inner.buckets.lock().unwrap_or_else(|e| e.into_inner());
        buckets
            .entry((plugin.clone(), class))
            .or_insert_with(|| Bucket::new(rate, now))
            .take_n(rate, now, n)
    }

    /// One request on `connection` (plugin API 1.14), against its own
    /// bucket.
    fn take_connection(&self, plugin: &PluginId, connection: &str) -> bool {
        let rate = self.inner.limits.connection_http;
        let now = self.inner.clock.now();
        let mut buckets = self
            .inner
            .connection_buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        buckets
            .entry((plugin.clone(), connection.to_owned()))
            .or_insert_with(|| Bucket::new(rate, now))
            .take_n(rate, now, 1)
    }

    /// An audit record for a decision without an [`Allowed`] value.
    fn audit_verdict(&self, plugin: &PluginId, op: &'static str, denied: Option<DenyReason>) {
        let seq = {
            let mut s = self.inner.seq.lock().unwrap_or_else(|e| e.into_inner());
            *s += 1;
            *s
        };
        self.inner.audit.record(AuditRecord {
            seq,
            at_ms: self.inner.clock.wall_ms(),
            plugin: plugin.clone(),
            op,
            target: None,
            decision: denied.map_or(AuditDecision::Allowed, AuditDecision::Denied),
        });
    }

    fn audit(
        &self,
        plugin: &PluginId,
        op: &'static str,
        target: Option<String>,
        decision: &Decision,
    ) {
        let seq = {
            let mut s = self.inner.seq.lock().unwrap_or_else(|e| e.into_inner());
            *s += 1;
            *s
        };
        self.inner.audit.record(AuditRecord {
            seq,
            at_ms: self.inner.clock.wall_ms(),
            plugin: plugin.clone(),
            op,
            target,
            decision: match decision {
                Decision::Allow(_) => AuditDecision::Allowed,
                Decision::Deny(r) => AuditDecision::Denied(*r),
            },
        });
    }
}

/// What the audit names of a `tool.run`: the tool and its subcommand
/// (`git status`, `docker compose up`), never another argument. A
/// subcommand that is not a plain word (an option, or text a plugin made
/// up) is `?`, so nothing a plugin passes reaches the log verbatim.
fn tool_target(run: &ToolRun) -> String {
    let plain = |word: &str| {
        !word.is_empty()
            && word.len() <= 32
            && word
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let subcommand = run
        .subcommand()
        .filter(|s| s.split(' ').all(plain))
        .unwrap_or_else(|| "?".to_owned());
    format!("{} {subcommand}", run.tool.as_str())
}

/// One plugin's view of the broker, bound to its channel.
#[derive(Debug)]
pub struct Session {
    broker: Broker,
    plugin: PluginId,
}

impl Session {
    pub fn plugin(&self) -> &PluginId {
        &self.plugin
    }

    /// The single decision point for capability requests, for a call
    /// whose run nobody described: like [`Session::authorize_in`] with no
    /// run context, so an operation only the user's own runs may use
    /// (`url.open`) is denied.
    pub fn authorize(&self, request: &CapabilityRequest) -> Decision {
        self.authorize_in(request, None)
    }

    /// The single decision point for capability requests of an invocation
    /// whose run `context` describes (G8): `url.open` is allowed only when
    /// the user started the run ([`RunContext::is_user_initiated`]), and
    /// `run.context` answers `context`. `None` counts as not started by
    /// the user.
    pub fn authorize_in(
        &self,
        request: &CapabilityRequest,
        context: Option<&RunContext>,
    ) -> Decision {
        self.authorize_bound(request, context, &BTreeSet::new())
    }

    /// [`Session::authorize_in`] for an invocation bound to `connections`
    /// (plugin API 1.14): the ids of the connections its parameters named,
    /// or the one the app named for its own query. A connection operation
    /// on any other id is refused (`connection-missing`), so a plugin can
    /// never pick a connection it was not given.
    pub fn authorize_bound(
        &self,
        request: &CapabilityRequest,
        context: Option<&RunContext>,
        connections: &BTreeSet<String>,
    ) -> Decision {
        let (decision, target) = self.decide(request, context, connections);
        let target = match request {
            CapabilityRequest::ToolRun(run) => Some(tool_target(run)),
            _ => target.as_ref().map(Origin::to_string),
        };
        self.broker
            .audit(&self.plugin, request.op(), target, &decision);
        decision
    }

    /// Whether the agent may ask this plugin for the state of a key now
    /// (plugin API 1.2): the plugin has grants and `keyState` is one of
    /// them. Read per call, so a revoked grant stops the next state call.
    /// Audited as `key.state`.
    pub fn authorize_key_state(&self) -> Result<(), DenyReason> {
        let verdict = match self.broker.grants(&self.plugin) {
            None => Err(DenyReason::UnknownPlugin),
            Some(grants) if !grants.key_state => Err(DenyReason::NotGranted),
            Some(_) => Ok(()),
        };
        self.broker
            .audit_verdict(&self.plugin, "key.state", verdict.err());
        verdict
    }

    /// The decision point for a capability request made **inside a state
    /// call**: only the operations of
    /// [`allowed_in_state`](deckpilot_plugin_abi::state::allowed_in_state)
    /// (reading the plugin's own storage and settings, the time, the run
    /// context, a log line), each still subject to its own grants and rate
    /// limits. Everything else is denied with [`DenyReason::NotInStateCall`]
    /// before any rate limit, and audited.
    pub fn authorize_state(&self, request: &CapabilityRequest) -> Decision {
        self.authorize_state_in(request, None)
    }

    /// [`Session::authorize_state`] with the state call's run context,
    /// which `run.context` answers (nobody started a run; the key's scope,
    /// plugin API 1.9).
    pub fn authorize_state_in(
        &self,
        request: &CapabilityRequest,
        context: Option<&RunContext>,
    ) -> Decision {
        self.authorize_state_bound(request, context, &BTreeSet::new())
    }

    /// [`Session::authorize_state_in`] for a key bound to `connections`
    /// (plugin API 1.14).
    pub fn authorize_state_bound(
        &self,
        request: &CapabilityRequest,
        context: Option<&RunContext>,
        connections: &BTreeSet<String>,
    ) -> Decision {
        if deckpilot_plugin_abi::state::allowed_in_state(request) {
            return self.authorize_bound(request, context, connections);
        }
        let decision = Decision::Deny(DenyReason::NotInStateCall);
        self.broker
            .audit(&self.plugin, request.op(), None, &decision);
        decision
    }

    /// Re-checks a redirect of an allowed fetch (`location` as received,
    /// resolved against the previous URL). `hop` counts from 1.
    pub fn authorize_redirect(
        &self,
        previous: &AllowedFetch,
        location: &str,
        hop: u32,
    ) -> Decision {
        let (decision, target) = self.decide_redirect(previous, location, hop);
        self.broker.audit(
            &self.plugin,
            "http.redirect",
            target.as_ref().map(Origin::to_string),
            &decision,
        );
        decision
    }

    fn decide(
        &self,
        request: &CapabilityRequest,
        context: Option<&RunContext>,
        bound: &BTreeSet<String>,
    ) -> (Decision, Option<Origin>) {
        let b = &self.broker;
        let Some(grants) = b.grants(&self.plugin) else {
            return (Decision::Deny(DenyReason::UnknownPlugin), None);
        };
        // The Scripts bridge has its own rate (a run polls and logs far
        // more often than other plugins call) and is bounded per run by
        // the host's call budgets; `project.list` is one of its operations
        // for a plugin that holds `scripts` and not `projectContext`.
        if let Some(scope) = request.script_scope().or_else(|| {
            (matches!(request, CapabilityRequest::ProjectList(_))
                && self.plugin.as_str() == SCRIPTS_PLUGIN)
                .then_some(ScriptScope::Projects)
        }) {
            return (self.decide_script(&grants, request, scope), None);
        }
        if !b.take(&self.plugin, RateClass::Any) {
            return (Decision::Deny(DenyReason::RateLimited), None);
        }
        if request.validate().is_err() {
            return (Decision::Deny(DenyReason::TooLarge), None);
        }
        match request {
            // Plugin API 1.14 (connections): only connections the
            // invocation is bound to, each against its own grant. A fetch
            // naming a connection is never checked as an ordinary fetch.
            CapabilityRequest::HttpFetch(
                f @ HttpFetch {
                    connection: Some(id),
                    ..
                },
            ) => self.decide_connection_fetch(&grants, f, id, bound),
            CapabilityRequest::ConnectionGet(c) => (
                match bound_connection(&grants, &c.connection, bound) {
                    Err(reason) => Decision::Deny(reason),
                    Ok(_) => Decision::Allow(Allowed::ConnectionGet {
                        connection: c.connection.clone(),
                    }),
                },
                None,
            ),
            CapabilityRequest::ConnectionReportStatus(r) => (
                match bound_connection(&grants, &r.connection, bound) {
                    Err(reason) => Decision::Deny(reason),
                    Ok(_) if !b.take(&self.plugin, RateClass::ConnectionReport) => {
                        Decision::Deny(DenyReason::RateLimited)
                    }
                    Ok(_) => Decision::Allow(Allowed::ConnectionReportStatus {
                        connection: r.connection.clone(),
                        status: r.status,
                        detail: r.detail.clone(),
                    }),
                },
                None,
            ),
            // Waiting reaches nothing of the user's; bounded per call and
            // by the invocation's deadline, rate limited.
            CapabilityRequest::TimeSleep(t) => (
                if b.take(&self.plugin, RateClass::Sleep) {
                    Decision::Allow(Allowed::Sleep { ms: t.ms })
                } else {
                    Decision::Deny(DenyReason::RateLimited)
                },
                None,
            ),
            CapabilityRequest::HttpFetch(f) => {
                let (url, origin) = match request_url(&grants, &f.url) {
                    Ok(v) => v,
                    Err(e) => return (Decision::Deny(DenyReason::Url(e)), None),
                };
                let d = match self.check_fetch(&grants, &url, &origin, f.method, &f.headers) {
                    Err(reason) => Err(reason),
                    Ok(route) => match check_auth(&grants, &origin, &url, f.auth.as_ref()) {
                        Some(reason) => Err(reason),
                        None => Ok(route),
                    },
                };
                let d = match d {
                    Err(reason) => Decision::Deny(reason),
                    Ok(_) if !b.take(&self.plugin, RateClass::Http) => {
                        Decision::Deny(DenyReason::RateLimited)
                    }
                    Ok(route) => Decision::Allow(Allowed::Fetch(AllowedFetch {
                        url,
                        origin: origin.clone(),
                        method: f.method,
                        headers: f.headers.clone(),
                        body: f.body.clone(),
                        auth: f.auth.clone(),
                        private_network: route.private_network,
                        connection: None,
                    })),
                };
                (d, Some(origin))
            }
            CapabilityRequest::Notify(n) => {
                let d = if !grants.notifications {
                    Decision::Deny(DenyReason::NotGranted)
                } else if !b.take(&self.plugin, RateClass::Notify) {
                    Decision::Deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(Allowed::Notify {
                        title: n.title.clone(),
                        body: n.body.clone(),
                        severity: n.severity.unwrap_or_default(),
                    })
                };
                (d, None)
            }
            CapabilityRequest::Log(l) => {
                let d = if b.take(&self.plugin, RateClass::Log) {
                    Decision::Allow(Allowed::Log {
                        level: l.level,
                        message: l.message.clone(),
                    })
                } else {
                    Decision::Deny(DenyReason::RateLimited)
                };
                (d, None)
            }
            CapabilityRequest::StorageGet(_)
            | CapabilityRequest::StorageSet(_)
            | CapabilityRequest::StorageDelete(_)
            | CapabilityRequest::StorageKeys(_)
            | CapabilityRequest::StorageUsage(_) => {
                if !b.take(&self.plugin, RateClass::Storage) {
                    return (Decision::Deny(DenyReason::RateLimited), None);
                }
                let quota = grants.storage_quota();
                let allowed = match request {
                    CapabilityRequest::StorageGet(k) => Allowed::StorageGet { key: k.key.clone() },
                    CapabilityRequest::StorageDelete(k) => {
                        Allowed::StorageDelete { key: k.key.clone() }
                    }
                    CapabilityRequest::StorageSet(s) => Allowed::StorageSet {
                        key: s.key.clone(),
                        value: s.value.clone(),
                        quota,
                    },
                    CapabilityRequest::StorageKeys(p) => Allowed::StorageKeys {
                        prefix: p.prefix.clone(),
                    },
                    _ => Allowed::StorageUsage { quota },
                };
                (Decision::Allow(allowed), None)
            }
            CapabilityRequest::CredentialHas(c) => {
                let d = if grants.credentials.contains_key(&c.credential) {
                    Decision::Allow(Allowed::CredentialHas {
                        key: c.credential.clone(),
                    })
                } else {
                    Decision::Deny(DenyReason::CredentialNotGranted)
                };
                (d, None)
            }
            CapabilityRequest::SettingsGet(_) => (Decision::Allow(Allowed::SettingsGet), None),
            // Plugin API 1.6: the app's language and the plugin's own
            // translations, always allowed (the executor resolves only the
            // plugin's own keys, and the host counts the calls of an
            // invocation).
            CapabilityRequest::LocaleGet(_) => (Decision::Allow(Allowed::LocaleGet), None),
            CapabilityRequest::LocaleTranslate(t) => (
                Decision::Allow(Allowed::LocaleTranslate { request: t.clone() }),
                None,
            ),
            // Plugin API 1.1: always allowed while the plugin has grants,
            // rate limited. Neither reaches anything of the user's.
            CapabilityRequest::TimeNow(_) => {
                let d = if b.take(&self.plugin, RateClass::Time) {
                    Decision::Allow(Allowed::TimeNow)
                } else {
                    Decision::Deny(DenyReason::RateLimited)
                };
                (d, None)
            }
            // Counted in bytes; the length was bounded by `validate`.
            CapabilityRequest::RandomBytes(r) => {
                let d = if b.take_n(&self.plugin, RateClass::RandomBytes, r.length) {
                    Decision::Allow(Allowed::RandomBytes {
                        length: r.length as usize,
                    })
                } else {
                    Decision::Deny(DenyReason::RateLimited)
                };
                (d, None)
            }
            // The invocation's own run only (G8), always allowed.
            CapabilityRequest::RunContext(_) => {
                let context = context.cloned().unwrap_or_else(RunContext::unknown);
                (
                    Decision::Allow(Allowed::RunContext(context.bounded())),
                    None,
                )
            }
            // `openUrl` (design §5.2): the request URL goes through the
            // same strict parser as a fetch (https only, no userinfo, no
            // IP literal or local name, no control characters), and its
            // exact origin must be granted: a declared host, or a server
            // the user entered and allowed whose pages may be opened (only
            // such a server may be a private host). Audited by origin only.
            CapabilityRequest::OpenUrl(o) => {
                let (url, origin) = match open_url_target(&grants, &o.url, bound) {
                    Ok(v) => v,
                    Err(e) => return (Decision::Deny(DenyReason::Url(e)), None),
                };
                let granted = grants.open_url.contains(&origin)
                    || grants
                        .user_origins
                        .iter()
                        .any(|u| u.open_url && u.origin.origin() == &origin)
                    // Plugin API 1.14: pages of a connection the invocation
                    // is bound to (`openUrl.connections`), enabled.
                    || bound_web_origins(&grants, bound).any(|(web, _)| web == &origin);
                let d = if url.as_str().len() > deckpilot_plugin_abi::limits::MAX_OPEN_URL_LEN {
                    // Normalizing (punycode, percent-encoding) made it longer.
                    Decision::Deny(DenyReason::TooLarge)
                } else if !granted {
                    Decision::Deny(DenyReason::OriginNotGranted)
                } else if !context.is_some_and(RunContext::is_user_initiated) {
                    // Only in runs the user started (G8), checked before
                    // the rate limits so a refused call uses none.
                    Decision::Deny(DenyReason::NotUserInitiated)
                } else if !b.take(&self.plugin, RateClass::OpenUrl)
                    || !b.take(&self.plugin, RateClass::OpenUrlWindow)
                {
                    Decision::Deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(Allowed::OpenUrl {
                        url,
                        origin: origin.clone(),
                    })
                };
                (d, Some(origin))
            }
            // Plugin dialogs (plugin API 1.5): granted, only in runs the
            // user started (checked before the rate limit, like
            // `url.open`, so a refused call uses none), 6 per minute.
            CapabilityRequest::DialogOpen(request) => {
                let d = if !grants.dialogs {
                    Decision::Deny(DenyReason::NotGranted)
                } else if !context.is_some_and(RunContext::is_user_initiated) {
                    Decision::Deny(DenyReason::DialogNotUserInitiated)
                } else if !b.take(&self.plugin, RateClass::Dialog) {
                    Decision::Deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(Allowed::DialogOpen {
                        request: request.clone(),
                    })
                };
                (d, None)
            }
            CapabilityRequest::ResourceResolve(_)
            | CapabilityRequest::ResourceOpen(_)
            | CapabilityRequest::RepositoryOpen(_)
            | CapabilityRequest::ToolRun(_)
            | CapabilityRequest::OpenUrlParam(_)
            | CapabilityRequest::ProjectCurrent(_)
            | CapabilityRequest::ProjectList(_)
            | CapabilityRequest::ProjectSelect(_)
            | CapabilityRequest::ProjectCycle(_)
            | CapabilityRequest::ProfileRead(_) => {
                (self.decide_privileged(&grants, request, context), None)
            }
            // Decided before the shared rate limit (`decide_script`).
            CapabilityRequest::ScriptLoad(_)
            | CapabilityRequest::ScriptPoll(_)
            | CapabilityRequest::ScriptLog(_)
            | CapabilityRequest::ScriptSleep(_)
            | CapabilityRequest::ScriptConfirm(_)
            | CapabilityRequest::ProjectRepositories(_)
            | CapabilityRequest::FsExists(_)
            | CapabilityRequest::FsStat(_)
            | CapabilityRequest::FsList(_)
            | CapabilityRequest::FsMkdir(_)
            | CapabilityRequest::FsReadFile(_)
            | CapabilityRequest::FsWriteFile(_)
            | CapabilityRequest::FsWriteOpen(_)
            | CapabilityRequest::FsWriteChunk(_)
            | CapabilityRequest::FsWriteCommit(_)
            | CapabilityRequest::FsWriteAbort(_)
            | CapabilityRequest::FsCopy(_)
            | CapabilityRequest::FsMove(_)
            | CapabilityRequest::FsRemove(_)
            | CapabilityRequest::FsRemoveContents(_)
            | CapabilityRequest::ProcessRun(_)
            | CapabilityRequest::ShellRun(_)
            | CapabilityRequest::ShellAvailable(_) => {
                unreachable!("the Scripts bridge is decided by decide_script")
            }
            CapabilityRequest::CallState(_) | CapabilityRequest::CallControl(_) => {
                (self.decide_calls(&grants, request, context), None)
            }
            // Plugin API 1.15: the grant's scope must reach the kind of
            // target; the executor checks the key itself, the effect's
            // bounds and the plugin's limits and rate (one place, shared
            // with DeckPilot's own Set Key Effect).
            CapabilityRequest::KeyEffectSet(set) => (
                match grants.key_effects {
                    None => Decision::Deny(DenyReason::NotGranted),
                    Some(scope) if !scope.covers(set.target.needs()) => {
                        Decision::Deny(DenyReason::EffectTargetNotPermitted)
                    }
                    Some(scope) => Decision::Allow(Allowed::KeyEffectSet {
                        request: set.clone(),
                        scope,
                    }),
                },
                None,
            ),
            CapabilityRequest::KeyEffectClear(clear) => (
                match grants.key_effects {
                    None => Decision::Deny(DenyReason::NotGranted),
                    Some(scope)
                        if clear
                            .target
                            .as_ref()
                            .is_some_and(|target| !scope.covers(target.needs())) =>
                    {
                        Decision::Deny(DenyReason::EffectTargetNotPermitted)
                    }
                    Some(scope) => Decision::Allow(Allowed::KeyEffectClear {
                        request: clear.clone(),
                        scope,
                    }),
                },
                None,
            ),
            // Own variables (design §5.2): always granted, rate limited.
            CapabilityRequest::VariablesPublish(_) | CapabilityRequest::VariablesClear(_) => {
                if !b.take(&self.plugin, RateClass::Variables) {
                    return (Decision::Deny(DenyReason::RateLimited), None);
                }
                let allowed = match request {
                    CapabilityRequest::VariablesPublish(p) => Allowed::VariablePublish {
                        id: p.id.clone(),
                        value: p.value.clone(),
                    },
                    CapabilityRequest::VariablesClear(c) => {
                        Allowed::VariableClear { id: c.id.clone() }
                    }
                    _ => unreachable!("matched above"),
                };
                (Decision::Allow(allowed), None)
            }
        }
    }

    /// The Scripts bridge (plugin API 1.14, `docs/scripts-bridge.md`):
    /// only `deckpilot.scripts`, only with the `scripts` permission, and
    /// only the operations of the sub-ceilings it holds (`fs`, `process`,
    /// `shell`; the run's own operations and the projects with any). The
    /// agent decides each allowed call again against the script's own
    /// grants, the run's origin and the limits.
    fn decide_script(
        &self,
        grants: &Grants,
        request: &CapabilityRequest,
        scope: ScriptScope,
    ) -> Decision {
        let deny = Decision::Deny;
        if self.plugin.as_str() != SCRIPTS_PLUGIN {
            return deny(DenyReason::NotGranted);
        }
        let Some(ceiling) = grants.scripts else {
            return deny(DenyReason::NotGranted);
        };
        if !self.broker.take(&self.plugin, RateClass::Scripts) {
            return deny(DenyReason::RateLimited);
        }
        if request.validate().is_err() {
            return deny(DenyReason::TooLarge);
        }
        let held = match scope {
            ScriptScope::Run | ScriptScope::Projects => true,
            ScriptScope::Fs => ceiling.fs,
            ScriptScope::Process => ceiling.process,
            ScriptScope::Shell => ceiling.shell,
        };
        if !held {
            return deny(DenyReason::NotGranted);
        }
        Decision::Allow(Allowed::Script(Box::new(ScriptCall {
            request: request.clone(),
            scope,
            ceiling,
        })))
    }

    /// Plugin API 1.9's operations (`docs/marketplace/module-migration.md`
    /// §7): deny by default, each against its own grant, then the run's
    /// origin where the review restricts it (checked before the rate
    /// limits, so a refused call uses none), then its rate.
    fn decide_privileged(
        &self,
        grants: &Grants,
        request: &CapabilityRequest,
        context: Option<&RunContext>,
    ) -> Decision {
        use deckpilot_plugin_abi::capability::{RunCause, RunTrigger};
        let b = &self.broker;
        let user = context.is_some_and(RunContext::is_user_initiated);
        let deny = Decision::Deny;
        match request {
            CapabilityRequest::ResourceResolve(r) => match grants.resources {
                None => deny(DenyReason::NotGranted),
                Some(granted) => Decision::Allow(Allowed::ResourceResolve {
                    request: r.clone(),
                    paths: granted.paths,
                }),
            },
            CapabilityRequest::ResourceOpen(o) => {
                if !grants.resources.is_some_and(|r| r.open) {
                    deny(DenyReason::NotGranted)
                } else if !user {
                    deny(DenyReason::PrivilegedNotUserInitiated)
                } else if !b.take(&self.plugin, RateClass::ResourceOpen) {
                    deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(Allowed::ResourceOpen { request: o.clone() })
                }
            }
            // Plugin API 1.13: as `resource.open`, sharing its rate.
            CapabilityRequest::RepositoryOpen(o) => {
                if !grants.resources.is_some_and(|r| r.open && r.repositories) {
                    deny(DenyReason::NotGranted)
                } else if !user {
                    deny(DenyReason::PrivilegedNotUserInitiated)
                } else if !b.take(&self.plugin, RateClass::ResourceOpen) {
                    deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(Allowed::RepositoryOpen { request: o.clone() })
                }
            }
            CapabilityRequest::ToolRun(run) => {
                let Some(granted) = grants.tools.get(&run.tool) else {
                    return deny(DenyReason::NotGranted);
                };
                let Some(access) = run.access() else {
                    return deny(DenyReason::NoSubcommand);
                };
                // A work session the user started may bring services up
                // and down ("start work, compose up"), never a schedule,
                // an event or the agent's start (X3c).
                let work_session = context.is_some_and(|c| {
                    c.trigger == RunTrigger::Workflow && c.cause == Some(RunCause::WorkSession)
                });
                match access {
                    ToolAccess::Network if !granted.network => deny(DenyReason::NotGranted),
                    ToolAccess::Modify if !granted.modify => deny(DenyReason::NotGranted),
                    ToolAccess::Modify if !user && !work_session => {
                        deny(DenyReason::PrivilegedNotUserInitiated)
                    }
                    _ if !b.take(&self.plugin, RateClass::ToolRun) => deny(DenyReason::RateLimited),
                    ToolAccess::Modify if !b.take(&self.plugin, RateClass::ToolModify) => {
                        deny(DenyReason::RateLimited)
                    }
                    _ => Decision::Allow(Allowed::ToolRun {
                        request: run.clone(),
                        access,
                    }),
                }
            }
            CapabilityRequest::OpenUrlParam(o) => {
                if !grants.open_url_from_params {
                    deny(DenyReason::NotGranted)
                } else if !user {
                    deny(DenyReason::PrivilegedNotUserInitiated)
                } else if !b.take(&self.plugin, RateClass::OpenUrlParam)
                    || !b.take(&self.plugin, RateClass::OpenUrlWindow)
                {
                    deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(Allowed::OpenUrlParam { request: o.clone() })
                }
            }
            CapabilityRequest::ProjectCurrent(_) | CapabilityRequest::ProjectList(_) => {
                match (grants.project_context, request) {
                    (None, _) => deny(DenyReason::NotGranted),
                    (Some(_), CapabilityRequest::ProjectCurrent(_)) => {
                        Decision::Allow(Allowed::ProjectCurrent)
                    }
                    (Some(_), _) => Decision::Allow(Allowed::ProjectList),
                }
            }
            CapabilityRequest::ProjectSelect(_) | CapabilityRequest::ProjectCycle(_) => {
                if grants.project_context != Some(true) {
                    deny(DenyReason::NotGranted)
                } else if !user {
                    // Never from a lifecycle event, a schedule or the
                    // agent's start: no loop on `ProjectChanged` (X6).
                    deny(DenyReason::PrivilegedNotUserInitiated)
                } else if !b.take(&self.plugin, RateClass::ProjectSwitch) {
                    deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(match request {
                        CapabilityRequest::ProjectSelect(p) => {
                            Allowed::ProjectSelect { id: p.id.clone() }
                        }
                        CapabilityRequest::ProjectCycle(c) => Allowed::ProjectCycle { request: *c },
                        _ => unreachable!("matched above"),
                    })
                }
            }
            CapabilityRequest::ProfileRead(_) => {
                if grants.profile.is_empty() {
                    deny(DenyReason::NotGranted)
                } else {
                    Decision::Allow(Allowed::ProfileRead {
                        scopes: grants.profile.clone(),
                    })
                }
            }
            _ => unreachable!("only plugin API 1.9's operations come here"),
        }
    }

    /// Plugin API 1.16's operations (`docs/calls.md`): only for the plugin
    /// [`CALLS_PLUGIN`], whatever another plugin was granted (a grant record
    /// for another plugin is refused here too), each against its own
    /// grant; `call.control` only in a run the user started (checked
    /// before the rate limit, so a refused call uses none), 4 per second.
    fn decide_calls(
        &self,
        grants: &Grants,
        request: &CapabilityRequest,
        context: Option<&RunContext>,
    ) -> Decision {
        if self.plugin.as_str() != CALLS_PLUGIN {
            return Decision::Deny(DenyReason::NotGranted);
        }
        match request {
            CapabilityRequest::CallState(_) => match grants.calls {
                None => Decision::Deny(DenyReason::NotGranted),
                Some(_) => Decision::Allow(Allowed::CallState),
            },
            CapabilityRequest::CallControl(control) => {
                if grants.calls != Some(true) {
                    Decision::Deny(DenyReason::NotGranted)
                } else if !context.is_some_and(RunContext::is_user_initiated) {
                    Decision::Deny(DenyReason::PrivilegedNotUserInitiated)
                } else if !self.broker.take(&self.plugin, RateClass::CallControl) {
                    Decision::Deny(DenyReason::RateLimited)
                } else {
                    Decision::Allow(Allowed::CallControl {
                        action: control.action,
                    })
                }
            }
            _ => unreachable!("only plugin API 1.16's operations come here"),
        }
    }

    /// Whether a fetch may go to `url`: a network grant of its exact
    /// origin, or a user origin (G2) of its exact origin whose path prefix
    /// contains it, either with the method; and allowed headers.
    fn check_fetch(
        &self,
        grants: &Grants,
        url: &Url,
        origin: &Origin,
        method: HttpMethod,
        headers: &[Header],
    ) -> Result<Route, DenyReason> {
        let route = route(grants, url, origin, method)?;
        if headers.iter().any(|h| !header_allowed(h)) {
            return Err(DenyReason::ForbiddenHeader);
        }
        Ok(route)
    }

    fn decide_redirect(
        &self,
        previous: &AllowedFetch,
        location: &str,
        hop: u32,
    ) -> (Decision, Option<Origin>) {
        let Some(grants) = self.broker.grants(&self.plugin) else {
            return (Decision::Deny(DenyReason::UnknownPlugin), None);
        };
        if hop == 0 || hop > MAX_REDIRECTS {
            return (Decision::Deny(DenyReason::TooManyRedirects), None);
        }
        if location
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        {
            return (
                Decision::Deny(DenyReason::Url(OriginError::IllegalCharacters)),
                None,
            );
        }
        let Ok(joined) = previous.url.join(location) else {
            return (
                Decision::Deny(DenyReason::Url(OriginError::Unparsable)),
                None,
            );
        };
        // Every fetch is https; a redirect to http is refused below in any
        // case, but named as what it is.
        if joined.scheme() == "http" {
            return (Decision::Deny(DenyReason::InsecureRedirect), None);
        }
        // Plugin API 1.14: a request on a connection stays on it.
        if let Some(id) = &previous.connection {
            return self.decide_connection_redirect(&grants, previous, id, &joined);
        }
        // Re-run the full request check on the absolute URL: a redirect to
        // http:, to an IP literal, to userinfo or to an origin that is not
        // granted (or outside a user origin's path prefix) is denied
        // exactly like a direct request. Whether it may reach a private
        // network is decided for the new URL alone.
        let (url, origin) = match request_url(&grants, joined.as_str()) {
            Ok(v) => v,
            Err(e) => return (Decision::Deny(DenyReason::Url(e)), None),
        };
        // A credential never follows a redirect off its original origin
        // (design §5.5), and is re-checked against the current grants.
        let auth_check = || {
            if previous.auth.is_some() && origin != previous.origin {
                Some(DenyReason::CredentialOriginNotAllowed)
            } else {
                check_auth(&grants, &origin, &url, previous.auth.as_ref())
            }
        };
        let checked = self
            .check_fetch(&grants, &url, &origin, previous.method, &previous.headers)
            .and_then(|route| auth_check().map_or(Ok(route), Err));
        let d = match checked {
            Err(r) => Decision::Deny(r),
            Ok(route) => Decision::Allow(Allowed::Fetch(AllowedFetch {
                url,
                origin: origin.clone(),
                method: previous.method,
                headers: previous.headers.clone(),
                body: previous.body.clone(),
                auth: previous.auth.clone(),
                private_network: route.private_network,
                connection: None,
            })),
        };
        (d, Some(origin))
    }
}

impl Session {
    /// `http.fetch` on a connection (plugin API 1.14): bound, granted and
    /// enabled; exactly its origin, within its path prefix, one of its
    /// methods; no forbidden header and never the header its secret goes
    /// in; its own rate and the plugin's.
    fn decide_connection_fetch(
        &self,
        grants: &Grants,
        f: &HttpFetch,
        id: &str,
        bound: &BTreeSet<String>,
    ) -> (Decision, Option<Origin>) {
        let b = &self.broker;
        let grant = match bound_connection(grants, id, bound) {
            Ok(grant) => grant,
            Err(reason) => return (Decision::Deny(reason), None),
        };
        let (url, origin) = match connection_url(grant, &f.url) {
            Ok(v) => v,
            Err(e) => return (Decision::Deny(e), None),
        };
        let checked = check_connection_request(grant, &url, &origin, f.method, &f.headers);
        let d = match checked {
            Err(reason) => Decision::Deny(reason),
            Ok(())
                // The connection's own rate first: a connection over its
                // rate uses nothing of the plugin's.
                if !b.take_connection(&self.plugin, id)
                    || !b.take(&self.plugin, RateClass::ConnectionHttp) =>
            {
                Decision::Deny(DenyReason::RateLimited)
            }
            Ok(()) => Decision::Allow(Allowed::Fetch(AllowedFetch {
                url,
                origin: origin.clone(),
                method: f.method,
                headers: f.headers.clone(),
                body: f.body.clone(),
                auth: None,
                private_network: grant.private_network,
                connection: Some(id.to_owned()),
            })),
        };
        (d, Some(origin))
    }

    /// A redirect of a request on a connection: only within the same
    /// connection's origin and path prefix (re-checked against its
    /// current grant, so a connection turned off meanwhile stops it);
    /// anything else, another connection's server included, is
    /// `redirect-refused`.
    fn decide_connection_redirect(
        &self,
        grants: &Grants,
        previous: &AllowedFetch,
        id: &str,
        joined: &Url,
    ) -> (Decision, Option<Origin>) {
        let Some(grant) = grants.connections.get(id) else {
            return (Decision::Deny(DenyReason::ConnectionMissing), None);
        };
        if !grant.enabled {
            return (Decision::Deny(DenyReason::ConnectionDisabled), None);
        }
        let (url, origin) = match connection_url(grant, joined.as_str()) {
            Ok(v) => v,
            // Not even a URL of the connection's server.
            Err(_) => return (Decision::Deny(DenyReason::RedirectRefused), None),
        };
        let d = match check_connection_request(
            grant,
            &url,
            &origin,
            previous.method,
            &previous.headers,
        ) {
            Err(
                DenyReason::OriginNotGranted
                | DenyReason::PathNotGranted
                | DenyReason::MethodNotGranted
                | DenyReason::ForbiddenHeader,
            ) => Decision::Deny(DenyReason::RedirectRefused),
            Err(reason) => Decision::Deny(reason),
            Ok(()) => Decision::Allow(Allowed::Fetch(AllowedFetch {
                url,
                origin: origin.clone(),
                method: previous.method,
                headers: previous.headers.clone(),
                body: previous.body.clone(),
                auth: None,
                private_network: grant.private_network,
                connection: Some(id.to_owned()),
            })),
        };
        (d, Some(origin))
    }
}

/// The grant of connection `id` when the invocation is bound to it and it
/// is enabled. An id outside the binding and an id without a grant are the
/// same refusal, so a plugin learns nothing about connections it was not
/// given.
fn bound_connection<'a>(
    grants: &'a Grants,
    id: &str,
    bound: &BTreeSet<String>,
) -> Result<&'a ConnectionGrant, DenyReason> {
    let grant = bound
        .contains(id)
        .then(|| grants.connections.get(id))
        .flatten()
        .ok_or(DenyReason::ConnectionMissing)?;
    if grant.enabled {
        Ok(grant)
    } else {
        Err(DenyReason::ConnectionDisabled)
    }
}

/// The web origins of the bound, enabled connections whose pages may be
/// opened, each with whether it may be on a private network.
fn bound_web_origins<'a>(
    grants: &'a Grants,
    bound: &'a BTreeSet<String>,
) -> impl Iterator<Item = (&'a Origin, bool)> + 'a {
    bound
        .iter()
        .filter_map(|id| grants.connections.get(id))
        .filter(|g| g.enabled && g.open_url)
        .map(|g| (&g.web, g.private_network && g.api.private_host()))
}

/// The normalized URL and origin of a request on a connection: by the
/// strict rules, or, for a connection the user allowed on a private
/// network whose host is an IP literal or a local name, by the private
/// rules; then exactly the connection's origin.
fn connection_url(grant: &ConnectionGrant, text: &str) -> Result<(Url, Origin), DenyReason> {
    let parsed = match origin::parse_request_url(text) {
        Err(OriginError::IpLiteralNotAllowed | OriginError::InvalidHost)
            if grant.private_network && grant.api.private_host() =>
        {
            origin::parse_private_request_url(text)
        }
        other => other,
    };
    let (url, origin) = parsed.map_err(DenyReason::Url)?;
    if &origin != grant.api.origin() {
        return Err(DenyReason::OriginNotGranted);
    }
    Ok((url, origin))
}

fn check_connection_request(
    grant: &ConnectionGrant,
    url: &Url,
    origin: &Origin,
    method: HttpMethod,
    headers: &[Header],
) -> Result<(), DenyReason> {
    if !grant.api.matches(origin, url) {
        return Err(DenyReason::PathNotGranted);
    }
    if !grant.methods.contains(&method) {
        return Err(DenyReason::MethodNotGranted);
    }
    let secret_header = |h: &Header| {
        grant
            .header_name
            .as_deref()
            .is_some_and(|name| h.name.eq_ignore_ascii_case(name))
    };
    if headers
        .iter()
        .any(|h| !header_allowed(h) || secret_header(h))
    {
        return Err(DenyReason::ForbiddenHeader);
    }
    Ok(())
}

/// How an allowed fetch may be carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Route {
    /// Within a user origin the user allowed on a private network.
    private_network: bool,
}

/// The normalized URL and origin of a request: by the strict rules, or,
/// for a host on a private network (an IP literal or a local name), only
/// when a granted user origin may be on one. Otherwise the strict error
/// stands, so nothing changes for a plugin without such a grant.
fn request_url(grants: &Grants, text: &str) -> Result<(Url, Origin), OriginError> {
    match origin::parse_request_url(text) {
        Err(strict @ (OriginError::IpLiteralNotAllowed | OriginError::InvalidHost))
            if grants
                .user_origins
                .iter()
                .any(|u| u.private_network && u.origin.private_host()) =>
        {
            let (url, origin) = origin::parse_private_request_url(text).map_err(|_| strict)?;
            let granted = grants
                .user_origins
                .iter()
                .any(|u| u.private_network && u.origin.origin() == &origin);
            if granted {
                Ok((url, origin))
            } else {
                Err(strict)
            }
        }
        other => other,
    }
}

/// The normalized URL and origin of a page to open: by the strict rules,
/// or, for a host on a private network (an IP literal or a local name),
/// only when it is exactly a server the user allowed on a private network
/// and whose pages may be opened. Otherwise the strict error stands.
fn open_url_target(
    grants: &Grants,
    text: &str,
    bound: &BTreeSet<String>,
) -> Result<(Url, Origin), OriginError> {
    match origin::parse_request_url(text) {
        Err(strict @ (OriginError::IpLiteralNotAllowed | OriginError::InvalidHost)) => {
            let opens = |origin: &Origin| {
                grants.user_origins.iter().any(|u| {
                    u.open_url
                        && u.private_network
                        && u.origin.private_host()
                        && u.origin.origin() == origin
                }) || bound_web_origins(grants, bound)
                    .any(|(web, private)| private && web == origin)
            };
            match origin::parse_private_request_url(text) {
                Ok((url, origin)) if opens(&origin) => Ok((url, origin)),
                _ => Err(strict),
            }
        }
        other => other,
    }
}

/// Which grant allows `method` to `url`. A fixed network grant of the
/// origin goes first (public addresses only); then the user origins of
/// that origin whose path prefix contains the URL.
fn route(
    grants: &Grants,
    url: &Url,
    origin: &Origin,
    method: HttpMethod,
) -> Result<Route, DenyReason> {
    let mut reason = DenyReason::OriginNotGranted;
    if let Some(methods) = grants.network.get(origin) {
        if methods.contains(&method) {
            return Ok(Route {
                private_network: false,
            });
        }
        reason = DenyReason::MethodNotGranted;
    }
    let mut found = None;
    for user in grants
        .user_origins
        .iter()
        .filter(|u| u.origin.origin() == origin)
    {
        if !user.origin.matches(origin, url) {
            if reason == DenyReason::OriginNotGranted {
                reason = DenyReason::PathNotGranted;
            }
            continue;
        }
        if !user.methods.contains(&method) {
            reason = DenyReason::MethodNotGranted;
            continue;
        }
        // A private host is reachable only with the private consent
        // (never granted otherwise, `Grants::derive`).
        let private_network = user.private_network;
        found = Some(found.map_or(private_network, |p: bool| p || private_network));
    }
    found
        .map(|private_network| Route { private_network })
        .ok_or(reason)
}

fn check_auth(
    grants: &Grants,
    origin: &Origin,
    url: &Url,
    auth: Option<&HttpAuth>,
) -> Option<DenyReason> {
    let auth = auth?;
    let Some(slot) = grants.credentials.get(&auth.credential) else {
        return Some(DenyReason::CredentialNotGranted);
    };
    // Its fixed origins, or a user origin (with its path prefix) that the
    // slot is bound to.
    let bound = || {
        grants
            .user_origins
            .iter()
            .any(|u| u.credentials.contains(&auth.credential) && u.origin.matches(origin, url))
    };
    if !slot.origins.contains(origin) && !bound() {
        return Some(DenyReason::CredentialOriginNotAllowed);
    }
    if !slot.schemes.contains(&auth.scheme) {
        return Some(DenyReason::CredentialSchemeNotAllowed);
    }
    None
}

fn header_allowed(h: &Header) -> bool {
    let name = h.name.to_ascii_lowercase();
    let token = !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c));
    let value_ok = !h.value.bytes().any(|c| c == b'\r' || c == b'\n' || c == 0);
    token
        && value_ok
        && !FORBIDDEN_HEADERS.contains(&name.as_str())
        && !FORBIDDEN_HEADER_PREFIXES
            .iter()
            .any(|p| name.starts_with(p))
}
