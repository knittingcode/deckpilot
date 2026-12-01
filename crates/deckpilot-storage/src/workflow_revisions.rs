//! Schema migration 20: decision workflows (`docs/workflow-graphs.md`).
//!
//! - **`workflow_revisions`**: every published version of a workflow, and
//!   at most one draft (decision 1). Saving a profile whose workflow
//!   changed publishes the next revision; published rows never change (a
//!   trigger refuses an update), restoring an older revision publishes a
//!   copy of it. The profile document keeps the published head, as before:
//!   nothing that reads profiles changes. The draft has revision 0 and is
//!   never run but by a test run. Kept: the newest [`KEPT_REVISIONS`] of a
//!   workflow, its head and every revision a stored run uses.
//! - **`workflow_waiting_runs`** gains `revision`, `phase` and
//!   `event_source` (`waiting_runs.rs`).
//! - **`workflow_trigger_events`**: occurrences of events that already
//!   started a workflow (`trigger_events.rs`, decision 6).
//!
//! The migration publishes revision 1 of every workflow of every profile,
//! the definition the profile holds. Rows are runtime and history data of
//! this computer: never exported, deleted with their profile.
//!
//! **Rollback.** An older DeckPilot (schema 19) refuses a database of
//! schema 20 (`UnsupportedSchema`); restoring the backup taken before the
//! upgrade drops revisions, drafts and remembered event occurrences.

use rusqlite::{Connection, OptionalExtension, params};

use deckpilot_core::graph::interactive::definition_version;
use deckpilot_core::{Profile, ProfileId, Workflow, WorkflowId};

use crate::Result;
use crate::sqlite::SqliteStore;

pub(crate) const SCHEMA: &str = r"
    CREATE TABLE workflow_revisions (
        profile_id         TEXT NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
        workflow_id        TEXT NOT NULL,
        revision           INTEGER NOT NULL CHECK (revision >= 0),
        state              TEXT NOT NULL CHECK (state IN ('published', 'draft')),
        definition         TEXT NOT NULL,
        definition_version TEXT NOT NULL,
        created_at         INTEGER NOT NULL,
        published_at       INTEGER,
        note               TEXT,
        PRIMARY KEY (profile_id, workflow_id, revision),
        CHECK ((state = 'draft') = (revision = 0))
    );
    CREATE TRIGGER workflow_revisions_immutable
        BEFORE UPDATE ON workflow_revisions WHEN OLD.state = 'published'
        BEGIN SELECT RAISE(ABORT, 'a published workflow revision never changes'); END;
    ALTER TABLE workflow_waiting_runs ADD COLUMN revision INTEGER;
    ALTER TABLE workflow_waiting_runs ADD COLUMN phase TEXT NOT NULL DEFAULT 'paused'
        CHECK (phase IN ('paused', 'running'));
    ALTER TABLE workflow_waiting_runs ADD COLUMN event_source TEXT;
    CREATE TABLE workflow_trigger_events (
        scope         TEXT NOT NULL,
        occurrence_id TEXT NOT NULL,
        seen_at       INTEGER NOT NULL,
        PRIMARY KEY (scope, occurrence_id)
    );
    CREATE INDEX workflow_trigger_events_seen ON workflow_trigger_events (seen_at);
";

/// Published revisions kept per workflow, besides its head and those a
/// stored run uses.
pub const KEPT_REVISIONS: usize = 50;

/// The revision number of a workflow's draft.
pub const DRAFT: u32 = 0;

/// One revision of a workflow (or its draft, [`DRAFT`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRevision {
    pub workflow: WorkflowId,
    pub revision: u32,
    pub published: bool,
    pub definition: Workflow,
    /// [`revision_version`] of `definition`.
    pub definition_version: String,
    /// Milliseconds since the Unix epoch.
    pub created_at: u64,
    pub published_at: Option<u64>,
    pub note: Option<String>,
}

/// The version of a workflow as a revision: [`definition_version`] of it
/// enabled, so enabling or disabling it never publishes a revision.
pub fn revision_version(workflow: &Workflow) -> String {
    let mut normalized = workflow.clone();
    normalized.enabled = true;
    definition_version(&normalized)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

fn exists(connection: &Connection) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'workflow_revisions')",
        [],
        |row| row.get(0),
    )?)
}

/// Migration 20: revision 1 of every workflow of every profile.
pub(crate) fn migrate(connection: &Connection) -> Result<()> {
    let ids: Vec<String> = connection
        .prepare("SELECT id FROM profiles ORDER BY id")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        let Ok(id) = id.parse::<ProfileId>() else {
            continue;
        };
        if let Some(profile) = crate::sqlite::load_profile_in(connection, id)? {
            record_profile(connection, &profile, None)?;
        }
    }
    Ok(())
}

/// After `profile` was written: publishes the next revision of each of its
/// workflows that changed since its newest revision (the first one of a
/// new workflow), with `note`. Nothing before migration 20.
pub(crate) fn record_profile(
    connection: &Connection,
    profile: &Profile,
    note: Option<&str>,
) -> Result<()> {
    if !exists(connection)? {
        return Ok(());
    }
    for workflow in &profile.workflows {
        record(connection, profile.id, workflow, note)?;
    }
    forget_deleted(connection, profile)
}

/// Drops the published revisions of workflows the profile no longer has,
/// unless a stored run uses them or the workflow has a draft (an imported
/// workflow not published yet).
fn forget_deleted(connection: &Connection, profile: &Profile) -> Result<()> {
    let stored: Vec<String> = connection
        .prepare(
            "SELECT DISTINCT workflow_id FROM workflow_revisions
             WHERE profile_id = ?1 AND state = 'published'",
        )?
        .query_map([profile.id.to_string()], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for workflow in stored {
        if profile
            .workflows
            .iter()
            .any(|w| w.id.to_string() == workflow)
        {
            continue;
        }
        connection.execute(
            "DELETE FROM workflow_revisions
             WHERE profile_id = ?1 AND workflow_id = ?2 AND state = 'published'
               AND NOT EXISTS (SELECT 1 FROM workflow_revisions d
                               WHERE d.profile_id = ?1 AND d.workflow_id = ?2
                                 AND d.state = 'draft')
               AND revision NOT IN (
                   SELECT revision FROM workflow_waiting_runs
                   WHERE profile_id = ?1 AND workflow_id = ?2 AND revision IS NOT NULL)",
            params![profile.id.to_string(), workflow],
        )?;
    }
    Ok(())
}

/// Publishes `workflow` as the next revision unless the newest published
/// one is the same. Returns the head's number.
fn record(
    connection: &Connection,
    profile: ProfileId,
    workflow: &Workflow,
    note: Option<&str>,
) -> Result<u32> {
    let version = revision_version(workflow);
    let newest: Option<(u32, String)> = connection
        .query_row(
            "SELECT revision, definition_version FROM workflow_revisions
             WHERE profile_id = ?1 AND workflow_id = ?2 AND state = 'published'
             ORDER BY revision DESC LIMIT 1",
            params![profile.to_string(), workflow.id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((revision, newest)) = &newest
        && *newest == version
    {
        return Ok(*revision);
    }
    let next = newest.map_or(1, |(revision, _)| revision + 1);
    let mut stored = workflow.clone();
    stored.enabled = true;
    let now = now_ms();
    connection.execute(
        "INSERT INTO workflow_revisions (profile_id, workflow_id, revision, state, definition,
                                         definition_version, created_at, published_at, note)
         VALUES (?1, ?2, ?3, 'published', ?4, ?5, ?6, ?6, ?7)",
        params![
            profile.to_string(),
            workflow.id.to_string(),
            next,
            serde_json::to_string(&stored)?,
            version,
            now,
            note,
        ],
    )?;
    prune(connection, profile, workflow.id)?;
    Ok(next)
}

/// Drops published revisions beyond the newest [`KEPT_REVISIONS`] that no
/// stored run uses.
fn prune(connection: &Connection, profile: ProfileId, workflow: WorkflowId) -> Result<()> {
    // The trigger guards updates only: deleting an old revision is allowed.
    connection.execute(
        "DELETE FROM workflow_revisions
         WHERE profile_id = ?1 AND workflow_id = ?2 AND state = 'published'
           AND revision NOT IN (
               SELECT revision FROM workflow_revisions
               WHERE profile_id = ?1 AND workflow_id = ?2 AND state = 'published'
               ORDER BY revision DESC LIMIT ?3)
           AND revision NOT IN (
               SELECT revision FROM workflow_waiting_runs
               WHERE profile_id = ?1 AND workflow_id = ?2 AND revision IS NOT NULL)",
        params![
            profile.to_string(),
            workflow.to_string(),
            i64::try_from(KEPT_REVISIONS).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(())
}

type Row = (
    u32,
    String,
    String,
    String,
    i64,
    Option<i64>,
    Option<String>,
);

fn read(workflow: WorkflowId, row: Row) -> Option<StoredRevision> {
    let (revision, state, definition, version, created, published, note) = row;
    Some(StoredRevision {
        workflow,
        revision,
        published: state == "published",
        definition: serde_json::from_str(&definition).ok()?,
        definition_version: version,
        created_at: u64::try_from(created).unwrap_or(0),
        published_at: published.and_then(|p| u64::try_from(p).ok()),
        note,
    })
}

const COLUMNS: &str =
    "revision, state, definition, definition_version, created_at, published_at, note";

fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
    ))
}

impl SqliteStore {
    /// The revisions of `workflow`, the draft first, then newest first.
    pub fn workflow_revisions(
        &self,
        profile: ProfileId,
        workflow: WorkflowId,
    ) -> Result<Vec<StoredRevision>> {
        let mut statement = self.connection().prepare(&format!(
            "SELECT {COLUMNS} FROM workflow_revisions WHERE profile_id = ?1 AND workflow_id = ?2
             ORDER BY state = 'published', revision DESC"
        ))?;
        let rows = statement.query_map(params![profile.to_string(), workflow.to_string()], row)?;
        let mut revisions = Vec::new();
        for found in rows {
            if let Some(revision) = read(workflow, found?) {
                revisions.push(revision);
            }
        }
        Ok(revisions)
    }

    /// One revision of `workflow` ([`DRAFT`]: its draft).
    pub fn workflow_revision(
        &self,
        profile: ProfileId,
        workflow: WorkflowId,
        revision: u32,
    ) -> Result<Option<StoredRevision>> {
        let found = self
            .connection()
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM workflow_revisions
                     WHERE profile_id = ?1 AND workflow_id = ?2 AND revision = ?3"
                ),
                params![profile.to_string(), workflow.to_string(), revision],
                row,
            )
            .optional()?;
        Ok(found.and_then(|found| read(workflow, found)))
    }

    /// The newest published revision of `workflow` (the one new runs
    /// start on), if it has one.
    pub fn head_revision(&self, profile: ProfileId, workflow: WorkflowId) -> Result<Option<u32>> {
        Ok(self
            .connection()
            .query_row(
                "SELECT max(revision) FROM workflow_revisions
                 WHERE profile_id = ?1 AND workflow_id = ?2 AND state = 'published'",
                params![profile.to_string(), workflow.to_string()],
                |row| row.get::<_, Option<u32>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Keeps `workflow` as the draft of its workflow, replacing an earlier
    /// draft. The profile and its published workflow do not change.
    pub fn save_workflow_draft(
        &self,
        profile: ProfileId,
        workflow: &Workflow,
        note: Option<&str>,
    ) -> Result<StoredRevision> {
        let now = now_ms();
        self.connection().execute(
            "INSERT INTO workflow_revisions (profile_id, workflow_id, revision, state, definition,
                                             definition_version, created_at, note)
             VALUES (?1, ?2, 0, 'draft', ?3, ?4, ?5, ?6)
             ON CONFLICT (profile_id, workflow_id, revision) DO UPDATE SET
                 definition = excluded.definition,
                 definition_version = excluded.definition_version,
                 created_at = excluded.created_at, note = excluded.note",
            params![
                profile.to_string(),
                workflow.id.to_string(),
                serde_json::to_string(workflow)?,
                revision_version(workflow),
                now,
                note,
            ],
        )?;
        self.workflow_revision(profile, workflow.id, DRAFT)?
            .ok_or(crate::StorageError::UnknownProfile)
    }

    /// Drops the draft of `workflow`; `false` when it had none.
    pub fn discard_workflow_draft(&self, profile: ProfileId, workflow: WorkflowId) -> Result<bool> {
        Ok(self.connection().execute(
            "DELETE FROM workflow_revisions
             WHERE profile_id = ?1 AND workflow_id = ?2 AND state = 'draft'",
            params![profile.to_string(), workflow.to_string()],
        )? > 0)
    }

    /// Publishes `definition` as the next revision of its workflow in
    /// `profile`: the profile's workflow becomes it (keeping whether it is
    /// enabled; a workflow it does not have yet is added), and a draft is
    /// dropped when `drop_draft`. Returns the new
    /// head's number. Used to publish a draft and to restore an older
    /// revision (a copy, never a rewrite).
    pub fn publish_workflow_revision(
        &self,
        profile: ProfileId,
        definition: &Workflow,
        note: Option<&str>,
        drop_draft: bool,
    ) -> Result<u32> {
        let tx = self.write_transaction()?;
        let mut document = crate::sqlite::load_profile_in(&tx, profile)?
            .ok_or(crate::StorageError::UnknownProfile)?;
        // A draft of a workflow the profile does not have yet (an import)
        // adds it.
        let index = if let Some(index) = document
            .workflows
            .iter()
            .position(|w| w.id == definition.id)
        {
            index
        } else {
            document.workflows.push(definition.clone());
            document.workflows.len() - 1
        };
        let slot = &mut document.workflows[index];
        let enabled = slot.enabled;
        *slot = definition.clone();
        slot.enabled = enabled;
        let published = slot.clone();
        let head = record(&tx, profile, &published, note)?;
        crate::sqlite::write_profile_at(&tx, &document, crate::sqlite::now())?;
        if drop_draft {
            tx.execute(
                "DELETE FROM workflow_revisions
                 WHERE profile_id = ?1 AND workflow_id = ?2 AND state = 'draft'",
                params![profile.to_string(), definition.id.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(head)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConfigStore;

    fn profile() -> (Profile, Workflow) {
        let mut profile = Profile::new("Work");
        let workflow = Workflow::new("After Meeting");
        profile.workflows.push(workflow.clone());
        (profile, workflow)
    }

    #[test]
    fn saving_a_changed_workflow_publishes_the_next_revision() {
        let store = SqliteStore::open_in_memory().unwrap();
        let (mut profile, workflow) = profile();
        store.save_profile(&profile).unwrap();
        assert_eq!(
            store.head_revision(profile.id, workflow.id).unwrap(),
            Some(1)
        );
        // The same definition again, or only disabled: no new revision.
        store.save_profile(&profile).unwrap();
        profile.workflows[0].enabled = false;
        store.save_profile(&profile).unwrap();
        assert_eq!(
            store.head_revision(profile.id, workflow.id).unwrap(),
            Some(1)
        );
        profile.workflows[0].description = "Lists my tasks".into();
        store.save_profile(&profile).unwrap();
        assert_eq!(
            store.head_revision(profile.id, workflow.id).unwrap(),
            Some(2)
        );
        let first = store
            .workflow_revision(profile.id, workflow.id, 1)
            .unwrap()
            .unwrap();
        assert!(first.published);
        assert_eq!(first.definition_version, revision_version(&workflow));
        // Published revisions never change.
        let refused = store.connection().execute(
            "UPDATE workflow_revisions SET note = 'x' WHERE revision = 1",
            [],
        );
        assert!(refused.is_err());
    }

    #[test]
    fn drafts_publish_restore_and_discard() {
        let store = SqliteStore::open_in_memory().unwrap();
        let (profile, workflow) = profile();
        store.save_profile(&profile).unwrap();
        let mut draft = workflow.clone();
        draft.description = "Planning".into();
        store
            .save_workflow_draft(profile.id, &draft, Some("adds Planning"))
            .unwrap();
        // The draft does not change the profile or the head.
        assert_eq!(
            store.head_revision(profile.id, workflow.id).unwrap(),
            Some(1)
        );
        assert_eq!(
            store.load_profile(profile.id).unwrap().unwrap().workflows[0].description,
            ""
        );
        let listed = store.workflow_revisions(profile.id, workflow.id).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|r| (r.revision, r.published))
                .collect::<Vec<_>>(),
            [(0, false), (1, true)]
        );
        let head = store
            .publish_workflow_revision(profile.id, &draft, Some("adds Planning"), true)
            .unwrap();
        assert_eq!(head, 2);
        assert_eq!(
            store.load_profile(profile.id).unwrap().unwrap().workflows[0].description,
            "Planning"
        );
        assert!(
            store
                .workflow_revision(profile.id, workflow.id, DRAFT)
                .unwrap()
                .is_none()
        );
        // Restoring revision 1 publishes a copy as revision 3.
        let first = store
            .workflow_revision(profile.id, workflow.id, 1)
            .unwrap()
            .unwrap();
        let head = store
            .publish_workflow_revision(profile.id, &first.definition, Some("restored 1"), false)
            .unwrap();
        assert_eq!(head, 3);
        let third = store
            .workflow_revision(profile.id, workflow.id, 3)
            .unwrap()
            .unwrap();
        assert_eq!(third.definition_version, first.definition_version);
        store.save_workflow_draft(profile.id, &draft, None).unwrap();
        assert!(
            store
                .discard_workflow_draft(profile.id, workflow.id)
                .unwrap()
        );
        assert!(
            !store
                .discard_workflow_draft(profile.id, workflow.id)
                .unwrap()
        );
    }

    #[test]
    fn revisions_of_a_deleted_workflow_are_dropped_and_a_new_draft_publishes() {
        let store = SqliteStore::open_in_memory().unwrap();
        let (mut profile, workflow) = profile();
        store.save_profile(&profile).unwrap();
        profile.workflows.clear();
        store.save_profile(&profile).unwrap();
        assert_eq!(
            store.workflow_revisions(profile.id, workflow.id).unwrap(),
            Vec::new()
        );
        // A draft of a workflow the profile does not have (an import):
        // kept, and publishing it adds the workflow, enabled as it was.
        let mut imported = Workflow::new("Imported");
        imported.enabled = false;
        store
            .save_workflow_draft(profile.id, &imported, None)
            .unwrap();
        store.save_profile(&profile).unwrap();
        assert_eq!(
            store
                .workflow_revisions(profile.id, imported.id)
                .unwrap()
                .len(),
            1
        );
        let head = store
            .publish_workflow_revision(profile.id, &imported, None, true)
            .unwrap();
        assert_eq!(head, 1);
        let loaded = store.load_profile(profile.id).unwrap().unwrap();
        assert!(!loaded.workflow(imported.id).unwrap().enabled);
    }

    /// Publishing or restoring never changes whether a workflow is
    /// enabled: that belongs to the workflow, not to a revision.
    #[test]
    fn publishing_keeps_a_disabled_workflow_disabled() {
        let store = SqliteStore::open_in_memory().unwrap();
        let (mut profile, workflow) = profile();
        profile.workflows[0].enabled = false;
        store.save_profile(&profile).unwrap();
        let mut draft = workflow.clone();
        draft.description = "v2".into();
        assert!(draft.enabled);
        store
            .publish_workflow_revision(profile.id, &draft, None, false)
            .unwrap();
        let first = store
            .workflow_revision(profile.id, workflow.id, 1)
            .unwrap()
            .unwrap();
        store
            .publish_workflow_revision(profile.id, &first.definition, None, false)
            .unwrap();
        let loaded = store.load_profile(profile.id).unwrap().unwrap();
        assert!(!loaded.workflows[0].enabled);
        assert_eq!(
            store.head_revision(profile.id, workflow.id).unwrap(),
            Some(3)
        );
    }

    #[test]
    fn old_revisions_are_pruned_unless_a_run_uses_them() {
        let store = SqliteStore::open_in_memory().unwrap();
        let (mut profile, workflow) = profile();
        for n in 0..(KEPT_REVISIONS + 5) {
            profile.workflows[0].description = format!("v{n}");
            store.save_profile(&profile).unwrap();
        }
        let revisions = store.workflow_revisions(profile.id, workflow.id).unwrap();
        assert_eq!(revisions.len(), KEPT_REVISIONS);
        assert_eq!(
            revisions[0].revision,
            u32::try_from(KEPT_REVISIONS + 5).unwrap()
        );
    }
}
