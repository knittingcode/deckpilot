//! Schema migration 19: project variables (`docs/variables.md`, "Project
//! variables"; `deckpilot_core::variables::project_variables`).
//!
//! Additive: two new tables and one row. `project_variables` holds the
//! definitions, database-wide (decision OD-4); `project_variable_values`
//! the overrides of each project, deleted with their project, their
//! profile or their definition. The migration stores the built-in
//! `environment` definition (decision OD-1: a string, default `""`); no
//! existing row is read or rewritten.
//!
//! Loading a profile fills each project's overrides into
//! `Project::variables`; saving it writes them (an override of a key that
//! is no longer defined is dropped). Definitions are never read or written
//! with a profile: [`SqliteStore::project_variable_definitions`] reads
//! them (the agent puts them into the profile it runs,
//! `Profile::project_variables`) and only
//! [`SqliteStore::save_project_variable_definitions`] changes them.
//!
//! **Rollback.** An older DeckPilot (schema 18) refuses a database of
//! schema 19 (`UnsupportedSchema`); restoring the backup taken before the
//! upgrade drops every project variable.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};

use deckpilot_core::variables::VariableValue;
use deckpilot_core::variables::project_variables::{
    ProjectVariableDefinition, ProjectVariableKey, replace_definitions,
};
use deckpilot_core::{ProfileId, Project};

use crate::sqlite::{SqliteStore, encode, now};
use crate::{Result, StorageError};

pub(crate) const SCHEMA: &str = r"
    CREATE TABLE project_variables (
        key           TEXT PRIMARY KEY NOT NULL,
        label         TEXT NOT NULL,
        description   TEXT NOT NULL DEFAULT '',
        value_type    TEXT NOT NULL,
        default_value TEXT,
        required      INTEGER NOT NULL DEFAULT 0 CHECK (required IN (0, 1)),
        validation    TEXT NOT NULL DEFAULT '{}',
        builtin       INTEGER NOT NULL DEFAULT 0 CHECK (builtin IN (0, 1)),
        position      INTEGER NOT NULL CHECK (position >= 0),
        format        INTEGER NOT NULL DEFAULT 1,
        created_at    INTEGER NOT NULL,
        updated_at    INTEGER NOT NULL
    );
    CREATE TABLE project_variable_values (
        key        TEXT NOT NULL REFERENCES project_variables (key) ON DELETE CASCADE,
        profile_id TEXT NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
        project_id TEXT NOT NULL,
        value      TEXT NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (profile_id, project_id, key),
        FOREIGN KEY (profile_id, project_id) REFERENCES projects (profile_id, id) ON DELETE CASCADE
    );
    CREATE INDEX project_variable_values_key ON project_variable_values (key);
";

/// The format of a stored definition; a newer one is not read.
const FORMAT: i64 = 1;

/// Stores the built-in `environment` definition (migration 19).
pub(crate) fn migrate(connection: &Connection) -> Result<()> {
    insert(connection, &ProjectVariableDefinition::environment(), 0)
}

fn insert(
    connection: &Connection,
    definition: &ProjectVariableDefinition,
    position: usize,
) -> Result<()> {
    let now = now();
    connection.execute(
        "INSERT INTO project_variables (key, label, description, value_type, default_value,
                                        required, validation, builtin, position, format,
                                        created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
         ON CONFLICT (key) DO UPDATE SET
            label = excluded.label,
            description = excluded.description,
            value_type = excluded.value_type,
            default_value = excluded.default_value,
            required = excluded.required,
            validation = excluded.validation,
            builtin = excluded.builtin,
            position = excluded.position,
            format = excluded.format,
            updated_at = excluded.updated_at",
        params![
            definition.key.as_str(),
            definition.label,
            definition.description,
            encode(&definition.value_type)?,
            definition.default.as_ref().map(encode).transpose()?,
            definition.required,
            encode(&definition.validation)?,
            definition.builtin,
            i64::try_from(position).unwrap_or(i64::MAX),
            FORMAT,
            now,
        ],
    )?;
    Ok(())
}

/// Whether the tables of migration 19 exist (earlier migrations load and
/// save profiles before them).
pub(crate) fn exists(connection: &Connection) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'project_variables')",
        [],
        |row| row.get(0),
    )?)
}

/// Every definition, in order. Empty before migration 19.
pub(crate) fn definitions(connection: &Connection) -> Result<Vec<ProjectVariableDefinition>> {
    if !exists(connection)? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare(
        "SELECT key, label, description, value_type, default_value, required, validation,
                builtin, format
         FROM project_variables ORDER BY position, key",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, bool>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, bool>(7)?,
            row.get::<_, i64>(8)?,
        ))
    })?;
    let mut definitions = Vec::new();
    for row in rows {
        let (key, label, description, value_type, default, required, validation, builtin, format) =
            row?;
        if format > FORMAT {
            // Written by a newer DeckPilot (in the same schema): left out,
            // never rewritten.
            continue;
        }
        definitions.push(ProjectVariableDefinition {
            key: ProjectVariableKey::new(key)
                .map_err(|e| StorageError::Document(serde::de::Error::custom(e.to_string())))?,
            label,
            description,
            value_type: serde_json::from_str(&value_type)?,
            default: default.as_deref().map(serde_json::from_str).transpose()?,
            required,
            validation: serde_json::from_str(&validation)?,
            builtin,
        });
    }
    Ok(definitions)
}

/// Adds the `definitions` whose key is not defined yet, after the
/// existing ones, while there is room (an import). Built-in definitions and
/// definitions that are not valid are never added.
pub(crate) fn add_missing(
    connection: &Connection,
    definitions: &[ProjectVariableDefinition],
) -> Result<()> {
    if definitions.is_empty() || !exists(connection)? {
        return Ok(());
    }
    let mut current = self::definitions(connection)?;
    for definition in definitions {
        if definition.builtin
            || definition.check().is_err()
            || current.iter().any(|d| d.key == definition.key)
            || current.len() >= deckpilot_core::variables::project_variables::MAX_PROJECT_VARIABLES
        {
            continue;
        }
        insert(connection, definition, current.len())?;
        current.push(definition.clone());
    }
    Ok(())
}

/// The overrides of every project of `profile`, by project id.
pub(crate) fn values_of(
    connection: &Connection,
    profile: ProfileId,
) -> Result<BTreeMap<String, BTreeMap<ProjectVariableKey, VariableValue>>> {
    let mut values: BTreeMap<String, BTreeMap<ProjectVariableKey, VariableValue>> = BTreeMap::new();
    if !exists(connection)? {
        return Ok(values);
    }
    let mut statement = connection.prepare(
        "SELECT project_id, key, value FROM project_variable_values WHERE profile_id = ?1",
    )?;
    let rows = statement.query_map([profile.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (project, key, value) = row?;
        let key = ProjectVariableKey::new(key)
            .map_err(|e| StorageError::Document(serde::de::Error::custom(e.to_string())))?;
        values
            .entry(project)
            .or_default()
            .insert(key, serde_json::from_str(&value)?);
    }
    Ok(values)
}

/// Writes the overrides of every project of `profile`: exactly their
/// `variables`, those of keys that are still defined. (A removed project
/// took its own with it.)
pub(crate) fn save_values(
    connection: &Connection,
    profile: &deckpilot_core::Profile,
) -> Result<()> {
    if !exists(connection)? {
        return Ok(());
    }
    for project in &profile.projects {
        save_project_values(connection, profile.id, project)?;
    }
    Ok(())
}

fn save_project_values(
    connection: &Connection,
    profile: ProfileId,
    project: &Project,
) -> Result<()> {
    let (profile, id) = (profile.to_string(), project.id.to_string());
    connection.execute(
        "DELETE FROM project_variable_values WHERE profile_id = ?1 AND project_id = ?2",
        params![profile, id],
    )?;
    let now = now();
    for (key, value) in &project.variables {
        connection.execute(
            "INSERT INTO project_variable_values (key, profile_id, project_id, value, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE EXISTS (SELECT 1 FROM project_variables WHERE key = ?1)",
            params![key.as_str(), profile, id, encode(value)?, now],
        )?;
    }
    Ok(())
}

impl SqliteStore {
    /// The profile `id` as a run uses it: with the project variables'
    /// definitions (`Profile::project_variables`), which a plain
    /// `load_profile` leaves out.
    pub fn load_profile_with_project_variables(
        &self,
        id: ProfileId,
    ) -> Result<Option<deckpilot_core::Profile>> {
        let Some(mut profile) = crate::ConfigStore::load_profile(self, id)? else {
            return Ok(None);
        };
        profile.project_variables = self.project_variable_definitions()?;
        Ok(Some(profile))
    }

    /// The project variables' definitions, in order (with the built-in
    /// `environment`).
    pub fn project_variable_definitions(&self) -> Result<Vec<ProjectVariableDefinition>> {
        definitions(self.connection())
    }

    /// Replaces every definition with `next`, in its order
    /// ([`replace_definitions`]: checked, the built-in one kept with its
    /// key and type). A definition left out is deleted with every
    /// project's override of it. Returns the definitions as stored.
    pub fn save_project_variable_definitions(
        &self,
        next: Vec<ProjectVariableDefinition>,
    ) -> Result<Vec<ProjectVariableDefinition>> {
        let tx = self.write_transaction()?;
        let current = definitions(&tx)?;
        let next = replace_definitions(&current, next)
            .map_err(|error| StorageError::ProjectVariable(Box::new(error)))?;
        for definition in &current {
            if !next.iter().any(|d| d.key == definition.key) {
                tx.execute(
                    "DELETE FROM project_variables WHERE key = ?1",
                    [definition.key.as_str()],
                )?;
            }
        }
        for (position, definition) in next.iter().enumerate() {
            insert(&tx, definition, position)?;
        }
        tx.commit()?;
        self.project_variable_definitions()
    }

    /// The stored override of `key` for one project, if any.
    pub fn project_variable_value(
        &self,
        profile: ProfileId,
        project: deckpilot_core::ProjectId,
        key: &ProjectVariableKey,
    ) -> Result<Option<VariableValue>> {
        if !exists(self.connection())? {
            return Ok(None);
        }
        self.connection()
            .query_row(
                "SELECT value FROM project_variable_values
                 WHERE profile_id = ?1 AND project_id = ?2 AND key = ?3",
                params![profile.to_string(), project.to_string(), key.as_str()],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|value| serde_json::from_str(&value).map_err(StorageError::from))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_core::ide::{IdeKind, IdeSettings};
    use deckpilot_core::variables::project_variables::{
        EffectiveState, ProjectVariableError, ProjectVariableType, effective,
    };
    use deckpilot_core::{
        CredentialId, Profile, ProjectKey, Repository, RepositoryKey, RepositoryRemote, ResourceKey,
    };

    use super::*;
    use crate::ConfigStore;

    fn key(text: &str) -> ProjectVariableKey {
        ProjectVariableKey::new(text).unwrap()
    }

    fn argv(items: &[&str]) -> VariableValue {
        VariableValue::Argv(items.iter().map(|i| (*i).to_owned()).collect())
    }

    fn command() -> ProjectVariableDefinition {
        ProjectVariableDefinition {
            label: "Command".into(),
            default: Some(argv(&["bonprix", "status"])),
            required: true,
            ..ProjectVariableDefinition::new(key("command"), ProjectVariableType::Argv)
        }
    }

    /// The owner's scenario (fixture only): PLG, FRG and Shared, each with
    /// a repository, an IDE and a remote.
    fn scenario() -> Profile {
        let mut profile = Profile::new("Work");
        for (code, ide) in [
            ("PLG", IdeKind::PhpStorm),
            ("FRG", IdeKind::VsCode),
            ("Shared", IdeKind::System),
        ] {
            let mut project = Project::new(ProjectKey::new(code).unwrap(), code);
            let mut www = Repository::new(
                RepositoryKey::new("www").unwrap(),
                "WWW",
                ResourceKey::new(format!("{}.www", code.to_lowercase())).unwrap(),
            );
            www.remotes = vec![RepositoryRemote::manual(
                "origin",
                format!("git@git.example.com:{}/www.git", code.to_lowercase()),
                true,
            )];
            project.repositories = vec![www];
            project.default_ide = Some(IdeSettings::new(ide));
            profile.projects.push(project);
        }
        profile
    }

    fn effective_of(
        store: &SqliteStore,
        profile: &Profile,
        project: usize,
    ) -> Option<VariableValue> {
        let loaded = store.load_profile(profile.id).unwrap().unwrap();
        let definitions = store.project_variable_definitions().unwrap();
        let command = definitions
            .iter()
            .find(|d| d.key.as_str() == "command")
            .unwrap();
        effective(command, &loaded.projects[project].variables).effective
    }

    /// Criterion 1 (storage half): definitions with every field round-trip,
    /// in order, with the built-in `environment` first.
    #[test]
    fn project_variables_roundtrip() {
        let store = SqliteStore::open_in_memory().unwrap();
        let builtin = store.project_variable_definitions().unwrap();
        assert_eq!(builtin, [ProjectVariableDefinition::environment()]);

        let mut token =
            ProjectVariableDefinition::new(key("token"), ProjectVariableType::SecretRef);
        token.description = "Deploy credential".into();
        token.default = Some(VariableValue::SecretRef(
            CredentialId::new("deploy.token").unwrap(),
        ));
        let mut suffix = ProjectVariableDefinition::new(key("suffix"), ProjectVariableType::String);
        suffix.validation.max_length = Some(16);
        suffix.validation.pattern = Some("^[a-z-]*$".into());
        let mut port = ProjectVariableDefinition::new(key("port"), ProjectVariableType::Integer);
        port.validation.min = Some(1);
        port.validation.max = Some(65535);
        let flag = ProjectVariableDefinition::new(key("verbose"), ProjectVariableType::Boolean);
        let next = vec![
            ProjectVariableDefinition::environment(),
            command(),
            token,
            suffix,
            port,
            flag,
        ];
        let saved = store
            .save_project_variable_definitions(next.clone())
            .unwrap();
        assert_eq!(saved, next);
        assert_eq!(store.project_variable_definitions().unwrap(), next);

        // Refused as a whole: nothing changes.
        let error = store
            .save_project_variable_definitions(vec![command()])
            .unwrap_err();
        let StorageError::ProjectVariable(error) = error else {
            panic!("{error}");
        };
        assert_eq!(*error, ProjectVariableError::Builtin("environment".into()));
        assert_eq!(store.project_variable_definitions().unwrap(), next);
    }

    /// Criteria 3–6: an override is a row; FRG and PLG override, Shared
    /// inherits; a default change reaches Shared only; removing FRG's
    /// override restores the default; an explicit empty string is kept.
    #[test]
    fn override_presence_is_the_switch_and_clearing_restores_the_default() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mut suffix = ProjectVariableDefinition::new(key("suffix"), ProjectVariableType::String);
        suffix.default = Some(VariableValue::String("--all".into()));
        store
            .save_project_variable_definitions(vec![
                ProjectVariableDefinition::environment(),
                command(),
                suffix,
            ])
            .unwrap();
        let mut profile = scenario();
        profile.projects[0]
            .variables
            .insert(key("command"), argv(&["bonprix", "start", "--plg"]));
        profile.projects[1]
            .variables
            .insert(key("command"), argv(&["bonprix", "start", "--frg"]));
        profile.projects[1]
            .variables
            .insert(key("suffix"), VariableValue::String(String::new()));
        store.save_profile(&profile).unwrap();

        assert_eq!(
            effective_of(&store, &profile, 0),
            Some(argv(&["bonprix", "start", "--plg"]))
        );
        assert_eq!(
            effective_of(&store, &profile, 1),
            Some(argv(&["bonprix", "start", "--frg"]))
        );
        assert_eq!(
            effective_of(&store, &profile, 2),
            Some(argv(&["bonprix", "status"]))
        );
        let loaded = store.load_profile(profile.id).unwrap().unwrap();
        assert_eq!(
            loaded.projects[1].variables[&key("suffix")],
            VariableValue::String(String::new()),
            "an explicit empty string is a value"
        );
        assert_eq!(
            store
                .project_variable_value(profile.id, profile.projects[2].id, &key("command"))
                .unwrap(),
            None
        );

        // The default changes: only Shared follows.
        let mut definitions = store.project_variable_definitions().unwrap();
        definitions[1].default = Some(argv(&["bonprix", "status", "--verbose"]));
        store
            .save_project_variable_definitions(definitions)
            .unwrap();
        assert_eq!(
            effective_of(&store, &profile, 0),
            Some(argv(&["bonprix", "start", "--plg"]))
        );
        assert_eq!(
            effective_of(&store, &profile, 1),
            Some(argv(&["bonprix", "start", "--frg"]))
        );
        assert_eq!(
            effective_of(&store, &profile, 2),
            Some(argv(&["bonprix", "status", "--verbose"]))
        );

        // FRG's override removed: the default again.
        let mut edited = store.load_profile(profile.id).unwrap().unwrap();
        edited.projects[1].variables.remove(&key("command"));
        store.save_profile(&edited).unwrap();
        assert_eq!(
            effective_of(&store, &profile, 1),
            Some(argv(&["bonprix", "status", "--verbose"]))
        );
        let loaded = store.load_profile(profile.id).unwrap().unwrap();
        let state = |p: usize| {
            let definitions = store.project_variable_definitions().unwrap();
            effective(&definitions[1], &loaded.projects[p].variables).state
        };
        assert_eq!(state(0), EffectiveState::Overridden);
        assert_eq!(state(1), EffectiveState::Inherited);
    }

    #[test]
    fn values_go_with_their_definition_project_and_profile() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .save_project_variable_definitions(vec![
                ProjectVariableDefinition::environment(),
                command(),
            ])
            .unwrap();
        let mut profile = scenario();
        for project in &mut profile.projects {
            project.variables.insert(key("command"), argv(&["bonprix"]));
            project
                .variables
                .insert(key("environment"), VariableValue::String("dev".into()));
            // Not defined: dropped on save.
            project
                .variables
                .insert(key("undefined"), VariableValue::Boolean(true));
        }
        store.save_profile(&profile).unwrap();
        let count = |store: &SqliteStore| -> i64 {
            store
                .connection()
                .query_row("SELECT COUNT(*) FROM project_variable_values", [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        assert_eq!(count(&store), 6);
        let loaded = store.load_profile(profile.id).unwrap().unwrap();
        assert!(!loaded.projects[0].variables.contains_key(&key("undefined")));

        // A removed definition takes its overrides with it.
        store
            .save_project_variable_definitions(vec![ProjectVariableDefinition::environment()])
            .unwrap();
        assert_eq!(count(&store), 3);
        // A removed project too.
        let mut fewer = store.load_profile(profile.id).unwrap().unwrap();
        fewer.projects.remove(0);
        store.save_profile(&fewer).unwrap();
        assert_eq!(count(&store), 2);
        // And a deleted profile.
        store.delete_profile(profile.id).unwrap();
        assert_eq!(count(&store), 0);
    }

    /// Criterion 12: a schema 18 store with the Projects data (projects,
    /// repositories, remotes, IDEs) upgrades to 19 with all of it kept, and
    /// only the built-in definition added.
    #[test]
    fn existing_projects_data_survives_the_upgrade_to_19() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .connection()
            .execute_batch(&format!(
                "{}DROP TABLE workflow_revisions; DROP TABLE workflow_trigger_events; \
                 ALTER TABLE workflow_waiting_runs DROP COLUMN revision; \
                 ALTER TABLE workflow_waiting_runs DROP COLUMN phase; \
                 ALTER TABLE workflow_waiting_runs DROP COLUMN event_source; \
                 DROP TABLE project_variable_values; DROP TABLE project_variables; \
                 PRAGMA user_version = 18;",
                crate::work_sessions::UNDO_21
            ))
            .unwrap();
        let profile = scenario();
        store.save_profile(&profile).unwrap();
        let before = store.load_profile(profile.id).unwrap().unwrap();
        store.migrate().unwrap();
        assert_eq!(
            store.schema_version().unwrap(),
            SqliteStore::supported_schema_version()
        );
        let after = store.load_profile(profile.id).unwrap().unwrap();
        assert_eq!(after, before);
        assert_eq!(after.projects, profile.projects);
        assert_eq!(
            store.project_variable_definitions().unwrap(),
            [ProjectVariableDefinition::environment()]
        );
    }
}
