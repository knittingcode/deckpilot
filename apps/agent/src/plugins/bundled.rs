//! First-party plugins shipped inside the application bundle
//! (`docs/marketplace/module-migration.md` §4): seeding them into the
//! plugin store, offline, every time the store opens (at start-up or at
//! unlock), and checking them against the pins compiled into the agent
//! every time one is loaded.
//!
//! Seeding uses the normal lifecycle (install, update, enable) with the
//! install source `bundled`, and it is conservative:
//!
//! * **Pins first.** The files in `bundled/<id>/` must have exactly the
//!   sizes and digests compiled into this agent
//!   ([`deckpilot_plugin_bundled::EMBEDDED_PINS`]); the `pins.json` next to
//!   them is never trusted. On macOS the app bundle's code seal must also
//!   hold ([`deckpilot_plugin_bundled::seal`]).
//! * **Tombstones win.** A plugin the user uninstalled is never installed
//!   again, and one the user disabled is never enabled again; only the
//!   user undoes that. A disabled copy is still updated to the pinned
//!   version (it stays disabled), so that it loads when the user turns it
//!   on again.
//! * **No silent broad permissions.** Only the low-tier permissions the
//!   manifest declares are granted (`derived`, decided by
//!   `bundled:<app version>`). A plugin that declares anything else stays
//!   disabled until the user consents in the normal dialog; one with
//!   low-tier permissions only is enabled once, right after it is first
//!   installed, and never again by seeding.
//! * **Never backwards.** A copy from another source or a newer version is
//!   left alone; only an older `bundled` copy is updated. A registry never
//!   serves a bundled id (`deckpilot_plugin_bundled::is_bundled_id`, refused
//!   before any download) and a file or development copy may not use a
//!   `deckpilot.*` id, so the rule is a safeguard.
//! * **Installs: `default` class only.** `migration`-class plugins are
//!   installed by the migration engine, never here; the user can install
//!   any bundled plugin from the catalog ([`install_by_user`],
//!   `installBundledPlugin`), which the class never prevents. An installed
//!   bundled copy of either class is updated here to the pinned version
//!   ([`refresh`]) whatever its state: one that is off (turned off by
//!   the user, waiting for consent, or turned off by the agent) is updated
//!   and stays off, with its grants and the user's `disabled` tombstone.
//!   One the user removed (a tombstone, no installed copy) is never
//!   installed again.

use std::path::{Path, PathBuf};

use deckpilot_ipc::plugins as ipc;
use deckpilot_plugin_bundled::{BundleClass, Pin, Pins, seal};
use deckpilot_plugin_manifest::{ApiLevel, Manifest, PluginId};
use deckpilot_plugin_store::{
    Consent, GrantKey, GrantSet, InstallSource, PluginManager, PluginRecord, Tier, UpdateOutcome,
};
use tracing::{info, warn};

use super::PluginSettings;

/// Test only (feature `test-hooks`): pins read from this file instead of
/// the ones compiled in, so the end-to-end test can bundle a plugin it
/// built after the agent. Never read by a release build.
#[cfg(feature = "test-hooks")]
pub const TEST_PINS_ENV: &str = "DECKPILOT_TEST_BUNDLED_PINS";

/// The application's bundled plugins as this agent sees them.
#[derive(Debug, Clone)]
pub(super) struct Bundle {
    /// `bundled/` in the application's resources, if there is one.
    pub dir: Option<PathBuf>,
    /// The pins compiled into the agent; empty if they do not parse.
    pub pins: Pins,
    /// Whether files may be seeded from `dir` (the code seal on macOS);
    /// `Err` says why not. Installed copies are checked either way.
    pub trust: Result<(), String>,
    /// The plugin API this agent provides: a bundled copy that needs more
    /// is never installed or updated to ([`verified`]). `None` checks
    /// nothing (unit tests of other rules).
    pub plugin_api: Option<ApiLevel>,
}

impl Bundle {
    /// The bundle of the running agent: the resources next to it (or the
    /// development directory `--bundled-plugins`, honoured only in debug
    /// and test builds), the compiled pins, and the seal check.
    pub fn locate(settings: &PluginSettings) -> Self {
        let exe = std::env::current_exe().ok();
        let dir = match &settings.bundled {
            Some(dir) if cfg!(any(debug_assertions, feature = "test-hooks")) => Some(dir.clone()),
            Some(dir) => {
                warn!(dir = %dir.display(), "--bundled-plugins is for development builds; ignored");
                exe.as_deref().and_then(deckpilot_plugin_bundled::locate)
            }
            None => exe.as_deref().and_then(deckpilot_plugin_bundled::locate),
        };
        let pins = pins();
        let trust = match (&dir, exe.as_deref()) {
            (None, _) => Ok(()),
            // An explicit development directory is outside any app bundle.
            (Some(_), _) if settings.bundled.is_some() && cfg!(debug_assertions) => Ok(()),
            (Some(_), Some(exe)) => {
                let checked = seal::check(exe);
                let decision = seal::decide(&checked, cfg!(debug_assertions));
                match &decision {
                    Ok(()) => info!(seal = %checked, "bundled plugins: code seal"),
                    Err(why) => warn!(%why, "bundled plugins are not seeded"),
                }
                decision
            }
            (Some(_), None) => Err("the agent's own path is unknown".to_owned()),
        };
        Self {
            dir,
            pins,
            trust,
            plugin_api: None,
        }
    }

    /// The pin of the installed copy `record`, if it is a bundled copy.
    pub fn pin_of(&self, record: &PluginRecord) -> Option<&Pin> {
        let active = record.active()?;
        self.pins.pinned(&record.id, &active.version)
    }
}

/// The pins compiled into this agent (or, in test builds, the file named
/// by [`TEST_PINS_ENV`]). Pins that do not parse pin nothing.
fn pins() -> Pins {
    #[cfg(feature = "test-hooks")]
    if let Some(path) = std::env::var_os(TEST_PINS_ENV).filter(|p| !p.is_empty()) {
        return match std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| Pins::parse(&bytes).map_err(|e| e.to_string()))
        {
            Ok(pins) => pins,
            Err(e) => {
                warn!(error = %e, "test pins refused; nothing is bundled");
                Pins::empty()
            }
        };
    }
    Pins::embedded().unwrap_or_else(|e| {
        warn!(error = %e, "the compiled bundled-plugin pins are invalid; nothing is bundled");
        Pins::empty()
    })
}

/// What seeding did with one pinned plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Seeded {
    /// Installed and enabled (low-tier permissions only).
    Enabled,
    /// Installed, disabled until the user consents to the rest.
    AwaitingConsent(Vec<GrantKey>),
    /// An older bundled copy was updated to the pinned version.
    Updated,
    /// The update is staged until the user approves its new permissions.
    UpdateAwaitingConsent,
    /// The installed copy is the pinned one and its files still match.
    Current,
    /// The installed copy's files differ from the pins: marked broken.
    Broken(String),
    /// Left alone, with the reason.
    Skipped(String),
    /// Refused or failed, with the reason; nothing was changed.
    Failed(String),
}

/// `bundled:<app version>`: who decided the grants of a seeded plugin.
pub(super) fn decided_by() -> String {
    format!("bundled:{}", crate::service::VERSION)
}

/// The low-tier permissions `manifest` declares (what seeding may grant),
/// and the others (what needs the user's consent).
pub(super) fn split_by_tier(manifest: &Manifest) -> (Vec<GrantKey>, Vec<GrantKey>) {
    let declared = GrantSet::from_manifest(manifest);
    let (low, other): (Vec<_>, Vec<_>) = declared
        .iter()
        .partition(|(_, scope)| scope.tier() == Tier::Low);
    (
        low.into_iter().map(|(key, _)| key.clone()).collect(),
        other.into_iter().map(|(key, _)| key.clone()).collect(),
    )
}

/// Seeds every pinned plugin of `bundle` into `manager`.
pub(super) fn seed(manager: &mut PluginManager, bundle: &Bundle) -> Vec<(PluginId, Seeded)> {
    let mut report = Vec::new();
    if let Some(dir) = &bundle.dir {
        for extra in deckpilot_plugin_bundled::unpinned_entries(dir, &bundle.pins) {
            warn!(%extra, "bundled/ has an entry no pin names; ignored");
        }
    }
    for pin in &bundle.pins.plugins {
        let outcome = seed_one(manager, bundle, pin);
        match &outcome {
            Seeded::Failed(why) | Seeded::Broken(why) => {
                warn!(plugin = %pin.id, version = %pin.version, %why, "bundled plugin");
            }
            other => info!(plugin = %pin.id, version = %pin.version, ?other, "bundled plugin"),
        }
        report.push((pin.id.clone(), outcome));
    }
    report
}

fn seed_one(manager: &mut PluginManager, bundle: &Bundle, pin: &Pin) -> Seeded {
    let tombstone = match manager.store().tombstone(&pin.id) {
        Ok(tombstone) => tombstone,
        Err(e) => return Seeded::Failed(e.to_string()),
    };
    let record = match manager.store().plugin(&pin.id) {
        Ok(record) => record,
        Err(e) => return Seeded::Failed(e.to_string()),
    };
    match record {
        // Nothing is installed again that the user removed.
        None if tombstone.is_some() => Seeded::Skipped(format!(
            "{} by the user",
            tombstone
                .map(|t| t.decision.to_string())
                .unwrap_or_default()
        )),
        // A `migration`-class plugin is never installed here: only its
        // migration or the user's install (`installBundledPlugin`) does.
        None if pin.class != BundleClass::Default => Seeded::Skipped(format!(
            "{} class: installed by its migration or by the user only",
            pin.class
        )),
        None => install(manager, bundle, pin),
        // An installed bundled copy of either class follows the app's
        // bundle forward (`refresh`: never backwards, never over another
        // source, its enabled or disabled state and its grants kept,
        // anything new beyond the low tier waits for consent). A copy the
        // user turned off is updated too: it stays off, its `disabled`
        // tombstone stays, nothing enables it; when the user turns it on
        // again it is the pinned version and loads at once. Without this
        // a `migration`-class copy the user installed, one whose migration
        // never cut over, or one the user turned off would be left at a
        // version this agent no longer pins, and refused at load.
        Some(record) => refresh(manager, bundle, pin, &record),
    }
}

/// The plugin's files in `bundled/`, checked against `pin`.
pub(super) fn verified(
    bundle: &Bundle,
    pin: &Pin,
) -> Result<deckpilot_plugin_package::VerifiedPackage, String> {
    checked(bundle, pin).map_err(|refusal| match refusal {
        RestoreRefusal::Verification(why) | RestoreRefusal::Incompatible(why) => why,
        other => format!("{other:?}"),
    })
}

/// [`verified`] with the two refusals apart: the files do not match the
/// pins (or the bundle is not trusted), [`RestoreRefusal::Verification`];
/// the copy needs a plugin API this agent lacks,
/// [`RestoreRefusal::Incompatible`]. Seeding, updates, migrations, restores
/// and the user's install all go through it, so the one check of the API
/// level (the agent's `plugin_api()`, set on the bundle) is the same
/// everywhere, and the user's requests report it as `incompatible`.
pub(super) fn checked(
    bundle: &Bundle,
    pin: &Pin,
) -> Result<deckpilot_plugin_package::VerifiedPackage, RestoreRefusal> {
    bundle.trust.clone().map_err(RestoreRefusal::Verification)?;
    let dir = bundle.dir.as_ref().ok_or_else(|| {
        RestoreRefusal::Verification("the application has no bundled plugins directory".into())
    })?;
    let package = deckpilot_plugin_bundled::verify_bundled(&dir.join(pin.id.as_str()), pin)
        .map_err(|e| RestoreRefusal::Verification(e.to_string()))?;
    let needs = &package.manifest().engines.plugin_api;
    if let Some(api) = bundle.plugin_api
        && !needs.is_satisfied_by(api)
    {
        return Err(RestoreRefusal::Incompatible(format!(
            "{} {} needs plugin API {needs}; this DeckPilot provides {api}",
            pin.id, pin.version
        )));
    }
    Ok(package)
}

fn install(manager: &mut PluginManager, bundle: &Bundle, pin: &Pin) -> Seeded {
    let package = match verified(bundle, pin) {
        Ok(package) => package,
        Err(why) => return Seeded::Failed(why),
    };
    let (low, other) = split_by_tier(package.manifest());
    if let Err(e) = manager.install(
        &package,
        &InstallSource::Bundled,
        &Consent::of(low, decided_by()),
    ) {
        return Seeded::Failed(e.to_string());
    }
    if !other.is_empty() {
        return Seeded::AwaitingConsent(other);
    }
    if !super::execution_supported() {
        return Seeded::Skipped("installed; plugins cannot run on this platform".into());
    }
    match manager.enable(&pin.id) {
        Ok(()) => Seeded::Enabled,
        Err(e) => Seeded::Failed(format!("installed, but not enabled: {e}")),
    }
}

pub(super) fn refresh(
    manager: &mut PluginManager,
    bundle: &Bundle,
    pin: &Pin,
    record: &PluginRecord,
) -> Seeded {
    if record.source != InstallSource::Bundled {
        return Seeded::Skipped(format!(
            "installed from {}; the bundled copy never replaces it",
            record.source.as_str()
        ));
    }
    let Some(active) = record.active() else {
        return Seeded::Skipped(format!("{} (no active version)", record.state));
    };
    if active.version > pin.version {
        return Seeded::Skipped(format!(
            "version {} is newer than the bundled {}",
            active.version, pin.version
        ));
    }
    if active.version == pin.version {
        let dir = manager.layout().resolve(&active.install_dir);
        return match deckpilot_plugin_bundled::verify_installed(&dir, pin) {
            Ok(()) => Seeded::Current,
            Err(e) => {
                let why = e.to_string();
                let _ = manager.mark_broken(&pin.id, &why);
                Seeded::Broken(why)
            }
        };
    }
    if let Some(staged) = record.staged() {
        // A staged copy of exactly the pinned version, declaring what the
        // active one declares, needs no consent: it applies (an agent that
        // staged it before this rule, or a start interrupted after the
        // update). Its files are checked against the pin first.
        if staged.version != pin.version {
            return Seeded::Skipped("an update waits for the user's approval".into());
        }
        let dir = manager.layout().resolve(&staged.install_dir);
        if let Err(e) = deckpilot_plugin_bundled::verify_installed(&dir, pin) {
            // Files that are not the pinned ones would fail every start:
            // the staged copy is dropped and the pinned one staged again
            // from the bundle below.
            warn!(plugin = %pin.id, version = %pin.version, error = %e,
                "the staged bundled copy differs from the pins; it is replaced");
            if let Err(e) = manager.decline_update(&pin.id) {
                return Seeded::Failed(format!(
                    "the staged bundled copy differs from the pins and cannot be dropped: {e}"
                ));
            }
        } else {
            return match manager.apply_bundled_update_unchanged(&pin.id) {
                Ok(Some(_)) => Seeded::Updated,
                Ok(None) => Seeded::Skipped("an update waits for the user's approval".into()),
                Err(e) => Seeded::Failed(e.to_string()),
            };
        }
    }
    let package = match verified(bundle, pin) {
        Ok(package) => package,
        Err(why) => return Seeded::Failed(why),
    };
    match manager.update(&package, &InstallSource::Bundled) {
        Ok(UpdateOutcome::Applied { .. }) => Seeded::Updated,
        Ok(UpdateOutcome::AwaitingConsent { diff, .. }) => {
            // New low-tier permissions are what seeding may grant; anything
            // else stays staged for the user.
            let low = diff.added.iter().all(|g| g.tier == Tier::Low)
                && diff.broadened.iter().all(|b| b.tier == Tier::Low);
            if !low {
                // Unless the new version declares what the active one
                // declares, or only widens a permission the user granted
                // (`resources` gaining `open`): the "escalation" is then
                // only what still waits for the user's consent (a copy the
                // migration engine installed) or the widened scope, and the
                // update applies without granting anything. The copy keeps
                // running with the grants it had; the widened scope waits
                // for the user, and the broker refuses what needs it.
                return match manager.apply_bundled_update_unchanged(&pin.id) {
                    Ok(Some(_)) => Seeded::Updated,
                    Ok(None) => Seeded::UpdateAwaitingConsent,
                    Err(e) => Seeded::Failed(format!("the update was staged, not applied: {e}")),
                };
            }
            let keys = diff.escalations();
            match manager.approve_update(&pin.id, &Consent::of(keys, decided_by())) {
                Ok(_) => Seeded::Updated,
                Err(e) => Seeded::Failed(format!("the update was staged, not approved: {e}")),
            }
        }
        Err(e) => Seeded::Failed(e.to_string()),
    }
}

/// What `restoreBundledPlugin` did with a bundled plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Restored {
    /// The user had uninstalled it: installed again from the bundle.
    Restored(Restart),
    /// Its installed copy was broken: replaced by the bundle's.
    Reinstalled(Restart),
}

/// The state a restored or reinstalled plugin is left in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Restart {
    /// Enabled: every permission it declares is granted.
    Enabled,
    /// Disabled until the user consents to these permissions.
    AwaitingConsent(Vec<GrantKey>),
    /// Disabled, with the reason (the user disabled it, or plugins cannot
    /// run on this platform, or enabling failed).
    Disabled(String),
}

/// Why `restoreBundledPlugin` was refused. Nothing was changed.
#[derive(Debug)]
pub(super) enum RestoreRefusal {
    /// DeckPilot does not bundle the plugin.
    NotBundled(String),
    /// A bundled plugin this agent's application bundle has no pin of.
    NotPinned(String),
    /// Installed and not broken: nothing to restore.
    Installed(String),
    /// Not something a restore applies to (a copy from another source, a
    /// migration plugin the migration engine has not installed).
    InvalidState(String),
    /// The bundle's files do not match the pins compiled into the agent
    /// (or the bundle is not trusted).
    Verification(String),
    /// The bundled copy needs a plugin API this agent does not provide
    /// (`installBundledPlugin` only).
    Incompatible(String),
    /// The plugin store refused or failed.
    Store(deckpilot_plugin_store::StoreError),
}

/// Whether `id` is a bundled plugin that is not installed and that
/// [`restore`] would install again: pinned by this agent, and removed by
/// the user (its tombstone) or, for a `default`-class plugin, missing
/// otherwise. A `migration`-class plugin never installed is the migration
/// engine's.
pub(super) fn restorable(manager: &PluginManager, bundle: &Bundle, id: &PluginId) -> bool {
    let Some(pin) = bundle.pins.get(id) else {
        return false;
    };
    if !matches!(manager.store().plugin(id), Ok(None)) {
        return false;
    }
    match manager.store().tombstone(id) {
        Ok(Some(_)) => true,
        Ok(None) => pin.class == BundleClass::Default,
        Err(_) => false,
    }
}

/// The user's restore of the bundled plugin `id` (`restoreBundledPlugin`,
/// Settings › Plugins): a plugin they uninstalled is installed again from
/// the application bundle, its tombstone cleared; a broken installed copy
/// is replaced by the bundle's, with the plugin's earlier permission
/// decisions. Either way the files are verified against the pins compiled
/// into this agent first (and the bundle's code seal, as for seeding), so a
/// mismatch changes nothing; grants follow the seeding rules (low-tier
/// permissions only). Settings and credentials kept at the uninstall, and
/// those of a broken copy, stay the plugin's. Other plugins are never
/// touched.
pub(super) fn restore(
    manager: &mut PluginManager,
    bundle: &Bundle,
    id: &PluginId,
) -> Result<Restored, RestoreRefusal> {
    let pin = pinned(bundle, id)?;
    let record = manager.store().plugin(id).map_err(RestoreRefusal::Store)?;
    let tombstone = manager
        .store()
        .tombstone(id)
        .map_err(RestoreRefusal::Store)?;
    match &record {
        Some(record) if record.state != deckpilot_plugin_store::PluginState::Broken => {
            return Err(RestoreRefusal::Installed(format!(
                "{id} is installed ({}) and not broken; nothing to restore",
                record.state
            )));
        }
        Some(record) if record.source != InstallSource::Bundled => {
            return Err(RestoreRefusal::InvalidState(format!(
                "{id} was installed from {}; only a bundled copy is reinstalled from the bundle",
                record.source.as_str()
            )));
        }
        None if tombstone.is_none() && pin.class != BundleClass::Default => {
            return Err(RestoreRefusal::InvalidState(format!(
                "{id} is installed by its module migration, not by a restore; retry the \
                 migration in Settings › Logs & Diagnostics"
            )));
        }
        _ => {}
    }
    if record.is_none() {
        let package = checked(bundle, pin)?;
        return install_fresh(manager, &package, id);
    }
    let package = checked(bundle, pin)?;
    let (low, _) = split_by_tier(package.manifest());
    manager
        .reinstall_bundled_by_user(&package, &Consent::of(low, decided_by()))
        .map_err(RestoreRefusal::Store)?;
    Ok(Restored::Reinstalled(restart(manager, id)))
}

/// The user's install of the bundled plugin `id` (`installBundledPlugin`,
/// the Plugins catalog's Install): the copy of the application bundle,
/// verified against the pins compiled into this agent (and the bundle's
/// code seal) exactly as seeding verifies it, installed as source
/// `bundled` whatever its class. A `migration`-class plugin is installed
/// this way on a computer whose data never used its built-in; the
/// migration engine, should a migration become eligible later, finds the
/// bundled copy installed and keeps it (`migration.rs`, step 2): no second
/// install, the user's grants and decisions stay. Grants follow the
/// seeding rules (low-tier permissions only); everything else waits for
/// the user's consent in the normal dialog (`enablePlugin`). A plugin the
/// user removed (its tombstone) is restored, the tombstone cleared, as
/// [`restore`] does. Never called by seeding or migration.
pub(super) fn install_by_user(
    manager: &mut PluginManager,
    bundle: &Bundle,
    id: &PluginId,
) -> Result<Restored, RestoreRefusal> {
    let pin = pinned(bundle, id)?;
    if let Some(record) = manager.store().plugin(id).map_err(RestoreRefusal::Store)? {
        return Err(RestoreRefusal::Installed(format!(
            "{id} is already installed ({})",
            record.state
        )));
    }
    // The same rule the catalog shows (`listBundledPlugins`): a copy that
    // needs a plugin API this agent lacks is never installed, whoever asks.
    let package = checked(bundle, pin)?;
    install_fresh(manager, &package, id)
}

/// The pin of the bundled plugin `id`, or why there is none.
fn pinned<'a>(bundle: &'a Bundle, id: &PluginId) -> Result<&'a Pin, RestoreRefusal> {
    if !deckpilot_plugin_bundled::is_bundled_id(id, &bundle.pins) {
        return Err(RestoreRefusal::NotBundled(format!(
            "{id} is not a plugin bundled with DeckPilot; install it from the marketplace"
        )));
    }
    bundle.pins.get(id).ok_or_else(|| {
        RestoreRefusal::NotPinned(format!(
            "{id} is bundled with DeckPilot, but this agent's application bundle has no \
             pinned copy of it"
        ))
    })
}

/// Installs the verified bundled copy of `id`, which is not installed
/// (clearing the user's tombstone, if any), and enables it when nothing
/// beyond the low tier is declared.
fn install_fresh(
    manager: &mut PluginManager,
    package: &deckpilot_plugin_package::VerifiedPackage,
    id: &PluginId,
) -> Result<Restored, RestoreRefusal> {
    let (low, other) = split_by_tier(package.manifest());
    manager
        .restore_by_user(package, &Consent::of(low, decided_by()))
        .map_err(RestoreRefusal::Store)?;
    let restart = if other.is_empty() {
        restart(manager, id)
    } else {
        Restart::AwaitingConsent(other)
    };
    Ok(Restored::Restored(restart))
}

/// Whether a module migration to `id` is under way or waits for the
/// user: the phase's reason, if so.
pub(super) fn migration_pending(manager: &PluginManager, id: &PluginId) -> Option<String> {
    use deckpilot_plugin_store::MigrationPhase;
    let migrations = manager.store().module_migrations().ok()?;
    migrations
        .into_iter()
        .find(|m| {
            m.plugin_id == *id
                && matches!(
                    m.phase,
                    MigrationPhase::Pending
                        | MigrationPhase::Installed
                        | MigrationPhase::SettingsCopied
                        | MigrationPhase::AwaitingConsent
                )
        })
        .map(|m| {
            m.reason.unwrap_or_else(|| {
                format!(
                    "the move of the built-in `{}` to {id} is under way",
                    m.module_id
                )
            })
        })
}

/// The lifecycle state of the bundled plugin `pin` on this computer
/// (`listBundledPlugins`): status, reason, installed version, and whether
/// `installBundledPlugin` would install it now. `problem`: why the bundled
/// copy cannot be installed or run here (it does not verify, it needs a
/// plugin API this agent lacks, plugins cannot run on this platform).
pub(super) fn status(
    manager: &PluginManager,
    bundle: &Bundle,
    pin: &Pin,
    problem: Option<&str>,
) -> (ipc::BundledStatus, Option<String>, Option<String>, bool) {
    use deckpilot_plugin_store::PluginState;
    use ipc::BundledStatus;
    let record = manager.store().plugin(&pin.id).ok().flatten();
    let installed = record
        .as_ref()
        .and_then(|r| r.active().map(|a| a.version.to_string()));
    let tombstone = manager.store().tombstone(&pin.id).ok().flatten();
    let installable = record.is_none() && problem.is_none();
    if let Some(tombstone) = tombstone {
        let why = format!("{} by you", tombstone.decision);
        return (BundledStatus::Held, Some(why), installed, installable);
    }
    if let Some(why) = migration_pending(manager, &pin.id) {
        return (
            BundledStatus::MigrationPending,
            Some(why),
            installed,
            installable,
        );
    }
    let Some(record) = record else {
        return match problem {
            Some(why) => (
                BundledStatus::Incompatible,
                Some(why.to_owned()),
                None,
                false,
            ),
            None => (BundledStatus::Available, None, None, true),
        };
    };
    let incompatible = match record.state {
        PluginState::Broken | PluginState::Quarantined => Some(
            record
                .state_reason
                .clone()
                .unwrap_or_else(|| record.state.to_string()),
        ),
        _ if record.source == InstallSource::Bundled && bundle.pin_of(&record).is_none() => {
            Some(format!(
                "this agent pins no bundled {} {}",
                pin.id,
                installed.as_deref().unwrap_or_default()
            ))
        }
        _ if !super::execution_supported() => Some("plugins cannot run on this platform".into()),
        _ => None,
    };
    if let Some(why) = incompatible {
        return (BundledStatus::Incompatible, Some(why), installed, false);
    }
    let status = if record.state == PluginState::Enabled {
        BundledStatus::Enabled
    } else {
        BundledStatus::Disabled
    };
    (status, None, installed, false)
}

/// Enables the restored plugin `id` when everything it declares is
/// granted, it is not turned off by the user and plugins can run here.
fn restart(manager: &mut PluginManager, id: &PluginId) -> Restart {
    let Ok(Some(record)) = manager.store().plugin(id) else {
        return Restart::Disabled("the restored plugin is not installed".into());
    };
    let Some(active) = record.active() else {
        return Restart::Disabled("the restored plugin has no active version".into());
    };
    let granted = manager.store().grants(id).unwrap_or_default();
    let missing = deckpilot_plugin_store::missing_grants(&granted, &active.grants());
    if !missing.is_empty() {
        return Restart::AwaitingConsent(missing);
    }
    if let Ok(Some(tombstone)) = manager.store().tombstone(id) {
        return Restart::Disabled(format!("{} by the user", tombstone.decision));
    }
    if !super::execution_supported() {
        return Restart::Disabled("plugins cannot run on this platform".into());
    }
    match manager.enable(id) {
        Ok(()) => Restart::Enabled,
        Err(e) => Restart::Disabled(format!("restored, but not enabled: {e}")),
    }
}

/// At every load of `record`: a bundled copy must be a version this agent
/// pins, and its installed files (in `dir`) must still match the pins. A
/// mismatch marks the plugin broken. A version this agent does not pin (an
/// older copy whose update waits for the user's consent, or a copy from
/// another build) is refused without being marked broken: nothing is known
/// to be wrong with it, but nothing vouches for it either. Other sources
/// are not pinned (`Ok(None)`).
pub(super) fn check_installed<'a>(
    manager: &mut PluginManager,
    bundle: &'a Bundle,
    record: &PluginRecord,
    dir: &Path,
) -> Result<Option<&'a Pin>, String> {
    if record.source != InstallSource::Bundled {
        return Ok(None);
    }
    let Some(pin) = bundle.pin_of(record) else {
        return Err(format!(
            "this agent pins no bundled {} {}, so it does not load it",
            record.id,
            record
                .active()
                .map(|v| v.version.to_string())
                .unwrap_or_default()
        ));
    };
    deckpilot_plugin_bundled::verify_installed(dir, pin)
        .map(|()| Some(pin))
        .map_err(|e| {
            let problem = e.to_string();
            let _ = manager.mark_broken(&record.id, &problem);
            problem
        })
}

/// The module bytes about to go to the host are the pinned ones.
pub(super) fn check_module(
    manager: &mut PluginManager,
    record: &PluginRecord,
    pin: Option<&Pin>,
    module: &[u8],
) -> Result<(), String> {
    let Some(pin) = pin else {
        return Ok(());
    };
    deckpilot_plugin_bundled::check_module(pin, module).map_err(|e| {
        let why = e.to_string();
        let _ = manager.mark_broken(&record.id, &why);
        why
    })
}

#[cfg(test)]
mod tests;
