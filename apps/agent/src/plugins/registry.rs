//! The registry the agent installs from, read through a
//! [`RegistrySource`] and verified by `RegistryClient` against trusted
//! root keys:
//!
//! - a local directory laid out as the publishing tool writes it
//!   (`site/v1/` for the signed documents, `releases/` for the packages),
//!   `--plugin-registry <dir>`;
//! - or a registry served over HTTPS (`fetch.rs`),
//!   `--plugin-registry-url <https URL of site/>`, with packages from the
//!   pinned release URL or `--plugin-registry-releases-url`.
//!
//! The root keys are embedded at build time
//! (`DECKPILOT_REGISTRY_ROOT_PUBKEYS`, `deckpilot_plugin_registry::roots`)
//! or given as a `roots.json` at run time (`--plugin-registry-roots`). A
//! configured file overrides embedded roots only in debug and `test-hooks`
//! builds; a release build with embedded roots ignores it (and says so in
//! the log). Without either, nothing is fetched and the registry reports
//! "not configured" (every build today: no roots are embedded yet). With
//! roots and no other registry named, the official site
//! [`DEFAULT_REGISTRY_URL`] is used.
//!
//! The verified state (trust state and index cache) is kept in
//! `<data dir>/plugin-registry/` by the crate's `FileTrustStore`, and the
//! verified detail documents in `details/` below it, so browsing and the
//! freshness report work offline. Details are content-addressed (the
//! verified index pins their sha256), so a cached one is re-checked
//! against the index each time it is read and never trusted by itself.
//!
//! The registry's storefront (editorial placements, listings and their
//! images) is fetched after each refresh and kept beside the state
//! (`storefront.rs`); it never changes what a refresh or an install does.
//!
//! A refresh that could not reach the registry or was refused while the
//! verified state cannot be used for installs is tried again by the plugin
//! worker on a bounded backoff (`registry_retry.rs`); it is this same
//! refresh, and the status says when (`nextAttempt`). A fresh verified
//! state is renewed the same way before it expires.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use deckpilot_ipc::plugins::{RegistryFreshness, RegistryStaleReason, RegistryStatus, reason};
use deckpilot_ipc::{ErrorCode, IpcError};
use deckpilot_plugin_manifest::{PackageDigest, PluginId};
use deckpilot_plugin_package::sha256;
use deckpilot_plugin_registry::roots::{self, RootsChoice, RootsSource};
use deckpilot_plugin_registry::{
    DOWNLOAD_PREFIX, FetchError, FileRef, FileTrustStore, Freshness, MAX_DETAIL_BYTES,
    PluginDetail, Policy, Refresh, RegistryClient, RegistryError, RegistrySource, StaleReason,
    write_atomic,
};
use tracing::{debug, info, warn};

use super::PluginSettings;
use super::fetch::{DownloadError, HttpsConfig, HttpsSource, TlsRoots};
use super::registry_retry::{Backoff, Retry, renew_due, renewal};
use super::storefront::{Current, Storefronts};

/// The official registry site (GitHub Pages of `knittingcode/deckpilot-plugins`,
/// documents under `v1/`). Used only when there are trusted root keys
/// (embedded, or `--plugin-registry-roots`) and no other registry is
/// named.
pub const DEFAULT_REGISTRY_URL: &str = "https://knittingcode.github.io/deckpilot-plugins/";

/// Longest one document may take in a background attempt.
pub(super) const BACKGROUND_DOCUMENT_TIMEOUT: Duration = Duration::from_secs(4);
/// Longest all documents of a background attempt may take together, and
/// (in a later turn of the worker) all documents of its storefront; its
/// icon prefetch is a third turn within the prefetch budget (5 s). Each
/// turn stays below the 10 s a key state waits.
pub(super) const BACKGROUND_BUDGET: Duration = Duration::from_secs(6);
/// Longest one document may take in an attempt on a slow link
/// (`registry_retry.rs`: the registry answered, but too slowly for
/// [`BACKGROUND_BUDGET`]).
pub(super) const SLOW_DOCUMENT_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest all documents of an attempt on a slow link may take together:
/// still below the 10 s a key state waits, and given at most once per
/// capped wait (5 min), only after an attempt saw the registry answer.
pub(super) const SLOW_BUDGET: Duration = Duration::from_secs(9);

/// Largest package read (the package limit).
const MAX_PACKAGE_READ: u64 = deckpilot_plugin_manifest::MAX_PACKAGE_BYTES;
/// Verified detail documents, below the state directory.
const DETAILS_DIR: &str = "details";
/// How long a detail fetch that found the registry unavailable waits
/// before its one retry.
const DETAIL_RETRY_PAUSE: Duration = Duration::from_millis(500);

/// `path` from `source`, asked once more after `pause` when the first
/// answer was [`FetchError::Unavailable`] (5xx, 408/429, a timeout, no
/// connection) and `retry` allows it; the flag says whether that
/// happened. Any other error (a 4xx, a refused answer) and every answer
/// that arrived are returned as they are: what an answer is worth is
/// decided by its verification, afterwards, and never retried.
fn fetch_retrying(
    source: &dyn RegistrySource,
    path: &str,
    max_bytes: usize,
    retry: bool,
    pause: Duration,
) -> (Result<Vec<u8>, FetchError>, bool) {
    match source.fetch(path, max_bytes) {
        Err(FetchError::Unavailable(why)) if retry => {
            debug!(%path, %why, "a registry document was unavailable; retrying once");
            std::thread::sleep(pause);
            (source.fetch(path, max_bytes), true)
        }
        other => (other, false),
    }
}

/// How long a background attempt's documents may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Bound {
    pub per_document: Duration,
    pub total: Duration,
}

impl Bound {
    pub const BACKGROUND: Self = Self {
        per_document: BACKGROUND_DOCUMENT_TIMEOUT,
        total: BACKGROUND_BUDGET,
    };
    pub const SLOW: Self = Self {
        per_document: SLOW_DOCUMENT_TIMEOUT,
        total: SLOW_BUDGET,
    };
}

/// A background attempt's bounded view of an https source (`None`: the
/// source as it is).
fn bounded(source: &Source, bound: Option<Bound>) -> Option<super::fetch::BudgetSource<'_>> {
    match (source, bound) {
        (Source::Https(https), Some(bound)) => {
            Some(https.with_budget(bound.per_document, bound.total))
        }
        _ => None,
    }
}

/// Reads registry documents from a directory, refusing any path that
/// could leave it.
#[derive(Debug, Clone)]
pub(super) struct DirectorySource {
    root: PathBuf,
}

/// `relative` as a path below `root`, or `None` if it is absolute or
/// contains `..`, `.`, a drive prefix or a backslash.
fn below(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.contains('\\') {
        return None;
    }
    let path = Path::new(relative);
    path.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| root.join(path))
}

fn read_capped(path: &Path, max_bytes: u64) -> Result<Vec<u8>, FetchError> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => FetchError::NotFound,
        _ => FetchError::Unavailable(e.to_string()),
    })?;
    let mut bytes = Vec::new();
    // One byte more than allowed, so the client sees an oversized document.
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| FetchError::Unavailable(e.to_string()))?;
    Ok(bytes)
}

impl RegistrySource for DirectorySource {
    fn fetch(&self, path: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        let file = below(&self.root, path).ok_or(FetchError::NotFound)?;
        read_capped(&file, u64::try_from(max_bytes).unwrap_or(u64::MAX))
    }
}

/// Where documents and packages come from.
#[derive(Debug)]
enum Source {
    Directory {
        site: DirectorySource,
        releases: PathBuf,
    },
    Https(Box<HttpsSource>),
}

impl Source {
    fn documents(&self) -> &dyn RegistrySource {
        match self {
            Self::Directory { site, .. } => site,
            Self::Https(https) => https.as_ref(),
        }
    }
}

/// The test CA (feature `test-hooks` only, never in a release): the PEM
/// file named by `DECKPILOT_TEST_REGISTRY_CA` becomes the **only** root
/// the registry client trusts.
#[cfg(feature = "test-hooks")]
pub const TEST_CA_ENV: &str = "DECKPILOT_TEST_REGISTRY_CA";

fn tls_roots() -> Result<TlsRoots, String> {
    #[cfg(feature = "test-hooks")]
    if let Some(path) = std::env::var_os(TEST_CA_ENV) {
        let pem = std::fs::read_to_string(&path)
            .map_err(|e| format!("{TEST_CA_ENV} {}: {e}", Path::new(&path).display()))?;
        return Ok(TlsRoots::Only(vec![pem]));
    }
    Ok(TlsRoots::System)
}

/// Why a package could not be obtained, as an IPC error: unreachable or
/// refused is a registry problem, wrong bytes an invalid package.
pub(super) fn download_error(error: &DownloadError) -> IpcError {
    match error {
        DownloadError::Unavailable(m) | DownloadError::Refused(m) => {
            IpcError::new(ErrorCode::Failed, m.clone()).with_reason(reason::REGISTRY)
        }
        DownloadError::Corrupt(m) => {
            IpcError::new(ErrorCode::Failed, m.clone()).with_reason(reason::INVALID_PACKAGE)
        }
    }
}

/// The configured registry and its verified state.
pub(super) struct Registry {
    /// Shown to the user and recorded as the install source.
    pub name: String,
    source: Source,
    client: RegistryClient<FileTrustStore>,
    details: PathBuf,
    /// Why the last refresh could not reach the registry (`None`: it did,
    /// or there was no refresh yet).
    offline: Option<String>,
    /// The verified storefront of the verified index, if any.
    storefront: Storefronts,
    /// Whether a detail fetch that finds the registry unavailable is
    /// retried: until a retry fails too, then not before the next refresh
    /// (so a registry that is down costs one retry, not one per plugin).
    retry_details: AtomicBool,
    /// When the registry is tried again by itself (`registry_retry.rs`).
    retry: Retry,
    /// The last failure, to log a repeat at the capped wait as
    /// information only.
    last_failure: Option<String>,
    /// The verified refresh whose storefront a background attempt left
    /// for a later turn of the worker.
    storefront_due: Option<Refresh>,
    /// When the fresh verified state is refreshed before it expires
    /// (wall clock; `registry_retry.rs`).
    renew_at: Option<chrono::DateTime<Utc>>,
    /// The bounds of a background attempt, normal and on a slow link.
    bounds: (Bound, Bound),
    /// Added to the wall clock (tests only ever set it).
    clock_offset: chrono::Duration,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

fn open_client(
    roots: &RootsSource,
    state_dir: &Path,
) -> Result<RegistryClient<FileTrustStore>, String> {
    let roots = roots.load()?;
    RegistryClient::open(roots, FileTrustStore::new(state_dir), Policy::default())
        .map_err(|e| format!("the registry state cannot be read: {e}"))
}

impl Registry {
    /// The registry `settings` configure, with its verified state in
    /// `state_dir`: `Ok(None)` when none is configured. The root keys are
    /// this build's ([`roots::choose`]): embedded, or the configured
    /// `roots.json` where that may override them.
    pub fn from_settings(
        settings: &PluginSettings,
        state_dir: &Path,
    ) -> Result<Option<Self>, String> {
        let choice = roots::choose(settings.registry_roots.as_deref());
        Self::from_choice(settings, &choice, state_dir)
    }

    /// [`Registry::from_settings`] with the roots already chosen.
    ///
    /// Trusted root keys are required, and none is ever taken from the
    /// network. Without them nothing is fetched (`Ok(None)` when no
    /// registry is named either). With roots and neither a directory nor a
    /// URL, the official site [`DEFAULT_REGISTRY_URL`] is used.
    pub fn from_choice(
        settings: &PluginSettings,
        choice: &RootsChoice,
        state_dir: &Path,
    ) -> Result<Option<Self>, String> {
        if let Some(ignored) = &choice.ignored {
            warn!(
                roots = %ignored.display(),
                "this build embeds the registry root keys; --plugin-registry-roots \
                 (DECKPILOT_PLUGIN_REGISTRY_ROOTS) is for development builds and is ignored"
            );
        }
        let Some(roots) = choice.source.as_ref() else {
            return if settings.registry.is_some() || settings.registry_url.is_some() {
                Err(
                    "the plugin registry has no trusted root keys (--plugin-registry-roots); \
                     nothing is fetched or trusted without them"
                        .to_owned(),
                )
            } else {
                Ok(None)
            };
        };
        info!(roots = %roots.describe(), "registry root keys");
        match (&settings.registry, &settings.registry_url) {
            (Some(_), Some(_)) => Err("both a local plugin registry (--plugin-registry) and a \
                 registry URL (--plugin-registry-url) are configured; give one"
                .to_owned()),
            (Some(dir), None) => Self::open(dir, roots, state_dir).map(Some),
            (None, url) => {
                let config = HttpsConfig::new(
                    url.as_deref().unwrap_or(DEFAULT_REGISTRY_URL),
                    settings.registry_releases_url.as_deref(),
                    tls_roots()?,
                )?;
                Self::open_https(config, roots, state_dir).map(Some)
            }
        }
    }

    /// Opens the registry in `dir` with the root role in `roots`, keeping
    /// the verified state in `state_dir`.
    pub fn open(dir: &Path, roots: &RootsSource, state_dir: &Path) -> Result<Self, String> {
        Ok(Self {
            name: format!("local:{}", dir.display()),
            source: Source::Directory {
                site: DirectorySource {
                    root: dir.join("site").join("v1"),
                },
                releases: dir.join("releases"),
            },
            client: open_client(roots, state_dir)?,
            details: state_dir.join(DETAILS_DIR),
            offline: None,
            storefront: Storefronts::new(state_dir),
            retry_details: AtomicBool::new(true),
            retry: Retry::new(Backoff::configured()),
            last_failure: None,
            storefront_due: None,
            renew_at: None,
            bounds: (Bound::BACKGROUND, Bound::SLOW),
            clock_offset: chrono::Duration::zero(),
        }
        .with_cached_storefront())
    }

    /// Opens the registry served at `config.site`.
    pub fn open_https(
        config: HttpsConfig,
        roots: &RootsSource,
        state_dir: &Path,
    ) -> Result<Self, String> {
        let source = HttpsSource::new(config)?;
        Ok(Self {
            name: source.name(),
            source: Source::Https(Box::new(source)),
            client: open_client(roots, state_dir)?,
            details: state_dir.join(DETAILS_DIR),
            offline: None,
            storefront: Storefronts::new(state_dir),
            retry_details: AtomicBool::new(true),
            retry: Retry::new(Backoff::configured()),
            last_failure: None,
            storefront_due: None,
            renew_at: None,
            bounds: (Bound::BACKGROUND, Bound::SLOW),
            clock_offset: chrono::Duration::zero(),
        }
        .with_cached_storefront())
    }

    pub fn client(&self) -> &RegistryClient<FileTrustStore> {
        &self.client
    }

    /// The storefront of the stored seq from the cache (offline browsing).
    fn with_cached_storefront(mut self) -> Self {
        self.storefront.load_cached(&mut self.client);
        self
    }

    /// The verified storefront of the verified index, if one is shown:
    /// only while its seq is still the verified timestamp's (defence in
    /// depth; a refresh replaces it anyway).
    pub fn storefront(&self) -> Option<&Current> {
        self.storefront.current_for(self.verified_seq())
    }

    fn verified_seq(&self) -> Option<u64> {
        self.client.state().timestamp.as_ref().map(|t| t.seq)
    }

    /// One chunk of a storefront image (`getRegistryMedia`).
    pub fn storefront_media(
        &self,
        sha256: &str,
        offset: u64,
    ) -> Result<deckpilot_ipc::plugins::MediaChunk, IpcError> {
        self.storefront
            .media_chunk(self.source.documents(), self.verified_seq(), sha256, offset)
    }

    /// Fetches the icons a new storefront places, within the prefetch
    /// bounds; called once an answer was sent.
    pub fn prefetch_storefront_icons(&mut self) {
        let seq = self.verified_seq();
        let timeout = super::storefront::PREFETCH_FETCH_TIMEOUT;
        let (max, budget) = (
            super::storefront::MAX_PREFETCH,
            super::storefront::PREFETCH_BUDGET,
        );
        match &self.source {
            // Each fetch bounded by its own short timeout, so one slow
            // image cannot hold the plugin worker for long.
            // Each fetch also ends within the prefetch's budget, so the
            // whole prefetch holds the worker at most that long.
            Source::Https(https) => {
                let timed = https.with_timeout_within(timeout, budget);
                self.storefront.prefetch(&timed, seq, max, budget);
            }
            Source::Directory { site, .. } => self.storefront.prefetch(site, seq, max, budget),
        }
    }

    /// Re-reads the registry and verifies it (key sets, timestamp, index).
    /// Unreachable: the verified state is used as it is
    /// ([`Refresh::Offline`]). A refused document changes nothing stored.
    pub fn refresh(&mut self) -> Result<Refresh, RegistryError> {
        self.refresh_with(false)
    }

    /// The background attempt (`registry_retry.rs`): the same refresh and
    /// verification, with each document within
    /// [`BACKGROUND_DOCUMENT_TIMEOUT`] and the whole check within
    /// [`BACKGROUND_BUDGET`] (on a slow link, at most once per capped
    /// wait: [`SLOW_DOCUMENT_TIMEOUT`] and [`SLOW_BUDGET`]), so a network
    /// that drops packets holds the plugin worker (and the plugin actions
    /// and key states queued behind it) only that long. It also renews a
    /// fresh verified state before it expires. The storefront is left for a later turn
    /// ([`Self::sync_deferred_storefront`]).
    pub fn refresh_in_background(&mut self) -> Result<Refresh, RegistryError> {
        self.refresh_with(true)
    }

    fn refresh_with(&mut self, background: bool) -> Result<Refresh, RegistryError> {
        if let Source::Https(https) = &self.source {
            let _ = https.take_unavailable();
        }
        self.retry_details.store(true, Ordering::Relaxed);
        let bound = background.then(|| self.background_bound());
        let now = self.now();
        self.retry.started();
        self.renew_at = None;
        let (result, too_slow) = {
            let budget = bounded(&self.source, bound);
            let documents: &dyn RegistrySource = match &budget {
                Some(budget) => budget,
                None => self.source.documents(),
            };
            let result = self.client.refresh(documents, now);
            (
                result,
                budget
                    .as_ref()
                    .is_some_and(super::fetch::BudgetSource::too_slow),
            )
        };
        // The storefront of whatever the client now trusts; it cannot
        // change `result`. In the background it is a later turn of the
        // worker ([`Self::sync_deferred_storefront`]), behind whatever
        // waits meanwhile.
        self.storefront_due = None;
        if let Ok(refresh) = &result {
            if background {
                self.storefront_due = Some(refresh.clone());
            } else {
                self.storefront
                    .sync(&mut self.client, self.source.documents(), refresh);
            }
        }
        // Why it failed: the document and what went wrong, for the log (no
        // URL), and as shown in the status (unreachable only).
        let unreachable = self.unreachable(&result);
        let failures = self.retry.failures();
        let was_at_cap = self.retry.at_cap();
        // Tried again by itself while what it has cannot be used for
        // installs: never verified, or stale.
        let freshness = self.client.freshness(self.now());
        let failed = !matches!(
            result,
            Ok(Refresh::Updated { .. } | Refresh::Unchanged { .. })
        );
        if background {
            self.retry.background_ended(failed && too_slow);
        }
        self.plan_renewal(self.now());
        let retry_in = self
            .retry
            .after_refresh(failed && freshness != Freshness::Fresh, Instant::now());
        let (logged, shown) = unreachable.unzip();
        self.offline = shown;
        match &result {
            Ok(Refresh::Updated { seq }) => {
                info!(registry = %self.name, seq, "plugin registry verified: a new index");
                self.prune_details();
            }
            Ok(Refresh::Unchanged { seq }) => {
                debug!(registry = %self.name, seq, "plugin registry verified: the index is unchanged");
            }
            Ok(Refresh::Offline(_)) | Err(_) => {}
        }
        if !failed && failures > 0 {
            info!(origin = %self.origin(), failures, "the plugin registry was reached again");
        }
        // The same failure again once the waits stopped growing: logged
        // for information only, so a registry that stays away does not
        // warn every five minutes. The first one, and every change, warns.
        let failure = match (&result, &logged) {
            (Err(e), _) => Some(format!("refused: {e}")),
            (_, Some(why)) => Some(format!("unreachable: {why} ({freshness:?})")),
            _ => None,
        };
        let repeated = was_at_cap && failure.is_some() && failure == self.last_failure;
        self.last_failure = failure;
        let retry_in_s = retry_in.map(|wait| wait.as_secs_f32());
        let origin = self.origin();
        match (&result, logged) {
            (Err(e), _) if repeated => {
                info!(%origin, error = %e, ?retry_in_s, "the plugin registry was refused again");
            }
            (Err(e), _) => {
                warn!(%origin, error = %e, ?retry_in_s, "the plugin registry was refused");
            }
            (_, Some(why)) if retry_in.is_some() && !repeated => {
                warn!(%origin, %why, ?freshness, ?retry_in_s, background, slow = too_slow,
                    "the plugin registry could not be reached; it is tried again by itself");
            }
            (_, Some(why)) if retry_in.is_some() => {
                info!(%origin, %why, ?freshness, ?retry_in_s, background, slow = too_slow,
                    "the plugin registry could still not be reached; it is tried again by itself");
            }
            (_, Some(why)) => {
                info!(%origin, %why, ?freshness,
                    "the plugin registry could not be reached; working from the verified state");
            }
            _ => {}
        }
        result
    }

    /// Why `result` could not reach the registry, if it could not: for
    /// the log (the document and what went wrong, no URL), and as shown
    /// in the status.
    fn unreachable(&self, result: &Result<Refresh, RegistryError>) -> Option<(String, String)> {
        match (result, &self.source) {
            (Ok(Refresh::Offline(_)), Source::Https(https)) => {
                Some(https.take_unavailable().map_or_else(
                    || {
                        (
                            "the registry could not be reached".to_owned(),
                            "the registry could not be reached".to_owned(),
                        )
                    },
                    |u| (format!("{}: {}", u.document, u.why), u.to_string()),
                ))
            }
            (Ok(Refresh::Offline(_)), Source::Directory { .. }) => {
                let why = "the registry directory could not be read".to_owned();
                Some((why.clone(), why))
            }
            _ => None,
        }
    }

    /// The bound of the background attempt about to run: the longer one
    /// on a slow link, at most once per capped wait (`registry_retry.rs`).
    fn background_bound(&self) -> Bound {
        if self.retry.extended() {
            debug!(origin = %self.origin(), bound_s = self.bounds.1.total.as_secs_f32(),
                "the plugin registry answered slowly; this attempt gets longer");
            self.bounds.1
        } else {
            if self.retry.failures() == 0 {
                debug!(origin = %self.origin(), "renewing the plugin registry before it expires");
            }
            self.bounds.0
        }
    }

    /// Whether a background refresh left its storefront for a later turn.
    pub fn storefront_deferred(&self) -> bool {
        self.storefront_due.is_some()
    }

    /// The storefront a background refresh left for later, within
    /// [`BACKGROUND_BUDGET`]; `true` if there was one (its icons are
    /// then queued). A refresh since then did it itself.
    pub fn sync_deferred_storefront(&mut self) -> bool {
        let Some(refresh) = self.storefront_due.take() else {
            return false;
        };
        let budget = bounded(&self.source, Some(self.bounds.0));
        let documents: &dyn RegistrySource = match &budget {
            Some(budget) => budget,
            None => self.source.documents(),
        };
        self.storefront.sync(&mut self.client, documents, &refresh);
        true
    }

    /// A refresh ended in a panic (caught by the worker): its outcome is
    /// unknown, so it counts as a failure and the next attempt is
    /// planned, unless the verified state is usable. Says so in the log.
    pub fn refresh_aborted(&mut self) {
        let freshness = self.client.freshness(self.now());
        let retry_in = self
            .retry
            .after_refresh(freshness != Freshness::Fresh, Instant::now());
        self.plan_renewal(self.now());
        warn!(origin = %self.origin(), ?freshness, retry_in_s = ?retry_in.map(|w| w.as_secs_f32()),
            "a plugin registry refresh failed unexpectedly");
    }

    /// The registry's origin for the log: scheme, host and port of an https
    /// registry (never a path or query), or that it is a directory.
    fn origin(&self) -> String {
        match &self.source {
            Source::Https(https) => https.origin(),
            Source::Directory { .. } => "local directory".to_owned(),
        }
    }

    /// Plans the refresh before a fresh verified state turns stale, at
    /// the latest the moment it does (none while it is not fresh: then a
    /// failed refresh plans a retry).
    fn plan_renewal(&mut self, now: chrono::DateTime<Utc>) {
        self.renew_at = match self.client.freshness(now) {
            Freshness::Fresh => self.stale_at(now).and_then(|at| renewal(at, now)),
            _ => None,
        };
    }

    /// When (on the wall clock, read at `now`) the client counts the
    /// verified state stale, exactly as [`RegistryClient::freshness`]
    /// does: the timestamp's expiry (and the index's, where the policy
    /// enforces it) plus the clock skew, earlier by as much as the stored
    /// clock floor is ahead of `now`.
    fn stale_at(&self, now: chrono::DateTime<Utc>) -> Option<chrono::DateTime<Utc>> {
        let state = self.client.state();
        let policy = self.client.policy();
        let mut expires = state.timestamp.as_ref()?.expires;
        if policy.enforce_index_expiry
            && let Some(index) = self.client.index()
        {
            expires = expires.min(index.expires);
        }
        let ahead = state.clock_floor.map_or(chrono::Duration::zero(), |floor| {
            (floor - now).max(chrono::Duration::zero())
        });
        Some(expires + policy.clock_skew - ahead)
    }

    /// When the registry is due to be tried again by itself, or renewed
    /// before it expires, if it is.
    pub fn retry_due(&self) -> Option<Instant> {
        let renew = self
            .renew_at
            .map(|at| renew_due(at, Instant::now(), self.now()));
        match (self.retry.due(), renew) {
            (Some(retry), Some(renew)) => Some(retry.min(renew)),
            (retry, renew) => retry.or(renew),
        }
    }

    /// The wall clock the registry's refreshes and plans go by.
    fn now(&self) -> chrono::DateTime<Utc> {
        Utc::now() + self.clock_offset
    }

    /// Moves this registry's wall clock by `offset` (tests).
    #[cfg(test)]
    pub fn set_clock_offset(&mut self, offset: chrono::Duration) {
        self.clock_offset = offset;
    }

    /// When the fresh verified state is renewed (wall clock), if planned.
    #[cfg(test)]
    pub fn renew_at(&self) -> Option<chrono::DateTime<Utc>> {
        self.renew_at
    }

    /// Other bounds for background attempts and another retry schedule
    /// (tests).
    #[cfg(test)]
    pub fn with_background(mut self, normal: Bound, slow: Bound, backoff: Backoff) -> Self {
        self.bounds = (normal, slow);
        self.retry = Retry::new(backoff);
        self
    }

    pub fn status(&self) -> RegistryStatus {
        let freshness = self.client.freshness(self.now());
        RegistryStatus {
            source: self.name.clone(),
            freshness: match freshness {
                Freshness::NeverVerified => RegistryFreshness::NeverVerified,
                Freshness::Fresh => RegistryFreshness::Fresh,
                Freshness::Stale(_) => RegistryFreshness::Stale,
            },
            seq: self.client.index().map(|index| index.seq),
            stale_reason: match freshness {
                Freshness::Stale(StaleReason::TimestampExpired) => {
                    Some(RegistryStaleReason::Expired)
                }
                Freshness::Stale(StaleReason::IndexExpired) => {
                    Some(RegistryStaleReason::IndexExpired)
                }
                Freshness::Stale(StaleReason::IndexUnavailable) => {
                    Some(RegistryStaleReason::IndexUnavailable)
                }
                _ => None,
            },
            expires: self
                .client
                .state()
                .timestamp
                .as_ref()
                .map(|t| t.expires.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            offline: self.offline.clone(),
            // From the monotonic due, read now: a sleep or a clock change
            // never shows a past or far-away time.
            next_attempt: self
                .retry
                .next_attempt(Instant::now(), self.now())
                .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            storefront_problem: self
                .storefront
                .problem()
                .map(|why| format!("editorial unavailable: {why}")),
        }
    }

    fn cache_path(&self, reference: &FileRef) -> PathBuf {
        self.details.join(format!("{}.json", reference.sha256))
    }

    /// The cached detail, only if it is exactly what `reference` pins.
    fn cached_detail(&self, reference: &FileRef) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.cache_path(reference)).ok()?;
        (u64::try_from(bytes.len()).ok() == Some(reference.length)
            && sha256(&bytes) == reference.sha256)
            .then_some(bytes)
    }

    /// Removes cached details the verified index no longer pins.
    fn prune_details(&self) {
        let Some(index) = self.client.index() else {
            return;
        };
        let keep: std::collections::BTreeSet<String> = index
            .plugins
            .iter()
            .map(|p| format!("{}.json", p.detail.sha256))
            .collect();
        let Ok(entries) = std::fs::read_dir(&self.details) else {
            return;
        };
        for entry in entries.flatten() {
            if !keep.contains(&entry.file_name().to_string_lossy().into_owned()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// The detail document of `id`, as pinned by the verified index: from
    /// the cache, or fetched (and cached once it matches the pin).
    pub fn detail_bytes(&self, id: &PluginId) -> Result<Vec<u8>, String> {
        let reference = self
            .client
            .detail_ref(id)
            .ok_or_else(|| format!("{id} is not in the registry"))?;
        if let Some(bytes) = self.cached_detail(reference) {
            return Ok(bytes);
        }
        let limit = usize::try_from(MAX_DETAIL_BYTES).unwrap_or(usize::MAX);
        let (result, retried) = fetch_retrying(
            self.source.documents(),
            &reference.path,
            limit,
            self.retry_details.load(Ordering::Relaxed),
            DETAIL_RETRY_PAUSE,
        );
        if retried && matches!(result, Err(FetchError::Unavailable(_))) {
            self.retry_details.store(false, Ordering::Relaxed);
        }
        let bytes = result.map_err(|e| format!("the registry detail of {id}: {e}"))?;
        if u64::try_from(bytes.len()).ok() == Some(reference.length)
            && sha256(&bytes) == reference.sha256
            && let Err(e) = write_atomic(&self.cache_path(reference), &bytes)
        {
            warn!(plugin = %id, error = %e, "the registry detail could not be cached");
        }
        Ok(bytes)
    }

    /// The verified detail of `id`.
    pub fn detail(&self, id: &PluginId) -> Result<PluginDetail, String> {
        let bytes = self.detail_bytes(id)?;
        self.client
            .verify_detail(id, &bytes)
            .map_err(|e| e.to_string())
    }

    /// The package at `url` (a pinned release asset URL): from `releases/`
    /// or downloaded, and only returned if it is `digest`'s size and
    /// sha256 (`verify_package` checks again, with everything else).
    pub fn package(&self, url: &str, digest: &PackageDigest) -> Result<Vec<u8>, DownloadError> {
        let bytes = match &self.source {
            Source::Https(https) => return https.package(url, digest),
            Source::Directory { releases, .. } => {
                let not_ours = || {
                    DownloadError::Refused(format!("{url} is not a release asset of this registry"))
                };
                let relative = url.strip_prefix(DOWNLOAD_PREFIX).ok_or_else(not_ours)?;
                let path = below(releases, relative).ok_or_else(not_ours)?;
                read_capped(&path, MAX_PACKAGE_READ).map_err(|e| {
                    DownloadError::Unavailable(format!(
                        "the package {relative} could not be read: {e}"
                    ))
                })?
            }
        };
        Ok(bytes)
    }

    /// The publisher signature file of the key `key_id` next to the package
    /// at `url` (`<package>.<KEYID>.minisig`): from `releases/` or
    /// downloaded, at most [`publisher::MAX_SIGNATURE_BYTES`] bytes. Only
    /// the publisher verifier decides what it is worth (`official.rs`).
    ///
    /// [`publisher::MAX_SIGNATURE_BYTES`]: deckpilot_plugin_registry::publisher::MAX_SIGNATURE_BYTES
    pub fn signature(&self, url: &str, key_id: &str) -> Result<Vec<u8>, DownloadError> {
        match &self.source {
            Source::Https(https) => https.signature(url, key_id),
            Source::Directory { releases, .. } => {
                let not_ours = || {
                    DownloadError::Refused(format!("{url} is not a release asset of this registry"))
                };
                if !deckpilot_plugin_registry::publisher::is_key_id(key_id) {
                    return Err(not_ours());
                }
                let relative = url.strip_prefix(DOWNLOAD_PREFIX).ok_or_else(not_ours)?;
                let name =
                    deckpilot_plugin_registry::publisher::signature_file_name(relative, key_id);
                let path = below(releases, &name).ok_or_else(not_ours)?;
                let limit =
                    u64::try_from(deckpilot_plugin_registry::publisher::MAX_SIGNATURE_BYTES)
                        .unwrap_or(u64::MAX);
                read_capped(&path, limit).map_err(|e| {
                    DownloadError::Unavailable(format!(
                        "the publisher signature {name} could not be read: {e}"
                    ))
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_never_leave_the_directory() {
        let root = Path::new("/r");
        assert_eq!(
            below(root, "index/1.json"),
            Some(PathBuf::from("/r/index/1.json"))
        );
        for bad in [
            "",
            "../x",
            "a/../b",
            "/etc/passwd",
            "a\\b",
            "./a",
            "a//b/..",
        ] {
            assert_eq!(below(root, bad), None, "{bad}");
        }
    }

    /// Answers `fetch` from a script, one entry per call, and counts the
    /// calls.
    struct Scripted {
        answers: std::sync::Mutex<Vec<Result<Vec<u8>, FetchError>>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl Scripted {
        fn new(mut answers: Vec<Result<Vec<u8>, FetchError>>) -> Self {
            answers.reverse();
            Self {
                answers: std::sync::Mutex::new(answers),
                calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl RegistrySource for Scripted {
        fn fetch(&self, _: &str, _: usize) -> Result<Vec<u8>, FetchError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.answers
                .lock()
                .unwrap()
                .pop()
                .expect("no more answers scripted")
        }
    }

    fn http_503() -> Result<Vec<u8>, FetchError> {
        Err(FetchError::Unavailable("HTTP 503".into()))
    }

    fn fetched(source: &Scripted, retry: bool) -> (Result<Vec<u8>, FetchError>, bool) {
        fetch_retrying(source, "plugins/acme.x.json", 1024, retry, Duration::ZERO)
    }

    #[test]
    fn an_unavailable_detail_is_fetched_once_more() {
        let source = Scripted::new(vec![http_503(), Ok(b"detail".to_vec())]);
        assert_eq!(fetched(&source, true), (Ok(b"detail".to_vec()), true));
        assert_eq!(source.calls(), 2);
    }

    #[test]
    fn a_detail_unavailable_twice_stays_unavailable() {
        let source = Scripted::new(vec![http_503(), http_503()]);
        assert_eq!(fetched(&source, true), (http_503(), true));
        assert_eq!(source.calls(), 2);
        // Once a retry failed too, none until the next refresh.
        let source = Scripted::new(vec![http_503()]);
        assert_eq!(fetched(&source, false), (http_503(), false));
        assert_eq!(source.calls(), 1);
    }

    #[test]
    fn refused_answers_and_answers_that_arrived_are_never_retried() {
        for answer in [
            Err(FetchError::Refused("HTTP 403".into())),
            Err(FetchError::NotFound),
            // Bytes that fail verification (a bad signature or digest) are
            // an answer: verification refuses them, nothing refetches.
            Ok(b"{\"tampered\": true}".to_vec()),
        ] {
            let source = Scripted::new(vec![answer.clone()]);
            assert_eq!(fetched(&source, true), (answer, false));
            assert_eq!(source.calls(), 1);
        }
    }

    /// As in a build without embedded roots.
    fn unembedded(settings: &PluginSettings, dir: &Path) -> Result<Option<Registry>, String> {
        let choice = roots::choose_from(None, false, settings.registry_roots.as_deref());
        Registry::from_choice(settings, &choice, dir)
    }

    #[test]
    fn a_registry_needs_exactly_one_source_and_roots() {
        let dir = std::env::temp_dir();
        let none = PluginSettings::default();
        assert!(unembedded(&none, &dir).unwrap().is_none());
        let both = PluginSettings {
            registry: Some(dir.clone()),
            registry_url: Some("https://registry.example/".into()),
            registry_roots: Some(dir.join("roots.json")),
            ..PluginSettings::default()
        };
        assert!(unembedded(&both, &dir).unwrap_err().contains("give one"));
        let no_roots = PluginSettings {
            registry_url: Some("https://registry.example/".into()),
            ..PluginSettings::default()
        };
        assert!(
            unembedded(&no_roots, &dir)
                .unwrap_err()
                .contains("--plugin-registry-roots")
        );
        let plain_http = PluginSettings {
            registry_url: Some("http://registry.example/".into()),
            registry_roots: Some(dir.join("roots.json")),
            ..PluginSettings::default()
        };
        assert!(unembedded(&plain_http, &dir).unwrap_err().contains("https"));
    }
}
