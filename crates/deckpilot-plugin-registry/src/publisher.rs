//! **Experimental.** The first-party publisher signature: how DeckPilot
//! knows that a `.dpplugin` release artifact of one of its own plugins
//! (`deckpilot.*`) was released by DeckPilot
//! (`docs/marketplace/publisher-signature.md`).
//!
//! The plugins DeckPilot bundles are built, packaged and released in
//! `knittingcode/deckpilot-plugins`. Each release artifact is an ordinary
//! `.dpplugin` (the existing format, `docs/marketplace/artifact-contract.md`)
//! with a detached minisign signature by the **first-party publisher
//! role**. Before an application build stages such an artifact as a
//! bundled plugin it calls [`verify_release`], which checks, in order:
//!
//! 1. the pinned publisher keys are provisioned ([`PublisherKeys::pinned`],
//!    `publisher/first-party.json`, compiled in; never a key from the
//!    artifact, its manifest, its id or the repository it came from);
//! 2. the package's size and sha256 against the reviewed claim
//!    ([`ReleaseClaim`], from the app repository's artifact lock);
//! 3. a threshold of distinct, non-revoked publisher keys signed exactly
//!    these bytes with exactly [`release_comment`] (id, version, sha256 and
//!    size: a valid signature of another plugin, version or file never
//!    passes, nor a registry or updater signature). Each key signs in its
//!    own file, [`signature_file_name`] (`<package>.<KEYID>.minisig`), and
//!    a file counts only for the one pinned key its name and its signature
//!    both name ([`check_signatures`]);
//! 4. that no revocation names the release ([`RevokedRelease`]);
//! 5. the package itself with the first-party reader rules
//!    (`deckpilot_plugin_package::verify_package`, `first_party`: archive
//!    limits, manifest rules, id and version, the module check);
//! 6. compatibility with the host ([`HostEnvironment`]: `engines.deckpilot`,
//!    `engines.pluginApi`, `platforms`);
//! 7. rollback: never below the highest version an application release
//!    shipped, and the same version only with the same files
//!    ([`ReleaseFloor`], from `plugins/first-party/released-pins.json`).
//!
//! # Authenticity is not authorization
//!
//! A [`VerifiedRelease`] says who released the bytes and nothing about
//! what they may do. It carries no grant and no tier. Permissions are
//! decided exactly as before: a bundled copy is trusted by the pins
//! compiled into the agent (`deckpilot-plugin-bundled`), seeding derives
//! only low-tier grants, and every medium- and high-tier permission
//! (credentials, private network, process execution through `tools`, …)
//! waits for the user's consent.
//!
//! **The privileged-kinds gate is closed** ([`crate::privileged_policy`]).
//! A signed artifact may not declare any of plugin API 1.9's privileged
//! kinds (`tools`, which is process execution, `resources`,
//! `projectContext`, `hostViews`, `openUrl.fromParams`, `resource`
//! parameters, `node.changesContext`, host sources, host views,
//! `statusItems`, `dashboardCards`): [`verify_release`] refuses it with
//! [`PublisherError::PrivilegedGateClosed`] whatever the signature says.
//! Those kinds reach a plugin only from sources built in this repository
//! and pinned in the agent, as today (X12). Opening the gate needs the
//! independent security review of
//! `docs/marketplace/publisher-review-request.md` and a code change
//! (`PRIVILEGED_GATE_OPEN` and the review recorded in the compiled
//! privileged policy); there is no configuration, flag or key that opens
//! it. An opened gate admits exactly the reviewed policy (each plugin's
//! one version, its exact permissions and privileged constructs) with at
//! least two distinct pinned keys, reads the package with the bundled
//! rules, and is still only a way to **stage a bundled plugin**: a
//! registry copy of a privileged plugin stays refused by the store.
//!
//! No signing code is in this module: signing is the `publish` feature's
//! (`deckpilot-registry publisher sign`), run only in
//! `knittingcode/deckpilot-plugins`' release environment.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use deckpilot_plugin_manifest::{
    FIRST_PARTY_PUBLISHER, HostEnvironment, Incompatibility, Manifest, PackageDigest, PluginId,
    Sha256Digest,
};
use deckpilot_plugin_package::{
    ExpectedPackage, Files, Limits, MANIFEST, PackageError, read_archive, sha256, verify_package,
};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::model::RevokedVersions;
use crate::privileged_policy::{self, Privileged, PrivilegedGate};
use crate::sig::{self, SigError, key_identity};

/// Prefix of every publisher trusted comment. Distinct from the registry's
/// (`deckpilot-registry v1 role:`) and from the updater's
/// (`timestamp:…\tfile:…`).
pub const COMMENT_PREFIX: &str = "deckpilot-publisher v1 role:";

/// The only `publisherKeysVersion`.
pub const KEYS_VERSION: u32 = 1;

/// Largest publisher keys document.
pub const MAX_KEYS_BYTES: usize = 16 * 1024;

/// Largest signature file (the registry's limit).
pub const MAX_SIGNATURE_BYTES: usize = crate::MAX_SIGNATURE_BYTES;

/// Most keys a publisher role may have, current and revoked each.
pub const MAX_KEYS: usize = 4;

/// Most signature files a release may present: one per pinned key, current
/// or revoked. More is refused, never truncated.
pub const MAX_SIGNATURE_FILES: usize = 2 * MAX_KEYS;

/// `<package>.<KEYID>.minisig`: the signature file of the key `key_id`
/// (16 uppercase hex characters, as minisign prints key ids) for the
/// package file `package_file`, next to it. One file per signing key; the
/// single name `<package>.minisig` is not used.
pub fn signature_file_name(package_file: &str, key_id: &str) -> String {
    format!("{package_file}.{key_id}.minisig")
}

/// The `KEYID` part of `file_name` when it is a signature file name of
/// `package_file` (`<package_file>.<KEYID>.minisig`, `KEYID` not empty and
/// without a dot). Whether it is a well-formed key id is the verifier's
/// check ([`is_key_id`]).
pub fn key_id_in_file_name<'a>(package_file: &str, file_name: &'a str) -> Option<&'a str> {
    file_name
        .strip_prefix(package_file)?
        .strip_prefix('.')?
        .strip_suffix(".minisig")
        .filter(|id| !id.is_empty() && !id.contains('.'))
}

/// Whether `text` is a minisign key id as minisign prints it: exactly 16
/// characters `0-9A-F`.
pub fn is_key_id(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

/// The minisign key id of a base64-wrapped public key (16 uppercase hex).
pub fn key_id(public_key_b64: &str) -> Option<String> {
    sig::public_key_id(public_key_b64).ok()
}

/// The pinned publisher keys: `publisher/first-party.json` of this crate,
/// compiled in. Changing them is a reviewed change to this repository and
/// reaches users with an application release; nothing at run time can
/// replace them.
pub const PINNED_KEYS: &str = include_str!("../publisher/first-party.json");

/// The minisign key ids of the production first-party publisher keys the
/// owner made on 2026-11-21 (key A, key B), as [`PINNED_KEYS`] pins them
/// with threshold 2. A test holds the compiled keys to exactly these.
pub const PRODUCTION_KEY_IDS: [&str; 2] = ["BDCDC80985EB60B5", "8C3C4E42700FA702"];

/// Prefix of the trusted comment of a **key test** signature
/// ([`test_comment`]): a separate domain from [`COMMENT_PREFIX`], so a test
/// signature never counts for a release, whatever bytes it covers.
pub const TEST_COMMENT_PREFIX: &str = "deckpilot-publisher-test v1 role:test";

/// Largest key test run number.
pub const MAX_TEST_RUN: u32 = 9999;

/// The fixed message a key test signs for run `run`
/// (`deckpilot.publisher-test--v<run>`): text, never a `.dpplugin` (not a
/// ZIP archive, no manifest), the same bytes on every machine.
pub fn test_message(run: u32) -> Vec<u8> {
    format!(
        "deckpilot-publisher-test v1 run:{run}\n\
         This message tests the DeckPilot first-party publisher keys. It is not a plugin \
         package, and a signature of it is never a release signature.\n"
    )
    .into_bytes()
}

/// The file name of the key test message of run `run`; its signature files
/// are `<this>.<KEYID>.minisig` ([`signature_file_name`]).
pub fn test_message_file_name(run: u32) -> String {
    format!("deckpilot-publisher-test-v{run}.txt")
}

/// `deckpilot-publisher-test v1 role:test run:<run> sha256:<hex>
/// size:<bytes>`: the trusted comment of a key test signature of
/// [`test_message`].
pub fn test_comment(run: u32, message: &PackageDigest) -> String {
    format!(
        "{TEST_COMMENT_PREFIX} run:{run} sha256:{} size:{}",
        message.sha256, message.size
    )
}

/// Checks a key test (`release test-verify`): `signatures` of
/// [`test_message`] `run` by a threshold of distinct, current `keys`, each
/// with exactly [`test_comment`]. Proves that whoever made them holds the
/// secret keys of `keys`. It is the only check that accepts a test
/// signature; [`verify_release`] never does (its comment is another
/// domain).
pub fn verify_test_signatures(
    signatures: &[SignatureFile],
    keys: &PublisherKeys,
    run: u32,
) -> Result<Signatures, PublisherError> {
    keys.validate().map_err(PublisherError::Keys)?;
    if !keys.is_provisioned() {
        return Err(PublisherError::NotProvisioned);
    }
    if run == 0 || run > MAX_TEST_RUN {
        return Err(PublisherError::Package(format!(
            "test run {run}: 1 to {MAX_TEST_RUN}"
        )));
    }
    if signatures.len() > MAX_SIGNATURE_FILES {
        return Err(PublisherError::TooManySignatures {
            count: signatures.len(),
        });
    }
    let message = test_message(run);
    let comment = test_comment(run, &digest_of(&message));
    let checks = report_with_comment(&message, signatures, keys, &comment)?;
    threshold_of(keys, checks)
}

/// `deckpilot-publisher v1 role:release id:<id> version:<version>
/// sha256:<hex> size:<bytes>`: what a release signature's trusted comment
/// must be, byte for byte.
pub fn release_comment(id: &PluginId, version: &Version, package: &PackageDigest) -> String {
    format!(
        "{COMMENT_PREFIX}release id:{id} version:{version} sha256:{} size:{}",
        package.sha256, package.size
    )
}

/// `publisher/first-party.json`: the first-party publisher role.
///
/// `keys` empty means **not provisioned**: the file is valid, but every
/// verification fails with [`PublisherError::NotProvisioned`]. The
/// production keys were provisioned on 2026-11-21 ([`PRODUCTION_KEY_IDS`],
/// threshold 2); an empty set is still refused, fail closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PublisherKeys {
    pub publisher_keys_version: u32,
    /// Always [`FIRST_PARTY_PUBLISHER`]: the role signs `deckpilot.*` only.
    pub publisher: String,
    /// Base64-wrapped minisign public keys (the registry key format).
    pub keys: Vec<String>,
    /// Distinct keys that must each have signed a release.
    pub threshold: u64,
    /// Keys that must never count again (a lost or compromised key). A
    /// release signed by one is refused even when other keys also signed.
    pub revoked_keys: Vec<String>,
}

impl PublisherKeys {
    /// The keys compiled into this build ([`PINNED_KEYS`]).
    pub fn pinned() -> Result<Self, PublisherError> {
        Self::from_json(PINNED_KEYS.as_bytes())
    }

    /// Parses and validates a publisher keys document.
    pub fn from_json(bytes: &[u8]) -> Result<Self, PublisherError> {
        if bytes.len() > MAX_KEYS_BYTES {
            return Err(PublisherError::Keys(format!(
                "{} bytes; at most {MAX_KEYS_BYTES}",
                bytes.len()
            )));
        }
        let keys: Self =
            serde_json::from_slice(bytes).map_err(|e| PublisherError::Keys(e.to_string()))?;
        keys.validate().map_err(PublisherError::Keys)?;
        Ok(keys)
    }

    /// The document's rules: version 1, publisher `deckpilot`, at most
    /// four distinct valid keys and four revoked ones, no key both current
    /// and revoked, and a threshold from 1 to the number of keys (1 when
    /// there are none).
    pub fn validate(&self) -> Result<(), String> {
        if self.publisher_keys_version != KEYS_VERSION {
            return Err(format!(
                "publisherKeysVersion {} (only {KEYS_VERSION})",
                self.publisher_keys_version
            ));
        }
        if self.publisher != FIRST_PARTY_PUBLISHER {
            return Err(format!(
                "publisher `{}`: the role is only for `{FIRST_PARTY_PUBLISHER}`",
                self.publisher
            ));
        }
        if self.keys.len() > MAX_KEYS || self.revoked_keys.len() > MAX_KEYS {
            return Err(format!(
                "at most {MAX_KEYS} keys and {MAX_KEYS} revoked keys"
            ));
        }
        let identities = |keys: &[String], what: &str| -> Result<BTreeSet<[u8; 32]>, String> {
            let mut seen = BTreeSet::new();
            for (n, key) in keys.iter().enumerate() {
                let id = key_identity(key).map_err(|e| format!("{what}[{n}]: {e}"))?;
                if !seen.insert(id) {
                    return Err(format!("{what}[{n}] is listed twice"));
                }
            }
            Ok(seen)
        };
        let current = identities(&self.keys, "keys")?;
        let revoked = identities(&self.revoked_keys, "revokedKeys")?;
        if !current.is_disjoint(&revoked) {
            return Err("a key is both current and revoked".into());
        }
        // A signature file is matched to its key by the key id: one id must
        // name one key, current or revoked.
        let mut ids = BTreeSet::new();
        for key in self.keys.iter().chain(&self.revoked_keys) {
            let id = sig::public_key_id(key).map_err(|e| e.to_string())?;
            if !ids.insert(id.clone()) {
                return Err(format!("the key id {id} names two keys"));
            }
        }
        let count = u64::try_from(current.len()).unwrap_or(u64::MAX);
        if self.threshold == 0 || self.threshold > count.max(1) {
            return Err(format!(
                "threshold {} for {} key(s)",
                self.threshold,
                current.len()
            ));
        }
        Ok(())
    }

    /// Whether any key is pinned.
    pub fn is_provisioned(&self) -> bool {
        !self.keys.is_empty()
    }

    /// Short fingerprints (the first 8 bytes of each Ed25519 key, hex) of
    /// the current keys, for logs and the audit record.
    pub fn fingerprints(&self) -> Vec<String> {
        self.keys.iter().filter_map(|k| fingerprint(k)).collect()
    }

    /// The key ids of the current (non-revoked) keys: the signature files a
    /// client fetches, one per id ([`signature_file_name`]).
    pub fn signature_key_ids(&self) -> Vec<String> {
        self.keys.iter().filter_map(|k| key_id(k)).collect()
    }
}

/// The first 8 bytes of a key's Ed25519 key, hex.
pub fn fingerprint(public_key_b64: &str) -> Option<String> {
    key_identity(public_key_b64).ok().map(|id| {
        id[..8].iter().fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        })
    })
}

/// What a reviewed artifact lock says a release is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseClaim {
    pub id: PluginId,
    pub version: Version,
    pub package: PackageDigest,
}

/// A release that must never be used, with the reason (an artifact lock's
/// `revoked`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokedRelease {
    pub id: PluginId,
    pub versions: RevokedVersions,
    pub reason: String,
}

/// Where release artifacts are downloaded from: the plugin repository's
/// GitHub Releases, one release per plugin version (`<id>--v<version>`),
/// like the registry's packages. Trust never comes from this URL: only
/// from the claim and the signature.
pub const RELEASE_DOWNLOAD_PREFIX: &str =
    "https://github.com/knittingcode/deckpilot-plugins/releases/download/";

/// The only `artifactsVersion`.
pub const ARTIFACTS_VERSION: u32 = 1;

/// `plugins/first-party/artifacts.json` of the application repository: the
/// reviewed list of first-party release artifacts an application build
/// stages as bundled plugins instead of building them from source, and the
/// releases it must never use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ArtifactLock {
    #[serde(rename = "$comment", default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub artifacts_version: u32,
    pub plugins: Vec<LockedArtifact>,
    pub revoked: Vec<RevokedRelease>,
}

/// One locked artifact: the claim, where the package is downloaded from,
/// and the keys whose signature files are fetched next to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LockedArtifact {
    pub id: PluginId,
    pub version: Version,
    pub sha256: Sha256Digest,
    pub size: u64,
    /// The package's immutable release URL: exactly
    /// [`LockedArtifact::package_url`] (the release of this version, never
    /// `latest`), written out so that the reviewed entry shows it.
    pub url: String,
    /// The minisign key ids (16 uppercase hex) of the keys that signed the
    /// release: one signature file `<url>.<KEYID>.minisig` is fetched per
    /// id. Trust still comes only from the pinned keys and their threshold.
    pub key_ids: Vec<String>,
}

impl LockedArtifact {
    /// What [`verify_release`] checks the downloaded package against.
    pub fn claim(&self) -> ReleaseClaim {
        ReleaseClaim {
            id: self.id.clone(),
            version: self.version.clone(),
            package: PackageDigest {
                sha256: self.sha256,
                size: self.size,
            },
        }
    }

    /// `<prefix><id>--v<version>/<id>-<version>.dpplugin`.
    pub fn package_url(&self) -> String {
        format!(
            "{RELEASE_DOWNLOAD_PREFIX}{id}--v{v}/{id}-{v}.dpplugin",
            id = self.id,
            v = self.version
        )
    }

    /// The signature file of the key `key_id` next to the package
    /// ([`signature_file_name`]).
    pub fn signature_url(&self, key_id: &str) -> String {
        signature_file_name(&self.package_url(), key_id)
    }
}

impl ArtifactLock {
    /// Parses and checks a lock: format 1, first-party ids only, one entry
    /// per id, each `url` the release's immutable package URL, distinct
    /// well-formed `keyIds`, no locked release that the lock itself revokes.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let lock: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if lock.artifacts_version != ARTIFACTS_VERSION {
            return Err(format!(
                "artifactsVersion {} (only {ARTIFACTS_VERSION})",
                lock.artifacts_version
            ));
        }
        let mut ids = BTreeSet::new();
        for artifact in &lock.plugins {
            if artifact.id.publisher() != FIRST_PARTY_PUBLISHER {
                return Err(format!("{} is not a first-party plugin", artifact.id));
            }
            if !ids.insert(artifact.id.as_str()) {
                return Err(format!("{} is locked twice", artifact.id));
            }
            if artifact.url != artifact.package_url() {
                return Err(format!(
                    "{} {}: url `{}` is not the release's immutable package URL {}",
                    artifact.id,
                    artifact.version,
                    artifact.url,
                    artifact.package_url()
                ));
            }
            if artifact.key_ids.is_empty() {
                return Err(format!(
                    "{} {}: keyIds names no signing key",
                    artifact.id, artifact.version
                ));
            }
            let mut key_ids = BTreeSet::new();
            for key_id in &artifact.key_ids {
                if !is_key_id(key_id) {
                    return Err(format!(
                        "{} {}: keyIds `{key_id}` is not a key id (16 characters 0-9A-F)",
                        artifact.id, artifact.version
                    ));
                }
                if !key_ids.insert(key_id.as_str()) {
                    return Err(format!(
                        "{} {}: keyIds lists {key_id} twice",
                        artifact.id, artifact.version
                    ));
                }
            }
            if let Some(r) = lock
                .revoked
                .iter()
                .find(|r| r.id == artifact.id && r.versions.contains(&artifact.version))
            {
                return Err(format!(
                    "{} {} is locked and revoked ({})",
                    artifact.id, artifact.version, r.reason
                ));
            }
        }
        Ok(lock)
    }
}

/// The highest version of a plugin an application release shipped, with
/// its pinned files (`released-pins.json`): a release below it is a
/// rollback, and the same version must have the same files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseFloor {
    pub version: Version,
    /// Size and sha256 by path, as `bundled/pins.json` pins them.
    pub files: BTreeMap<String, PackageDigest>,
}

/// What [`verify_release`] checks a release against besides the keys.
#[derive(Debug, Clone, Copy)]
pub struct ReleasePolicy<'a> {
    /// The host the release is for. `None` skips the compatibility check:
    /// only `release sign`'s own check before signing, which knows no host;
    /// an application build always names its host.
    pub host: Option<&'a HostEnvironment>,
    pub floor: Option<&'a ReleaseFloor>,
    pub revoked: &'a [RevokedRelease],
    pub limits: &'a Limits,
    /// The privileged-kinds gate: [`PrivilegedGate::compiled`] everywhere
    /// but in tests. Closed refuses every privileged usage; open admits
    /// exactly the reviewed policy with at least two distinct keys.
    pub gate: PrivilegedGate<'a>,
}

/// Why a release was refused. Every variant is a refusal: there is no
/// warning-only outcome.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublisherError {
    #[error("the publisher keys are invalid: {0}")]
    Keys(String),
    #[error(
        "no first-party publisher key is pinned in this build (publisher/first-party.json): \
         nothing can be verified until the owner provisions one"
    )]
    NotProvisioned,
    #[error("the claim is for {found}, a first-party release is `{FIRST_PARTY_PUBLISHER}.*`")]
    NotFirstParty { found: String },
    #[error("the signature is {size} bytes; at most {MAX_SIGNATURE_BYTES}")]
    SignatureTooLarge { size: usize },
    #[error("{count} signature files; at most {MAX_SIGNATURE_FILES} (one per pinned key)")]
    TooManySignatures { count: usize },
    #[error(
        "{valid} valid signature(s) from distinct pinned publisher keys, {threshold} required \
         ({})",
        if .ignored.is_empty() { "no other signature file".to_owned() } else { .ignored.join("; ") }
    )]
    BelowThreshold {
        valid: usize,
        threshold: u64,
        /// Why each other file did not count, `<KEYID>: <reason>`.
        ignored: Vec<String>,
    },
    #[error("the package is {actual}, the claim says {expected}")]
    DigestMismatch { expected: String, actual: String },
    #[error("signed by a revoked publisher key ({fingerprint})")]
    RevokedKey { fingerprint: String },
    #[error("the publisher signature does not verify: {0}")]
    Signature(#[from] SigError),
    #[error("{id} {version} is revoked: {reason}")]
    Revoked {
        id: PluginId,
        version: Version,
        reason: String,
    },
    #[error(
        "the manifest declares {}: plugin API 1.9's privileged kinds never come from a signed \
         artifact; the gate stays closed until the security review of \
         docs/marketplace/publisher-review-request.md",
        .usages.join(", ")
    )]
    PrivilegedGateClosed { usages: Vec<String> },
    #[error(
        "{id} {version} declares plugin API 1.9's privileged kinds that the reviewed privileged \
         policy does not admit: {reason}"
    )]
    PrivilegedNotReviewed {
        id: String,
        version: String,
        reason: String,
    },
    #[error("the package is invalid: {0}")]
    Package(String),
    #[error("not compatible with this DeckPilot: {}", list(.0))]
    Incompatible(Vec<Incompatibility>),
    #[error("{id} {version} is below {floor}, which a DeckPilot release already shipped")]
    Rollback {
        id: PluginId,
        version: Version,
        floor: Version,
    },
    #[error(
        "{id} {version} was shipped by a DeckPilot release with other files ({files}); a \
         changed plugin needs a new version"
    )]
    SameVersionOtherFiles {
        id: PluginId,
        version: Version,
        files: String,
    },
}

fn list(items: &[Incompatibility]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

impl From<PackageError> for PublisherError {
    fn from(error: PackageError) -> Self {
        Self::Package(error.to_string())
    }
}

/// A release whose signature, package, compatibility and version passed
/// [`verify_release`]. **Authenticity only:** it grants nothing (see the
/// module documentation).
#[derive(Debug, Clone)]
pub struct VerifiedRelease {
    claim: ReleaseClaim,
    manifest: Manifest,
    files: Files,
    signers: Vec<String>,
    checks: Vec<SignatureCheck>,
    /// `None`: no privileged kind. Otherwise how the reviewed policy
    /// admitted it ([`Privileged::describe`]).
    privileged: Option<String>,
}

impl VerifiedRelease {
    /// How the open gate admitted the release's privileged kinds, or
    /// `None` when it declares none.
    pub fn privileged(&self) -> Option<&str> {
        self.privileged.as_deref()
    }

    pub fn claim(&self) -> &ReleaseClaim {
        &self.claim
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Every file of the package by path (`plugin.wasm` included).
    pub fn files(&self) -> &Files {
        &self.files
    }

    /// Size and sha256 of every file, as the bundled pins record them.
    pub fn file_digests(&self) -> BTreeMap<String, PackageDigest> {
        digests(&self.files)
    }

    /// Fingerprints of the publisher keys whose signature counted.
    pub fn signers(&self) -> &[String] {
        &self.signers
    }

    /// What each signature file was worth, in the order given.
    pub fn signature_checks(&self) -> &[SignatureCheck] {
        &self.checks
    }

    /// The audit record of this verification.
    pub fn audit(&self, at: DateTime<Utc>) -> AuditRecord {
        AuditRecord {
            at,
            outcome: AuditOutcome::Verified,
            id: self.claim.id.to_string(),
            version: self.claim.version.to_string(),
            sha256: self.claim.package.sha256.to_string(),
            size: self.claim.package.size,
            signers: self.signers.clone(),
            reason: None,
        }
    }
}

fn digests(files: &Files) -> BTreeMap<String, PackageDigest> {
    files
        .iter()
        .map(|(path, bytes)| {
            (
                path.clone(),
                PackageDigest {
                    sha256: sha256(bytes),
                    size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                },
            )
        })
        .collect()
}

/// The outcome of one verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditOutcome {
    Verified,
    Refused,
}

/// One line of the publisher audit log (JSON Lines): every verification,
/// accepted or refused, with what was checked and why it was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    #[serde(with = "crate::datetime")]
    pub at: DateTime<Utc>,
    pub outcome: AuditOutcome,
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub size: u64,
    /// Fingerprints of the keys whose signature counted (empty when refused).
    pub signers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl AuditRecord {
    /// The record of a refused verification.
    pub fn refused(claim: &ReleaseClaim, error: &PublisherError, at: DateTime<Utc>) -> Self {
        Self {
            at,
            outcome: AuditOutcome::Refused,
            id: claim.id.to_string(),
            version: claim.version.to_string(),
            sha256: claim.package.sha256.to_string(),
            size: claim.package.size,
            signers: Vec::new(),
            reason: Some(error.to_string()),
        }
    }

    /// The record as one JSON line (with the newline).
    pub fn to_line(&self) -> String {
        let mut line = serde_json::to_string(self).unwrap_or_default();
        line.push('\n');
        line
    }
}

/// One signature file of a release: the key id its name gives
/// (`<package>.<KEYID>.minisig`) and its bytes (base64 minisign text, at
/// most [`MAX_SIGNATURE_BYTES`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureFile {
    pub key_id: String,
    pub bytes: Vec<u8>,
}

/// What one signature file was worth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureCheck {
    /// A valid signature by the pinned, current key the file names.
    Counted { key_id: String, fingerprint: String },
    /// Not counted, with the reason.
    Ignored { key_id: String, reason: String },
}

impl SignatureCheck {
    pub fn key_id(&self) -> &str {
        match self {
            Self::Counted { key_id, .. } | Self::Ignored { key_id, .. } => key_id,
        }
    }
}

/// The signature files that counted, and why the others did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signatures {
    /// Fingerprints of the distinct keys whose signature counted.
    pub signers: Vec<String>,
    pub checks: Vec<SignatureCheck>,
}

/// The publisher signature check on its own (step 3 of [`verify_release`],
/// which callers normally use): each file counts for at most one key, the
/// pinned current key whose id is both in the file name and in the
/// signature, once, and only if it signed exactly these bytes with exactly
/// [`release_comment`]. Duplicates, unknown keys, mismatched names, wrong
/// comments, malformed or oversized files and invalid signatures never
/// count. A valid signature by a **revoked** key refuses the release. Fewer
/// than `keys.threshold` counted keys refuses it (fail closed).
pub fn check_signatures(
    package: &[u8],
    files: &[SignatureFile],
    keys: &PublisherKeys,
    claim: &ReleaseClaim,
) -> Result<Signatures, PublisherError> {
    let checks = signature_report(package, files, keys, claim)?;
    threshold_of(keys, checks)
}

/// The counted keys of `checks`, refused below `keys.threshold`.
fn threshold_of(
    keys: &PublisherKeys,
    checks: Vec<SignatureCheck>,
) -> Result<Signatures, PublisherError> {
    let signers: Vec<String> = checks
        .iter()
        .filter_map(|c| match c {
            SignatureCheck::Counted { fingerprint, .. } => Some(fingerprint.clone()),
            SignatureCheck::Ignored { .. } => None,
        })
        .collect();
    let threshold = usize::try_from(keys.threshold).unwrap_or(usize::MAX);
    if keys.threshold == 0 || signers.len() < threshold {
        return Err(PublisherError::BelowThreshold {
            valid: signers.len(),
            threshold: keys.threshold,
            ignored: checks
                .iter()
                .filter_map(|c| match c {
                    SignatureCheck::Ignored { key_id, reason } => {
                        Some(format!("{key_id}: {reason}"))
                    }
                    SignatureCheck::Counted { .. } => None,
                })
                .collect(),
        });
    }
    Ok(Signatures { signers, checks })
}

/// What each signature file is worth ([`check_signatures`] without the
/// threshold, for reports): every file is [`SignatureCheck::Counted`] at
/// most once per key, or [`SignatureCheck::Ignored`] with the reason. Still
/// refuses too many files, invalid keys and a valid signature by a revoked
/// key.
pub fn signature_report(
    package: &[u8],
    files: &[SignatureFile],
    keys: &PublisherKeys,
    claim: &ReleaseClaim,
) -> Result<Vec<SignatureCheck>, PublisherError> {
    let comment = release_comment(&claim.id, &claim.version, &claim.package);
    report_with_comment(package, files, keys, &comment)
}

/// [`signature_report`] for the trusted comment `comment`.
fn report_with_comment(
    package: &[u8],
    files: &[SignatureFile],
    keys: &PublisherKeys,
    comment: &str,
) -> Result<Vec<SignatureCheck>, PublisherError> {
    keys.validate().map_err(PublisherError::Keys)?;
    if files.len() > MAX_SIGNATURE_FILES {
        return Err(PublisherError::TooManySignatures { count: files.len() });
    }
    let by_id = |list: &[String]| -> BTreeMap<String, String> {
        list.iter()
            .filter_map(|k| key_id(k).map(|id| (id, k.clone())))
            .collect()
    };
    let current = by_id(&keys.keys);
    let revoked = by_id(&keys.revoked_keys);
    let mut counted = BTreeSet::new();
    let mut checks = Vec::new();
    for file in files {
        let check = match check_file(package, file, &current, &revoked, &counted, comment)? {
            Ok(print) => {
                counted.insert(file.key_id.clone());
                SignatureCheck::Counted {
                    key_id: file.key_id.clone(),
                    fingerprint: print,
                }
            }
            Err(reason) => SignatureCheck::Ignored {
                key_id: file.key_id.clone(),
                reason,
            },
        };
        checks.push(check);
    }
    Ok(checks)
}

/// One file: `Ok(Ok(fingerprint))` counts, `Ok(Err(reason))` is ignored,
/// `Err` refuses the release (a valid signature by a revoked key).
fn check_file(
    package: &[u8],
    file: &SignatureFile,
    current: &BTreeMap<String, String>,
    revoked: &BTreeMap<String, String>,
    counted: &BTreeSet<String>,
    comment: &str,
) -> Result<Result<String, String>, PublisherError> {
    if !is_key_id(&file.key_id) {
        return Ok(Err(
            "the file name does not name a key id (16 uppercase hex characters)".into(),
        ));
    }
    let signature = match read_signature(&file.bytes) {
        Ok(signature) => signature,
        Err(e) => return Ok(Err(e.to_string())),
    };
    match sig::signature_key_id(&signature) {
        Ok(inside) if inside == file.key_id => {}
        Ok(inside) => {
            return Ok(Err(format!(
                "the file is named for key {} but the signature names key {inside}",
                file.key_id
            )));
        }
        Err(e) => return Ok(Err(e.to_string())),
    }
    if let Some(key) = revoked.get(&file.key_id) {
        if sig::verify_exact(key, &signature, package, comment).is_ok() {
            return Err(PublisherError::RevokedKey {
                fingerprint: fingerprint(key).unwrap_or_default(),
            });
        }
        return Ok(Err(
            "a revoked key, and the signature does not verify".into()
        ));
    }
    let Some(key) = current.get(&file.key_id) else {
        return Ok(Err("not a pinned publisher key".into()));
    };
    if counted.contains(&file.key_id) {
        return Ok(Err("a second file for the same key".into()));
    }
    Ok(sig::verify_exact(key, &signature, package, comment)
        .map(|()| fingerprint(key).unwrap_or_default())
        .map_err(|e| e.to_string()))
}

/// Verifies a first-party release artifact (`package`, the `.dpplugin`
/// bytes, and `signatures`, its signature files: one per key, a threshold
/// of distinct pinned keys needed, [`check_signatures`]) against the
/// publisher `keys`, the reviewed `claim` and the `policy`. See the module
/// documentation for the order of the checks.
pub fn verify_release(
    package: &[u8],
    signatures: &[SignatureFile],
    keys: &PublisherKeys,
    claim: &ReleaseClaim,
    policy: &ReleasePolicy<'_>,
) -> Result<VerifiedRelease, PublisherError> {
    keys.validate().map_err(PublisherError::Keys)?;
    if !keys.is_provisioned() {
        return Err(PublisherError::NotProvisioned);
    }
    if claim.id.publisher() != FIRST_PARTY_PUBLISHER {
        return Err(PublisherError::NotFirstParty {
            found: claim.id.to_string(),
        });
    }
    if signatures.len() > MAX_SIGNATURE_FILES {
        return Err(PublisherError::TooManySignatures {
            count: signatures.len(),
        });
    }
    check_bytes(package, claim, policy.limits)?;
    let Signatures { signers, checks } = check_signatures(package, signatures, keys, claim)?;
    if let Some(revoked) = policy
        .revoked
        .iter()
        .find(|r| r.id == claim.id && r.versions.contains(&claim.version))
    {
        return Err(PublisherError::Revoked {
            id: claim.id.clone(),
            version: claim.version.clone(),
            reason: revoked.reason.clone(),
        });
    }

    let (verified, privileged) = check_contents(package, claim, policy.limits, policy.gate)?;
    let privileged = match privileged {
        Privileged::None => None,
        reviewed @ Privileged::Reviewed {
            policy: reviewed_policy,
            ..
        } => {
            // A privileged release needs at least two distinct pinned keys
            // that actually signed, and at least the policy's threshold,
            // whatever the pinned threshold says.
            let needed = reviewed_policy.needed_signers(keys.threshold);
            let signed = u64::try_from(signers.len()).unwrap_or(0);
            if keys.threshold < privileged_policy::MIN_THRESHOLD || signed < needed {
                return Err(PublisherError::PrivilegedNotReviewed {
                    id: claim.id.to_string(),
                    version: claim.version.to_string(),
                    reason: format!(
                        "a privileged release needs {needed} distinct pinned publisher keys \
                         (pinned threshold {}), {signed} signed",
                        keys.threshold
                    ),
                });
            }
            Some(reviewed.describe())
        }
    };
    if let Some(host) = policy.host {
        verified
            .manifest()
            .check_compatibility(host)
            .map_err(PublisherError::Incompatible)?;
    }
    if let Some(floor) = policy.floor {
        check_floor(claim, floor, verified.files())?;
    }
    Ok(VerifiedRelease {
        claim: claim.clone(),
        manifest: verified.manifest().clone(),
        files: verified.files().clone(),
        signers,
        checks,
        privileged,
    })
}

/// What [`verify_release`] checks of a package besides its signature,
/// revocation, host and floor: the claimed bytes, the privileged-kinds gate
/// `gate` and the first-party package rules, with the claim's id and
/// version. `release sign` runs it **before** it loads the secret key, so
/// no archive is parsed while the key is in memory. (The threshold of a
/// privileged release is [`verify_release`]'s check: here no signature
/// exists yet.)
pub fn check_release_package(
    package: &[u8],
    claim: &ReleaseClaim,
    limits: &Limits,
    gate: PrivilegedGate<'_>,
) -> Result<Manifest, PublisherError> {
    if claim.id.publisher() != FIRST_PARTY_PUBLISHER {
        return Err(PublisherError::NotFirstParty {
            found: claim.id.to_string(),
        });
    }
    check_bytes(package, claim, limits)?;
    Ok(check_contents(package, claim, limits, gate)?
        .0
        .manifest()
        .clone())
}

/// The package, with the first-party rules. The privileged kinds are
/// checked first, so a refusal says it is the gate. A package the open gate
/// admits (exactly the reviewed policy) is read with the bundled rules, the
/// only ones that accept the privileged kinds, against its own files (its
/// bytes already matched the claim).
fn check_contents<'g>(
    package: &[u8],
    claim: &ReleaseClaim,
    limits: &Limits,
    gate: PrivilegedGate<'g>,
) -> Result<(deckpilot_plugin_package::VerifiedPackage, Privileged<'g>), PublisherError> {
    let files = read_archive(package, limits)?;
    let manifest_bytes = files
        .get(MANIFEST)
        .ok_or_else(|| PublisherError::Package(format!("{MANIFEST} is missing")))?;
    let privileged = privileged_policy::check(gate, manifest_bytes, &claim.id, &claim.version)?;
    if let Privileged::Reviewed { .. } = privileged {
        let pinned = deckpilot_plugin_package::ExpectedFiles {
            id: claim.id.clone(),
            version: claim.version.clone(),
            files: digests(&files),
        };
        let verified = deckpilot_plugin_package::verify_bundled_files(files, &pinned, limits)?;
        return Ok((verified, privileged));
    }
    let expected = ExpectedPackage {
        id: claim.id.clone(),
        version: claim.version.clone(),
        package: claim.package.clone(),
        manifest_sha256: sha256(manifest_bytes),
        permissions: None,
        first_party: true,
    };
    Ok((verify_package(package, &expected, limits)?, privileged))
}

/// The bytes are the claimed bytes, before anything parses them.
fn check_bytes(
    package: &[u8],
    claim: &ReleaseClaim,
    limits: &Limits,
) -> Result<(), PublisherError> {
    let size = u64::try_from(package.len()).unwrap_or(u64::MAX);
    if size > limits.max_archive_bytes {
        return Err(PackageError::ArchiveTooLarge {
            size,
            limit: limits.max_archive_bytes,
        }
        .into());
    }
    let actual = PackageDigest {
        sha256: sha256(package),
        size,
    };
    if actual != claim.package {
        return Err(PublisherError::DigestMismatch {
            expected: describe(&claim.package),
            actual: describe(&actual),
        });
    }
    Ok(())
}

/// Whether the closed privileged-kinds gate would refuse a release of this
/// manifest: `Ok(true)` when it declares any of plugin API 1.9's privileged
/// kinds. The application repository's checks use it to refuse marking
/// such a plugin as built from a release artifact (`bundled.json`
/// `"source": "artifact"`) before anything is downloaded; the verification
/// itself always applies the gate.
pub fn is_privileged(manifest_bytes: &[u8]) -> Result<bool, PublisherError> {
    match check_gate(manifest_bytes) {
        Ok(()) => Ok(false),
        Err(PublisherError::PrivilegedGateClosed { .. }) => Ok(true),
        Err(other) => Err(other),
    }
}

/// The closed privileged-kinds gate (see the module documentation). A
/// manifest that does not even parse is refused here, never waved through
/// to a later check.
fn check_gate(manifest_bytes: &[u8]) -> Result<(), PublisherError> {
    let manifest = Manifest::from_slice(manifest_bytes)
        .map_err(|e| PublisherError::Package(format!("{MANIFEST}: {e}")))?;
    privileged_policy::check(
        PrivilegedGate::Closed,
        manifest_bytes,
        &manifest.id,
        &manifest.version,
    )
    .map(|_| ())
}

/// Never below what a release shipped; the same version only with the same
/// files.
fn check_floor(
    claim: &ReleaseClaim,
    floor: &ReleaseFloor,
    files: &Files,
) -> Result<(), PublisherError> {
    if claim.version < floor.version {
        return Err(PublisherError::Rollback {
            id: claim.id.clone(),
            version: claim.version.clone(),
            floor: floor.version.clone(),
        });
    }
    if claim.version == floor.version {
        let files = digests(files);
        if files != floor.files {
            return Err(PublisherError::SameVersionOtherFiles {
                id: claim.id.clone(),
                version: claim.version.clone(),
                files: changed(&floor.files, &files),
            });
        }
    }
    Ok(())
}

fn describe(digest: &PackageDigest) -> String {
    format!("sha256 {}, {} bytes", digest.sha256, digest.size)
}

/// The paths that differ between two file sets, for the message.
fn changed(old: &BTreeMap<String, PackageDigest>, new: &BTreeMap<String, PackageDigest>) -> String {
    let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    paths
        .into_iter()
        .filter(|path| old.get(*path) != new.get(*path))
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Reads a base64 minisign signature file: its text, trimmed of the final
/// newline. The format is checked by the verification.
pub fn read_signature(bytes: &[u8]) -> Result<String, PublisherError> {
    if bytes.len() > MAX_SIGNATURE_BYTES {
        return Err(PublisherError::SignatureTooLarge { size: bytes.len() });
    }
    let invalid = || {
        PublisherError::Signature(SigError::Signature(
            deckpilot_update::signature::SignatureError::InvalidSignature,
        ))
    };
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?.trim();
    // A signature is base64 of the four minisign lines.
    STANDARD.decode(text).map_err(|_| invalid())?;
    Ok(text.to_owned())
}

/// The sha256 of `bytes` (re-exported for the tools that build claims).
pub fn digest_of(bytes: &[u8]) -> PackageDigest {
    PackageDigest {
        sha256: sha256(bytes),
        size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
    }
}

/// Parses `sha256` text for a claim.
pub fn parse_sha256(text: &str) -> Result<Sha256Digest, PublisherError> {
    Sha256Digest::parse(text).map_err(|e| PublisherError::Package(format!("sha256: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_keys_are_the_two_production_keys() {
        // The production keys of 2026-11-21 (docs/marketplace/
        // publisher-signature.md, "Provisioning"): exactly key A and key B,
        // distinct, threshold 2, publisher deckpilot, nothing revoked.
        // Changing them changes this test in review.
        let keys = PublisherKeys::pinned().unwrap();
        assert!(keys.is_provisioned());
        assert_eq!(keys.publisher, FIRST_PARTY_PUBLISHER);
        assert_eq!(keys.publisher_keys_version, KEYS_VERSION);
        assert_eq!(keys.threshold, 2);
        assert_eq!(keys.keys.len(), 2);
        assert_eq!(keys.revoked_keys, Vec::<String>::new());
        assert_eq!(keys.signature_key_ids(), PRODUCTION_KEY_IDS);
        assert_ne!(PRODUCTION_KEY_IDS[0], PRODUCTION_KEY_IDS[1]);
        let identities: BTreeSet<[u8; 32]> =
            keys.keys.iter().map(|k| key_identity(k).unwrap()).collect();
        assert_eq!(identities.len(), 2, "two distinct Ed25519 keys");
        // As docs/marketplace/publisher-signature.md lists them.
        assert_eq!(
            keys.fingerprints(),
            ["8f3f9b211a1f2bad", "98a1f76b2dddce87"]
        );
        // The base64 public key files (`<key>.pub` with its newline), as the
        // key ceremony recorded them.
        let file_sha256: Vec<String> = keys
            .keys
            .iter()
            .map(|k| sha256(format!("{k}\n").as_bytes()).to_string())
            .collect();
        assert_eq!(
            file_sha256,
            [
                "16bdfa14a38950fb9d767724733a0ab577bce3f459c690fe399c7a3a0501fc93",
                "4d7127c66e16e6b6040f8b172f9aa5267f9b935532732615a8bbfd07033c3f14",
            ]
        );
    }

    #[test]
    fn test_comments_are_another_domain() {
        let message = test_message(1);
        let comment = test_comment(1, &digest_of(&message));
        assert!(comment.starts_with("deckpilot-publisher-test v1 role:test run:1 sha256:"));
        assert!(!comment.starts_with(COMMENT_PREFIX));
        assert!(!comment.starts_with(sig::COMMENT_PREFIX));
        // Fixed bytes, and never a package.
        assert_eq!(message, test_message(1));
        assert_ne!(message, test_message(2));
        assert!(!message.starts_with(b"PK"));
        assert!(read_archive(&message, &Limits::default()).is_err());
        assert_eq!(test_message_file_name(7), "deckpilot-publisher-test-v7.txt");
    }

    #[test]
    fn comments_are_domain_separated() {
        let id = PluginId::parse("deckpilot.github").unwrap();
        let digest = digest_of(b"x");
        let comment = release_comment(&id, &Version::new(0, 2, 1), &digest);
        assert_eq!(
            comment,
            format!(
                "deckpilot-publisher v1 role:release id:deckpilot.github version:0.2.1 \
                 sha256:{} size:1",
                digest.sha256
            )
        );
        assert!(!comment.starts_with(sig::COMMENT_PREFIX));
    }

    /// The gate is closed for the bundled plugins that use plugin API 1.9's
    /// privileged kinds (process execution included) and open to nothing:
    /// the plugins without them pass it.
    #[test]
    fn the_privileged_kinds_gate_is_closed() {
        let closed = [
            include_str!("../../../plugins/first-party/contracts/deckpilot.docker/manifest.json"),
            include_str!("../../../plugins/first-party/contracts/deckpilot.git/manifest.json"),
            include_str!("../../../plugins/first-party/contracts/deckpilot.projects/manifest.json"),
            include_str!(
                "../../../plugins/first-party/contracts/deckpilot.workflows/manifest.json"
            ),
            include_str!(
                "../../../plugins/first-party/contracts/deckpilot.workspace/manifest.json"
            ),
        ];
        for manifest in closed {
            let error = check_gate(manifest.as_bytes()).unwrap_err();
            assert!(
                matches!(&error, PublisherError::PrivilegedGateClosed { usages } if !usages.is_empty()),
                "{error}"
            );
            assert!(error.to_string().contains("publisher-review-request.md"));
        }
        let git =
            include_str!("../../../plugins/first-party/contracts/deckpilot.git/manifest.json");
        let error = check_gate(git.as_bytes()).unwrap_err().to_string();
        assert!(
            error.contains("permissions["),
            "names the tools permission: {error}"
        );
        for open in [
            include_str!("../../../plugins/first-party/contracts/deckpilot.github/manifest.json"),
            include_str!("../../../plugins/first-party/contracts/deckpilot.gitlab/manifest.json"),
            include_str!("../../../plugins/first-party/contracts/deckpilot.jira/manifest.json"),
            // `keyEffects` (plugin API 1.15) is not a privileged kind.
            include_str!(
                "../../../plugins/first-party/contracts/deckpilot.key-effects/manifest.json"
            ),
            include_str!(
                "../../../plugins/first-party/contracts/deckpilot.notifications/manifest.json"
            ),
        ] {
            check_gate(open.as_bytes()).unwrap();
            Manifest::from_slice(open.as_bytes())
                .unwrap()
                .validate_first_party()
                .unwrap();
        }
    }

    #[test]
    fn the_gate_refuses_a_manifest_that_does_not_parse() {
        for bytes in [&b"{ not json"[..], b"{}", b"[]", b""] {
            assert!(
                matches!(check_gate(bytes), Err(PublisherError::Package(_))),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn keys_documents_are_checked() {
        let doc = |extra: &str| {
            format!(
                "{{\"publisherKeysVersion\":1,\"publisher\":\"deckpilot\",\"keys\":[],\
                 \"threshold\":1,\"revokedKeys\":[]{extra}}}"
            )
        };
        assert!(PublisherKeys::from_json(doc("").as_bytes()).is_ok());
        assert!(PublisherKeys::from_json(doc(",\"extra\":1").as_bytes()).is_err());
        let other = doc("").replace("\"deckpilot\"", "\"acme\"");
        assert!(PublisherKeys::from_json(other.as_bytes()).is_err());
        let zero = doc("").replace("\"threshold\":1", "\"threshold\":0");
        assert!(PublisherKeys::from_json(zero.as_bytes()).is_err());
        let two = doc("").replace("\"threshold\":1", "\"threshold\":2");
        assert!(PublisherKeys::from_json(two.as_bytes()).is_err());
        let v2 = doc("").replace("Version\":1", "Version\":2");
        assert!(PublisherKeys::from_json(v2.as_bytes()).is_err());
        let bad_key = doc("").replace("\"keys\":[]", "\"keys\":[\"not a key\"]");
        assert!(PublisherKeys::from_json(bad_key.as_bytes()).is_err());
    }
}
