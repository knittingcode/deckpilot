//! Custom key effect profiles (schema 22; `docs/key-effects.md`, "Effect
//! profiles"): the user's named sets of effects for running, succeeded,
//! failed and cancelled. Built-in profiles (`builtin:…`) are never stored;
//! they come from `deckpilot_core::key_effects::profile` and cannot be
//! changed or deleted, only duplicated.
//!
//! - **Saved** with the revision it was edited from: a save over a newer
//!   revision is refused (`revision`), so two windows never overwrite each
//!   other silently.
//! - **Names** are unique, ignoring case, among all profiles (built-in
//!   ones included).
//! - **Deleted** only while nothing uses it: an action, a layout's key or
//!   a workflow whose configuration names its id (`inUse`, listing them).
//! - **Imported** profiles are added when no profile has their id; a local
//!   one with the same id is kept as it is.
//!
//! Effects are never stored here: a profile only describes them.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use deckpilot_core::key_effects::EffectSpec;
use deckpilot_core::key_effects::profile::{
    EffectProfile, EffectProfileId, MAX_CUSTOM_PROFILES, MAX_PROFILE_NAME, ProfileError, builtin,
    builtin_profiles,
};
pub use deckpilot_core::key_effects::profile::{
    EffectProfileEntry as StoredEffectProfile, EffectProfileUse, UseKind,
};

use crate::sqlite::{SqliteStore, now};
use crate::{Result, StorageError};

/// Schema 22: the custom effect profiles. Additive: a new, empty table.
pub(crate) const SCHEMA: &str = r"
    CREATE TABLE IF NOT EXISTS key_effect_profiles (
        id         TEXT PRIMARY KEY NOT NULL,
        name       TEXT NOT NULL,
        states     TEXT NOT NULL,
        revision   INTEGER NOT NULL CHECK (revision >= 1),
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
";

/// What migration 22 adds, undone (tests that take a store back).
#[cfg(test)]
pub(crate) const UNDO_22: &str = "DROP TABLE key_effect_profiles;";

use deckpilot_core::key_effects::profile::MAX_LISTED_USES;

/// The effects of a stored profile (its `states` column).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct States {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    running: Option<EffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    succeeded: Option<EffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<EffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cancelled: Option<EffectSpec>,
}

impl States {
    fn of(profile: &EffectProfile) -> Self {
        Self {
            running: profile.running,
            succeeded: profile.succeeded,
            failed: profile.failed,
            cancelled: profile.cancelled,
        }
    }

    fn into_profile(self, id: EffectProfileId, name: String) -> EffectProfile {
        EffectProfile {
            id,
            name,
            running: self.running,
            succeeded: self.succeeded,
            failed: self.failed,
            cancelled: self.cancelled,
        }
    }
}

/// Why a profile operation was refused. [`EffectProfileError::code`] is
/// stable; no message contains a parameter's value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EffectProfileError {
    #[error(transparent)]
    Invalid(#[from] ProfileError),
    #[error("there is no such effect profile")]
    Unknown,
    #[error("a built-in effect profile cannot be changed or deleted; duplicate it instead")]
    Builtin,
    #[error("the effect profile was changed elsewhere (now revision {0}); reload it")]
    Revision(u32),
    #[error("an effect profile with this name already exists")]
    NameTaken,
    #[error("at most {MAX_CUSTOM_PROFILES} effect profiles can be kept")]
    Limit,
    /// An import would add more profiles than there is room for; nothing
    /// was written.
    #[error(
        "the import adds {new} effect profile(s), but only {room} more can be kept \
         (at most {MAX_CUSTOM_PROFILES}); delete some first"
    )]
    ImportLimit { new: usize, room: usize },
    #[error("the effect profile is used in {0} place(s); remove those uses first")]
    InUse(u32, Vec<EffectProfileUse>),
}

impl EffectProfileError {
    /// The stable code: `effectProfile.<code>`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(error) => error.code(),
            Self::Unknown => "unknown",
            Self::Builtin => "builtin",
            Self::Revision(_) => "revision",
            Self::NameTaken => "nameTaken",
            Self::Limit | Self::ImportLimit { .. } => "limit",
            Self::InUse(..) => "inUse",
        }
    }
}

impl From<EffectProfileError> for StorageError {
    fn from(error: EffectProfileError) -> Self {
        Self::EffectProfile(Box::new(error))
    }
}

fn refused(error: impl Into<EffectProfileError>) -> StorageError {
    error.into().into()
}

struct Row {
    id: String,
    name: String,
    states: String,
    revision: u32,
    updated_at: i64,
}

const SELECT: &str = "SELECT id, name, states, revision, updated_at FROM key_effect_profiles";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        name: r.get(1)?,
        states: r.get(2)?,
        revision: r.get(3)?,
        updated_at: r.get(4)?,
    })
}

fn decode(row: Row) -> Result<(EffectProfile, u32, i64)> {
    let id: EffectProfileId = row
        .id
        .parse()
        .map_err(|_| StorageError::Invalid("a stored effect profile has an invalid id".into()))?;
    let states: States = serde_json::from_str(&row.states)?;
    Ok((
        states.into_profile(id, row.name),
        row.revision,
        row.updated_at,
    ))
}

fn stored_rows(connection: &Connection) -> Result<Vec<(EffectProfile, u32, i64)>> {
    let rows: Vec<Row> = connection
        .prepare(&format!("{SELECT} ORDER BY name COLLATE NOCASE, id"))?
        .query_map([], row)?
        .collect::<rusqlite::Result<_>>()?;
    rows.into_iter().map(decode).collect()
}

fn stored(connection: &Connection, id: &EffectProfileId) -> Result<Option<(EffectProfile, u32)>> {
    let found = connection
        .query_row(&format!("{SELECT} WHERE id = ?1"), [id.as_str()], row)
        .optional()?;
    found
        .map(decode)
        .transpose()
        .map(|found| found.map(|(profile, revision, _)| (profile, revision)))
}

/// Case-insensitive name comparison (Unicode lowercase).
fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Whether a profile other than `except` is named `name`.
fn name_taken(connection: &Connection, name: &str, except: &EffectProfileId) -> Result<bool> {
    if builtin_profiles()
        .iter()
        .any(|profile| same_name(&profile.name, name))
    {
        return Ok(true);
    }
    let names: Vec<(String, String)> = connection
        .prepare("SELECT id, name FROM key_effect_profiles")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(names
        .iter()
        .any(|(id, other)| id != except.as_str() && same_name(other, name)))
}

fn count(connection: &Connection) -> Result<usize> {
    let count: i64 =
        connection.query_row("SELECT COUNT(*) FROM key_effect_profiles", [], |r| r.get(0))?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

/// Stores `profile` at `revision`; returns the time it recorded as
/// `updated_at`, so a caller reports the stored value, not a second clock
/// read.
fn write(
    connection: &Connection,
    profile: &EffectProfile,
    revision: u32,
    created: bool,
) -> Result<i64> {
    let states = serde_json::to_string(&States::of(profile))?;
    let stamp = now();
    if created {
        connection.execute(
            "INSERT INTO key_effect_profiles (id, name, states, revision, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![profile.id.as_str(), profile.name, states, revision, stamp],
        )?;
    } else {
        connection.execute(
            "UPDATE key_effect_profiles SET name = ?2, states = ?3, revision = ?4, updated_at = ?5
             WHERE id = ?1",
            params![profile.id.as_str(), profile.name, states, revision, stamp],
        )?;
    }
    Ok(stamp)
}

/// Whether the JSON `document` names `id` as a whole string value.
fn mentions(document: &str, quoted: &str) -> bool {
    document.contains(quoted)
}

/// Every place that names profile `id`: saved actions, layouts (a key's
/// own action and its parameters), and workflows (steps, nodes, inline
/// actions) of every DeckPilot profile. The id is a UUID, so a match is
/// the profile itself.
fn uses(connection: &Connection, id: &EffectProfileId) -> Result<Vec<EffectProfileUse>> {
    Ok(uses_of_all(connection, std::slice::from_ref(id))?
        .pop()
        .unwrap_or_default())
}

/// [`uses`] of each of `ids`, in the same order, reading every action,
/// layout and profile document once for all of them (a listing would
/// otherwise scan the documents three times per effect profile).
fn uses_of_all(
    connection: &Connection,
    ids: &[EffectProfileId],
) -> Result<Vec<Vec<EffectProfileUse>>> {
    // Each id as a JSON string: `"<id>"`.
    let quoted: Vec<String> = ids
        .iter()
        .map(|id| serde_json::to_string(id.as_str()))
        .collect::<serde_json::Result<_>>()?;
    let mut found: Vec<Vec<EffectProfileUse>> = vec![Vec::new(); ids.len()];
    if ids.is_empty() {
        return Ok(found);
    }
    let named = |document: &str| -> Vec<usize> {
        quoted
            .iter()
            .enumerate()
            .filter(|(_, quoted)| mentions(document, quoted))
            .map(|(i, _)| i)
            .collect()
    };

    let mut statement = connection.prepare("SELECT document FROM library_actions ORDER BY id")?;
    for document in statement.query_map([], |r| r.get::<_, String>(0))? {
        let document = document?;
        let matched = named(&document);
        if matched.is_empty() {
            continue;
        }
        let name = serde_json::from_str::<serde_json::Value>(&document)
            .ok()
            .and_then(|value| value.get("name")?.as_str().map(str::to_owned))
            .unwrap_or_default();
        for i in matched {
            found[i].push(EffectProfileUse {
                kind: UseKind::Action,
                name: name.clone(),
                profile: None,
            });
        }
    }

    let mut statement =
        connection.prepare("SELECT name, document FROM layouts ORDER BY name COLLATE NOCASE")?;
    for row in statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (name, document) = row?;
        for i in named(&document) {
            found[i].push(EffectProfileUse {
                kind: UseKind::Layout,
                name: name.clone(),
                profile: None,
            });
        }
    }

    let mut statement =
        connection.prepare("SELECT name, document FROM profiles ORDER BY name COLLATE NOCASE")?;
    let rows: Vec<(String, String)> = statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (profile, document) in rows {
        let matched = named(&document);
        if matched.is_empty() {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(&document)?;
        let workflows: Vec<(String, String)> = value
            .get("workflows")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|workflow| {
                let name = workflow
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                (name, workflow.to_string())
            })
            .collect();
        for i in matched {
            let before = found[i].len();
            for (name, workflow) in &workflows {
                if mentions(workflow, &quoted[i]) {
                    found[i].push(EffectProfileUse {
                        kind: UseKind::Workflow,
                        name: name.clone(),
                        profile: Some(profile.clone()),
                    });
                }
            }
            if found[i].len() == before {
                // Somewhere else in the profile's own configuration.
                found[i].push(EffectProfileUse {
                    kind: UseKind::Workflow,
                    name: String::new(),
                    profile: Some(profile.clone()),
                });
            }
        }
    }
    Ok(found)
}

fn listed(
    profile: EffectProfile,
    builtin: bool,
    revision: u32,
    updated_at: Option<i64>,
    mut uses: Vec<EffectProfileUse>,
) -> StoredEffectProfile {
    let use_count = u32::try_from(uses.len()).unwrap_or(u32::MAX);
    uses.truncate(MAX_LISTED_USES);
    StoredEffectProfile {
        profile,
        builtin,
        revision,
        updated_at,
        use_count,
        uses,
    }
}

/// `name` made unique among the profiles here and `also` (names given
/// earlier in the same import): `Name (2)`, `Name (3)`, … within the length
/// limit.
fn unique_name(
    connection: &Connection,
    name: &str,
    id: &EffectProfileId,
    also: &[String],
) -> Result<String> {
    let name = name.trim();
    let taken = |candidate: &str| -> Result<bool> {
        Ok(also.iter().any(|other| same_name(other, candidate))
            || name_taken(connection, candidate, id)?)
    };
    if !taken(name)? {
        return Ok(name.to_owned());
    }
    for n in 2..=MAX_CUSTOM_PROFILES * 2 + builtin_profiles().len() + 1 {
        let suffix = format!(" ({n})");
        let room = MAX_PROFILE_NAME.saturating_sub(suffix.chars().count());
        let candidate: String = name.chars().take(room).collect::<String>() + &suffix;
        if !taken(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(refused(EffectProfileError::NameTaken))
}

/// What an import does with its effect profiles here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportedProfiles {
    /// Added, each with the name it is stored under (`Name (2)` … when the
    /// export's name is taken).
    pub added: Vec<EffectProfile>,
    /// Kept as they are here (a profile has the id), by the export's name.
    pub kept: Vec<String>,
}

/// What adding the imported `profiles` does, without writing anything:
/// built-in ids are left out, a profile whose id exists here is kept, a
/// new one gets a name no other profile has. Refused (`limit`) when the
/// new ones do not fit, so an import never leaves actions naming a profile
/// that was not added.
fn resolve_imported(
    connection: &Connection,
    profiles: &[EffectProfile],
) -> Result<ImportedProfiles> {
    let mut resolved = ImportedProfiles::default();
    let mut names: Vec<String> = Vec::new();
    for profile in profiles {
        profile.validate().map_err(refused)?;
        if profile.id.is_builtin() || resolved.added.iter().any(|p| p.id == profile.id) {
            continue;
        }
        if stored(connection, &profile.id)?.is_some() {
            resolved.kept.push(profile.name.trim().to_owned());
            continue;
        }
        let name = unique_name(connection, &profile.name, &profile.id, &names)?;
        names.push(name.clone());
        resolved.added.push(EffectProfile {
            name,
            ..profile.clone()
        });
    }
    let room = MAX_CUSTOM_PROFILES.saturating_sub(count(connection)?);
    if resolved.added.len() > room {
        return Err(refused(EffectProfileError::ImportLimit {
            new: resolved.added.len(),
            room,
        }));
    }
    Ok(resolved)
}

/// Adds the imported `profiles` (in the transaction of an import) as
/// [`resolve_imported`] decides, and returns what it stored: the names may
/// differ from an earlier plan's when another window took a name in
/// between. Refused, writing nothing, when they do not fit.
pub(crate) fn add_imported(
    connection: &Connection,
    profiles: &[EffectProfile],
) -> Result<ImportedProfiles> {
    let resolved = resolve_imported(connection, profiles)?;
    for profile in &resolved.added {
        write(connection, profile, 1, true)?;
    }
    Ok(resolved)
}

impl SqliteStore {
    /// What importing `profiles` would do here (the names they would be
    /// stored under, those kept), without writing; refused (`limit`) when
    /// they do not fit. The import's summary is made from it.
    pub fn plan_effect_profile_import(
        &self,
        profiles: &[EffectProfile],
    ) -> Result<ImportedProfiles> {
        resolve_imported(self.connection(), profiles)
    }

    /// Every profile: the built-in ones first, then the user's by name,
    /// each with where it is used.
    pub fn effect_profiles(&self) -> Result<Vec<StoredEffectProfile>> {
        let connection = self.connection();
        let builtin = builtin_profiles();
        let stored = stored_rows(connection)?;
        let ids: Vec<EffectProfileId> = builtin
            .iter()
            .map(|profile| profile.id.clone())
            .chain(stored.iter().map(|(profile, ..)| profile.id.clone()))
            .collect();
        let mut found = uses_of_all(connection, &ids)?.into_iter();
        let mut all = Vec::with_capacity(ids.len());
        for profile in builtin {
            all.push(listed(
                profile,
                true,
                0,
                None,
                found.next().unwrap_or_default(),
            ));
        }
        for (profile, revision, updated_at) in stored {
            let uses = found.next().unwrap_or_default();
            all.push(listed(profile, false, revision, Some(updated_at), uses));
        }
        Ok(all)
    }

    /// The profile `id`, built-in or the user's; `None` when there is
    /// none (it was deleted, or comes from a newer DeckPilot). What the
    /// agent resolves a `keyFeedback` reference with.
    pub fn effect_profile(&self, id: &EffectProfileId) -> Result<Option<EffectProfile>> {
        if id.is_builtin() {
            return Ok(builtin(id));
        }
        Ok(stored(self.connection(), id)?.map(|(profile, _)| profile))
    }

    /// Creates (`expected_revision` `None`, an id no profile has) or
    /// changes (the revision it was edited from) a custom profile. The
    /// name is trimmed. Refused for a built-in id, an invalid profile, a
    /// taken name, a newer stored revision, or a profile deleted meanwhile.
    pub fn save_effect_profile(
        &self,
        profile: &EffectProfile,
        expected_revision: Option<u32>,
    ) -> Result<StoredEffectProfile> {
        if profile.id.is_builtin() {
            return Err(refused(EffectProfileError::Builtin));
        }
        profile.validate().map_err(refused)?;
        let saved = EffectProfile {
            name: profile.name.trim().to_owned(),
            ..profile.clone()
        };
        let tx = self.write_transaction()?;
        let current = stored(&tx, &saved.id)?.map(|(_, revision)| revision);
        let revision = match (current, expected_revision) {
            (None, None) => {
                if count(&tx)? >= MAX_CUSTOM_PROFILES {
                    return Err(refused(EffectProfileError::Limit));
                }
                1
            }
            (Some(current), Some(expected)) if current == expected => current + 1,
            (Some(current), _) => return Err(refused(EffectProfileError::Revision(current))),
            (None, Some(_)) => return Err(refused(EffectProfileError::Unknown)),
        };
        if name_taken(&tx, &saved.name, &saved.id)? {
            return Err(refused(EffectProfileError::NameTaken));
        }
        let updated_at = write(&tx, &saved, revision, current.is_none())?;
        let found = uses(&tx, &saved.id)?;
        tx.commit()?;
        Ok(listed(saved, false, revision, Some(updated_at), found))
    }

    /// Deletes custom profile `id` when nothing uses it; refused with the
    /// uses otherwise, and for a built-in one.
    pub fn delete_effect_profile(&self, id: &EffectProfileId) -> Result<()> {
        if id.is_builtin() {
            return Err(refused(EffectProfileError::Builtin));
        }
        let tx = self.write_transaction()?;
        if stored(&tx, id)?.is_none() {
            return Err(refused(EffectProfileError::Unknown));
        }
        let mut found = uses(&tx, id)?;
        if !found.is_empty() {
            let total = u32::try_from(found.len()).unwrap_or(u32::MAX);
            found.truncate(MAX_LISTED_USES);
            return Err(refused(EffectProfileError::InUse(total, found)));
        }
        tx.execute(
            "DELETE FROM key_effect_profiles WHERE id = ?1",
            [id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The custom profiles among `ids` (for an export of what the exported
    /// configuration uses); built-in and unknown ids are left out.
    pub fn effect_profiles_with_ids(&self, ids: &[EffectProfileId]) -> Result<Vec<EffectProfile>> {
        let mut found = Vec::new();
        for id in ids {
            if id.is_builtin() {
                continue;
            }
            if let Some((profile, _)) = stored(self.connection(), id)? {
                found.push(profile);
            }
        }
        Ok(found)
    }

    /// The ids of every custom profile (for an export).
    pub fn effect_profile_ids(&self) -> Result<Vec<EffectProfileId>> {
        Ok(stored_rows(self.connection())?
            .into_iter()
            .map(|(profile, ..)| profile.id)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_core::key_effects::profile::TERMINAL_STATUS;
    use deckpilot_core::key_effects::{EffectSpec, FAILURE_RED, RUNNING_YELLOW, SUCCESS_GREEN};
    use deckpilot_core::{
        ActionInstance, ActionInstanceId, ActionParameters, ActionTypeId, ParameterValue, Profile,
    };

    use crate::ConfigStore;

    use super::*;

    fn custom(name: &str) -> EffectProfile {
        EffectProfile {
            id: EffectProfileId::new_custom(),
            name: name.into(),
            running: Some(EffectSpec::pulse(RUNNING_YELLOW)),
            succeeded: Some(EffectSpec::flash(SUCCESS_GREEN, 3)),
            failed: Some(EffectSpec::flash(FAILURE_RED, 3)),
            cancelled: None,
        }
    }

    fn code(error: StorageError) -> &'static str {
        match error {
            StorageError::EffectProfile(error) => error.code(),
            other => panic!("{other}"),
        }
    }

    #[test]
    fn built_in_profiles_are_listed_and_never_stored() {
        let store = SqliteStore::open_in_memory().unwrap();
        let all = store.effect_profiles().unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].builtin);
        assert_eq!(all[0].profile.id.as_str(), TERMINAL_STATUS);
        assert_eq!(all[0].revision, 0);
        let id = EffectProfileId::terminal_status();
        assert_eq!(
            store.effect_profile(&id).unwrap(),
            Some(EffectProfile::terminal_status())
        );
        let mut changed = EffectProfile::terminal_status();
        changed.name = "Mine".into();
        assert_eq!(
            code(store.save_effect_profile(&changed, None).unwrap_err()),
            "builtin"
        );
        assert_eq!(
            code(store.delete_effect_profile(&id).unwrap_err()),
            "builtin"
        );
    }

    #[test]
    fn profiles_are_created_renamed_duplicated_and_deleted() {
        let store = SqliteStore::open_in_memory().unwrap();
        let build = custom("  Build  ");
        let saved = store.save_effect_profile(&build, None).unwrap();
        assert_eq!((saved.revision, saved.builtin), (1, false));
        assert_eq!(saved.profile.name, "Build", "trimmed");
        assert_eq!(
            store.effect_profile(&build.id).unwrap().unwrap(),
            saved.profile
        );

        // Rename: from the revision it was edited from.
        let renamed = EffectProfile {
            name: "Deploy".into(),
            ..saved.profile.clone()
        };
        let saved = store.save_effect_profile(&renamed, Some(1)).unwrap();
        assert_eq!(saved.revision, 2);
        // A save from the old revision (another window) is refused.
        assert_eq!(
            code(store.save_effect_profile(&renamed, Some(1)).unwrap_err()),
            "revision"
        );
        // Creating over an existing id is a stale editor, too.
        assert_eq!(
            code(store.save_effect_profile(&renamed, None).unwrap_err()),
            "revision"
        );

        // Duplicate: a new id and a name of its own.
        let copy = EffectProfile {
            id: EffectProfileId::new_custom(),
            name: "DEPLOY".into(),
            ..saved.profile.clone()
        };
        assert_eq!(
            code(store.save_effect_profile(&copy, None).unwrap_err()),
            "nameTaken",
            "names ignore case"
        );
        let built_in_name = EffectProfile {
            name: "terminal status".into(),
            ..copy.clone()
        };
        assert_eq!(
            code(store.save_effect_profile(&built_in_name, None).unwrap_err()),
            "nameTaken"
        );
        let copy = EffectProfile {
            name: "Deploy (copy)".into(),
            ..copy
        };
        store.save_effect_profile(&copy, None).unwrap();
        let names: Vec<String> = store
            .effect_profiles()
            .unwrap()
            .into_iter()
            .map(|p| p.profile.name)
            .collect();
        assert_eq!(names, ["Terminal status", "Deploy", "Deploy (copy)"]);

        store.delete_effect_profile(&copy.id).unwrap();
        assert_eq!(store.effect_profile(&copy.id).unwrap(), None);
        assert_eq!(
            code(store.delete_effect_profile(&copy.id).unwrap_err()),
            "unknown"
        );
        // Saving a deleted profile from its old revision does not revive it.
        assert_eq!(
            code(store.save_effect_profile(&copy, Some(1)).unwrap_err()),
            "unknown"
        );
    }

    #[test]
    fn invalid_profiles_and_too_many_are_refused() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mut bad = custom("Bad");
        bad.succeeded = Some(EffectSpec::pulse(SUCCESS_GREEN));
        let error = store.save_effect_profile(&bad, None).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the succeeded effect: a completion effect must end by itself"
        );
        assert_eq!(code(error), "invalidEffect");
        for n in 0..MAX_CUSTOM_PROFILES {
            store
                .save_effect_profile(&custom(&format!("P{n}")), None)
                .unwrap();
        }
        assert_eq!(
            code(
                store
                    .save_effect_profile(&custom("One more"), None)
                    .unwrap_err()
            ),
            "limit"
        );
    }

    /// An action whose `keyFeedback` names `id`, as `terminal.run`'s does.
    fn feedback_action(name: &str, id: &EffectProfileId) -> ActionInstance {
        ActionInstance {
            id: ActionInstanceId::new(),
            name: name.into(),
            action_type: ActionTypeId::new("terminal.run").unwrap(),
            parameters: ActionParameters::new()
                .with("keyFeedback", ParameterValue::Text(id.as_str().to_owned())),
            description: String::new(),
            icon: None,
            label: None,
        }
    }

    /// A key's own parameters (a layout) and a workflow's step overrides
    /// are uses too; a use elsewhere in a profile's configuration is named
    /// by the profile.
    #[test]
    fn layouts_and_workflows_are_uses() {
        use deckpilot_core::{
            BindingTarget, ControlBinding, DeviceLayout, OnFailure, Trigger, Workflow,
        };
        let store = SqliteStore::open_in_memory().unwrap();
        let (keyed, stepped, other) = (custom("Keyed"), custom("Stepped"), custom("Other"));
        for profile in [&keyed, &stepped, &other] {
            store.save_effect_profile(profile, None).unwrap();
        }
        let mut profile = Profile::new("Work");
        let action = feedback_action("Run", &EffectProfileId::terminal_status());
        let overrides = |id: &EffectProfileId| {
            ActionParameters::new()
                .with("keyFeedback", ParameterValue::Text(id.as_str().to_owned()))
        };
        let mut layout = DeviceLayout::new("Main", deckpilot_device::models::stream_deck_mk2().id);
        layout.pages[0].bindings.push(ControlBinding::new(
            deckpilot_device::ControlId::Key { index: 0 },
            Trigger::Press,
            BindingTarget::Action {
                action: action.id,
                overrides: overrides(&keyed.id),
            },
        ));
        profile.layouts.push(layout);
        let mut workflow = Workflow::new("Release").step(action.id, OnFailure::Stop);
        workflow.steps[0].overrides = overrides(&stepped.id);
        profile.workflows.push(workflow);
        profile.actions.push(action);
        store.save_profile(&profile).unwrap();
        let listed = store.effect_profiles().unwrap();
        let uses = |id: &EffectProfileId| {
            listed
                .iter()
                .find(|p| p.profile.id == *id)
                .unwrap()
                .uses
                .clone()
        };
        assert_eq!(
            uses(&keyed.id),
            [EffectProfileUse {
                kind: UseKind::Layout,
                name: "Main".into(),
                profile: None,
            }]
        );
        assert_eq!(
            uses(&stepped.id),
            [EffectProfileUse {
                kind: UseKind::Workflow,
                name: "Release".into(),
                profile: Some("Work".into()),
            }]
        );
        assert_eq!(uses(&other.id), []);
        for id in [&keyed.id, &stepped.id] {
            assert_eq!(code(store.delete_effect_profile(id).unwrap_err()), "inUse");
        }
        // Named somewhere else in the profile's document: the profile.
        let elsewhere = store
            .connection()
            .query_row("SELECT document FROM profiles", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
            .replacen('{', &format!("{{\"note\":\"{}\",", other.id), 1);
        store
            .connection()
            .execute("UPDATE profiles SET document = ?1", [&elsewhere])
            .unwrap();
        assert_eq!(
            store
                .effect_profiles()
                .unwrap()
                .into_iter()
                .find(|p| p.profile.id == other.id)
                .unwrap()
                .uses,
            [EffectProfileUse {
                kind: UseKind::Workflow,
                name: String::new(),
                profile: Some("Work".into()),
            }]
        );
        // The listing reads every document once for all profiles; each
        // profile's uses are what its own check (delete) finds.
        let listed = store.effect_profiles().unwrap();
        assert_eq!(listed.len(), 4);
        for entry in &listed {
            assert_eq!(
                entry.uses,
                super::uses(store.connection(), &entry.profile.id).unwrap(),
                "{}",
                entry.profile.name
            );
        }
        assert!(!listed[0].uses.is_empty(), "the built-in one is used");
        assert_eq!(uses_of_all(store.connection(), &[]).unwrap().len(), 0);
    }

    /// A save reports the `updated_at` it stored, not a later clock read.
    #[test]
    fn a_save_reports_the_stored_update_time() {
        let store = SqliteStore::open_in_memory().unwrap();
        let profile = custom("Timed");
        let created = store.save_effect_profile(&profile, None).unwrap();
        let stored_at = |store: &SqliteStore| -> i64 {
            store
                .connection()
                .query_row(
                    "SELECT updated_at FROM key_effect_profiles WHERE id = ?1",
                    [profile.id.as_str()],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(created.updated_at, Some(stored_at(&store)));
        let changed = store
            .save_effect_profile(&created.profile, Some(created.revision))
            .unwrap();
        assert_eq!(changed.updated_at, Some(stored_at(&store)));
        let listed = store.effect_profiles().unwrap();
        assert_eq!(listed[1].updated_at, changed.updated_at);
    }

    #[test]
    fn a_used_profile_is_not_deleted_and_lists_its_uses() {
        let store = SqliteStore::open_in_memory().unwrap();
        let used = custom("Used");
        store.save_effect_profile(&used, None).unwrap();
        let unused = custom("Unused");
        store.save_effect_profile(&unused, None).unwrap();

        let mut profile = Profile::new("Work");
        profile
            .actions
            .push(feedback_action("Start server", &used.id));
        store.save_profile(&profile).unwrap();

        let listed = store.effect_profiles().unwrap();
        let entry = |id: &EffectProfileId| listed.iter().find(|p| p.profile.id == *id).unwrap();
        assert_eq!(entry(&used.id).use_count, 1);
        assert_eq!(
            entry(&used.id).uses,
            [EffectProfileUse {
                kind: UseKind::Action,
                name: "Start server".into(),
                profile: None,
            }]
        );
        assert_eq!(entry(&unused.id).use_count, 0);

        let error = store.delete_effect_profile(&used.id).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the effect profile is used in 1 place(s); remove those uses first"
        );
        assert_eq!(code(error), "inUse");
        assert!(store.effect_profile(&used.id).unwrap().is_some());
        store.delete_effect_profile(&unused.id).unwrap();

        // Once the action no longer names it, it can go.
        profile.actions.clear();
        store.save_profile(&profile).unwrap();
        store.delete_effect_profile(&used.id).unwrap();
    }

    #[test]
    fn imports_add_new_profiles_and_keep_local_ones() {
        let store = SqliteStore::open_in_memory().unwrap();
        let local = custom("Build");
        store.save_effect_profile(&local, None).unwrap();
        let changed_elsewhere = EffectProfile {
            name: "Build, changed".into(),
            failed: None,
            ..local.clone()
        };
        let other = custom("build");
        let planned = store
            .plan_effect_profile_import(&[
                changed_elsewhere,
                EffectProfile::terminal_status(),
                other.clone(),
            ])
            .unwrap();
        // The name it is stored under, not the export's.
        assert_eq!(
            planned
                .added
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["build (2)"]
        );
        assert_eq!(planned.kept, ["Build, changed"]);
        let tx = store.write_transaction().unwrap();
        add_imported(&tx, &[planned.added[0].clone(), other.clone()]).unwrap();
        tx.commit().unwrap();
        assert_eq!(store.effect_profile(&local.id).unwrap().unwrap(), local);
        assert_eq!(
            store.effect_profile(&other.id).unwrap().unwrap().name,
            "build (2)"
        );
        // Two new ones with one name in one import get names of their own.
        let (a, b) = (custom("Deploy"), custom("deploy"));
        let planned = store.plan_effect_profile_import(&[a, b]).unwrap();
        assert_eq!(
            planned
                .added
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["Deploy", "deploy (2)"]
        );
        // An invalid one fails the import.
        let mut bad = custom("Bad");
        bad.running = Some(EffectSpec::pulse(RUNNING_YELLOW).with_color(FAILURE_RED));
        bad.failed = Some(EffectSpec::solid(FAILURE_RED));
        let tx = store.write_transaction().unwrap();
        assert!(add_imported(&tx, &[bad]).is_err());
    }

    /// An import whose new profiles do not fit is refused before anything
    /// is written, so no imported action names a profile that is missing.
    #[test]
    fn an_import_that_does_not_fit_is_refused_whole() {
        let store = SqliteStore::open_in_memory().unwrap();
        for n in 0..MAX_CUSTOM_PROFILES - 1 {
            store
                .save_effect_profile(&custom(&format!("P{n}")), None)
                .unwrap();
        }
        let (one, two) = (custom("One"), custom("Two"));
        // One fits.
        assert_eq!(
            store
                .plan_effect_profile_import(std::slice::from_ref(&one))
                .unwrap()
                .added
                .len(),
            1
        );
        let refused = store
            .plan_effect_profile_import(&[one.clone(), two.clone()])
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "the import adds 2 effect profile(s), but only 1 more can be kept (at most 100); \
             delete some first"
        );
        assert_eq!(code(refused), "limit");
        let tx = store.write_transaction().unwrap();
        assert_eq!(
            code(add_imported(&tx, &[one.clone(), two]).unwrap_err()),
            "limit"
        );
        drop(tx);
        assert_eq!(store.effect_profile(&one.id).unwrap(), None);
        // Profiles already here take no room.
        let local = store.effect_profiles().unwrap()[1].profile.clone();
        assert_eq!(
            store
                .plan_effect_profile_import(&[local.clone(), one])
                .unwrap()
                .kept,
            [local.name]
        );
    }

    /// A schema 21 store (0.21) upgrades to 22: the new table is added,
    /// empty, and nothing else changes; profiles can be saved afterwards.
    #[test]
    fn a_schema_21_store_upgrades_to_22() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .connection()
            .execute_batch(&format!("{UNDO_22} PRAGMA user_version = 21;"))
            .unwrap();
        let mut profile = Profile::new("Work");
        profile.actions.push(feedback_action(
            "Start",
            &EffectProfileId::terminal_status(),
        ));
        store.save_profile(&profile).unwrap();
        let before = store.load_profile(profile.id).unwrap().unwrap();
        store.migrate().unwrap();
        assert_eq!(store.schema_version().unwrap(), 22);
        assert_eq!(SqliteStore::supported_schema_version(), 22);
        assert_eq!(store.load_profile(profile.id).unwrap().unwrap(), before);
        let rows: i64 = store
            .connection()
            .query_row("SELECT COUNT(*) FROM key_effect_profiles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
        // The built-in profile is used by the action; it is never stored.
        let listed = store.effect_profiles().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].use_count, 1);
        store.save_effect_profile(&custom("Build"), None).unwrap();
        // Migrating again changes nothing.
        store.migrate().unwrap();
        assert_eq!(store.effect_profiles().unwrap().len(), 2);
    }

    #[test]
    fn unique_names_keep_the_length_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        let long = "x".repeat(MAX_PROFILE_NAME);
        store.save_effect_profile(&custom(&long), None).unwrap();
        let name = unique_name(
            store.connection(),
            &long,
            &EffectProfileId::new_custom(),
            &[],
        )
        .unwrap();
        assert_eq!(name.chars().count(), MAX_PROFILE_NAME);
        assert!(name.ends_with(" (2)"));
    }
}
