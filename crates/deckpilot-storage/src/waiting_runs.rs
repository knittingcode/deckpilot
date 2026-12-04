//! Schema migration 17: workflow runs paused at a question, checklist or
//! wait (`deckpilot_core::graph::interactive`).
//!
//! Additive: one new, empty table. A row is runtime state of the agent,
//! like the execution history: it is never exported, never synced and
//! deleted with its profile. It holds what the run needs to continue after
//! the agent or the computer restarted:
//!
//! - `definition`: the workflow as it was when the run started (its JSON)
//!   and `definition_version`, a SHA-256 of that JSON. A paused run keeps
//!   this version even when the workflow is edited or deleted meanwhile.
//! - `snapshot`: what the run resolved so far — node outputs, contexts,
//!   variables, reports — and the interactions it waits at, with the
//!   checklist ticks made so far. Answers live here, in the encrypted
//!   database, and nowhere else: history and events never carry them.
//! - `meta`: what started the run (its origin), for the actions after it.
//! - `due_at`: the earliest time a Wait it waits at is over.
//!
//! The row is written when the run pauses and on every tick, and deleted
//! when the run ends (finished, failed, cancelled) or its profile is
//! deleted.
//!
//! Schema 20 adds `revision` (the workflow revision the run started on),
//! `phase` (`paused`, or `running`: a checkpoint of a run that has not
//! paused yet, written before a node that acts starts — decision 11) and
//! `event_source` (the event a Wait for Event waits for).
//!
//! **Rollback.** An older DeckPilot (schema 16) refuses a database of
//! schema 17 (`UnsupportedSchema`), as for every migration; restoring the
//! backup taken before the upgrade drops paused runs. Execution records in
//! the `waiting` state are only written by this version; an older reader
//! skips records it cannot read.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use deckpilot_core::graph::RunSnapshot;
use deckpilot_core::{ExecutionId, ExecutionRecord, ExecutionState, ProfileId, Workflow};

use crate::Result;
use crate::sqlite::SqliteStore;

pub(crate) const SCHEMA: &str = r"
    CREATE TABLE workflow_waiting_runs (
        execution_id       TEXT PRIMARY KEY NOT NULL,
        profile_id         TEXT NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
        workflow_id        TEXT NOT NULL,
        definition_version TEXT NOT NULL,
        definition         TEXT NOT NULL,
        snapshot           TEXT NOT NULL,
        meta               TEXT NOT NULL,
        due_at             INTEGER,
        created_at         INTEGER NOT NULL,
        updated_at         INTEGER NOT NULL
    );
    CREATE INDEX workflow_waiting_runs_profile ON workflow_waiting_runs (profile_id, created_at);
";

/// What started a paused run, kept for the nodes after it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<deckpilot_core::RunOrigin>,
    /// What started the run and the control that did
    /// (`workflow.trigger.…`), as captured when it started; it continues
    /// with it after a restart. Absent in a row an older version wrote
    /// (the run continues with the kind its record says, without a key),
    /// and a value this version cannot read is treated as absent, never
    /// as a reason to lose the run. An older version ignores it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_trigger"
    )]
    pub trigger: Option<deckpilot_core::TriggerContext>,
}

fn lenient_trigger<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<deckpilot_core::TriggerContext>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// Whether a stored run waits for the user or was running (a checkpoint).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunPhase {
    /// It waits at interactive nodes.
    #[default]
    Paused,
    /// It was running when this was stored (schema 20): a checkpoint taken
    /// before a node that acts started, or after it finished.
    Running,
}

impl RunPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Paused => "paused",
            Self::Running => "running",
        }
    }
}

/// A run paused at interactive nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingRun {
    pub execution: ExecutionId,
    pub profile: ProfileId,
    /// The workflow as the run started it.
    pub definition: Workflow,
    /// [`deckpilot_core::graph::interactive::definition_version`] of
    /// `definition`.
    pub definition_version: String,
    pub snapshot: RunSnapshot,
    pub meta: WaitingMeta,
    /// When the first Wait it waits at is over (ms since the Unix epoch).
    pub due_at: Option<u64>,
    pub created_at: u64,
    pub updated_at: u64,
    /// The workflow revision the run started on (schema 20).
    pub revision: Option<u32>,
    pub phase: RunPhase,
    /// The event a Wait for Event of the run waits for (schema 20).
    pub event_source: Option<String>,
}

fn to_sql(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_sql(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

type Row = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<i64>,
    i64,
    i64,
    Option<i64>,
    String,
    Option<String>,
);

fn read(row: Row) -> Option<WaitingRun> {
    let (
        execution,
        profile,
        version,
        definition,
        snapshot,
        meta,
        due_at,
        created,
        updated,
        revision,
        phase,
        event_source,
    ) = row;
    Some(WaitingRun {
        execution: execution.parse().ok()?,
        profile: profile.parse().ok()?,
        definition: serde_json::from_str(&definition).ok()?,
        definition_version: version,
        // A snapshot this version cannot read (a newer one) is skipped,
        // never deleted: the newer version may still continue it.
        snapshot: serde_json::from_str(&snapshot).ok()?,
        meta: serde_json::from_str(&meta).unwrap_or_default(),
        due_at: due_at.map(from_sql),
        created_at: from_sql(created),
        updated_at: from_sql(updated),
        revision: revision.and_then(|r| u32::try_from(r).ok()),
        phase: if phase == RunPhase::Running.as_str() {
            RunPhase::Running
        } else {
            RunPhase::Paused
        },
        event_source,
    })
}

const COLUMNS: &str = "execution_id, profile_id, definition_version, definition, snapshot, meta, \
                       due_at, created_at, updated_at, revision, phase, event_source";

fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
    ))
}

impl SqliteStore {
    /// Writes a paused run (when it pauses, and when its progress changes).
    pub fn save_waiting_run(&self, run: &WaitingRun) -> Result<()> {
        self.connection().execute(
            "INSERT INTO workflow_waiting_runs
                 (execution_id, profile_id, workflow_id, definition_version, definition,
                  snapshot, meta, due_at, created_at, updated_at, revision, phase, event_source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (execution_id) DO UPDATE SET
                 snapshot = excluded.snapshot, meta = excluded.meta,
                 due_at = excluded.due_at, updated_at = excluded.updated_at,
                 phase = excluded.phase, event_source = excluded.event_source",
            params![
                run.execution.to_string(),
                run.profile.to_string(),
                run.definition.id.to_string(),
                run.definition_version,
                serde_json::to_string(&run.definition)?,
                serde_json::to_string(&run.snapshot)?,
                serde_json::to_string(&run.meta)?,
                run.due_at.map(to_sql),
                to_sql(run.created_at),
                to_sql(run.updated_at),
                run.revision,
                run.phase.as_str(),
                run.event_source,
            ],
        )?;
        Ok(())
    }

    pub fn waiting_run(&self, execution: ExecutionId) -> Result<Option<WaitingRun>> {
        let found = self
            .connection()
            .query_row(
                &format!("SELECT {COLUMNS} FROM workflow_waiting_runs WHERE execution_id = ?1"),
                [execution.to_string()],
                row,
            )
            .optional()?;
        Ok(found.and_then(read))
    }

    /// The paused runs of `profile`, oldest first.
    pub fn waiting_runs(&self, profile: ProfileId) -> Result<Vec<WaitingRun>> {
        let mut statement = self.connection().prepare(&format!(
            "SELECT {COLUMNS} FROM workflow_waiting_runs WHERE profile_id = ?1
             ORDER BY created_at, execution_id"
        ))?;
        let rows = statement.query_map([profile.to_string()], row)?;
        let mut runs = Vec::new();
        for found in rows {
            if let Some(run) = read(found?) {
                runs.push(run);
            }
        }
        Ok(runs)
    }

    /// Paused runs of any profile whose Wait is over at `now_ms`.
    pub fn due_waiting_runs(&self, now_ms: u64) -> Result<Vec<WaitingRun>> {
        let mut statement = self.connection().prepare(&format!(
            "SELECT {COLUMNS} FROM workflow_waiting_runs
             WHERE due_at IS NOT NULL AND due_at <= ?1 AND phase = 'paused'
             ORDER BY due_at, execution_id"
        ))?;
        let rows = statement.query_map([to_sql(now_ms)], row)?;
        let mut runs = Vec::new();
        for found in rows {
            if let Some(run) = read(found?) {
                runs.push(run);
            }
        }
        Ok(runs)
    }

    /// The paused run of `workflow` in `profile`, if any (the newest).
    pub fn waiting_run_of_workflow(
        &self,
        profile: ProfileId,
        workflow: deckpilot_core::WorkflowId,
    ) -> Result<Option<ExecutionId>> {
        let id: Option<String> = self
            .connection()
            .query_row(
                "SELECT execution_id FROM workflow_waiting_runs
                 WHERE profile_id = ?1 AND workflow_id = ?2 AND phase = 'paused'
                 ORDER BY created_at DESC LIMIT 1",
                params![profile.to_string(), workflow.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.and_then(|id| id.parse().ok()))
    }

    /// How many runs of `workflow` in `profile` are paused (checkpoints of
    /// running runs and test runs not counted).
    pub fn paused_run_count_of_workflow(
        &self,
        profile: ProfileId,
        workflow: deckpilot_core::WorkflowId,
    ) -> Result<usize> {
        let count: i64 = self.connection().query_row(
            "SELECT count(*) FROM workflow_waiting_runs
             WHERE profile_id = ?1 AND workflow_id = ?2 AND phase = 'paused'
               AND json_extract(snapshot, '$.test') IS NULL",
            params![profile.to_string(), workflow.to_string()],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(usize::MAX))
    }

    /// Stored runs of any profile in `phase`, oldest first.
    pub fn waiting_runs_in_phase(&self, phase: RunPhase) -> Result<Vec<WaitingRun>> {
        let mut statement = self.connection().prepare(&format!(
            "SELECT {COLUMNS} FROM workflow_waiting_runs WHERE phase = ?1
             ORDER BY created_at, execution_id"
        ))?;
        let rows = statement.query_map([phase.as_str()], row)?;
        let mut runs = Vec::new();
        for found in rows {
            if let Some(run) = read(found?) {
                runs.push(run);
            }
        }
        Ok(runs)
    }

    /// How many runs of `profile` are paused.
    pub fn waiting_run_count(&self, profile: ProfileId) -> Result<usize> {
        let count: i64 = self.connection().query_row(
            "SELECT count(*) FROM workflow_waiting_runs WHERE profile_id = ?1 AND phase = 'paused'",
            [profile.to_string()],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(usize::MAX))
    }

    /// Paused runs of any profile whose last change was before
    /// `before_ms`, oldest first.
    pub fn stale_waiting_runs(&self, before_ms: u64) -> Result<Vec<WaitingRun>> {
        let mut statement = self.connection().prepare(&format!(
            "SELECT {COLUMNS} FROM workflow_waiting_runs
             WHERE updated_at < ?1 ORDER BY updated_at, execution_id"
        ))?;
        let rows = statement.query_map([to_sql(before_ms)], row)?;
        let mut runs = Vec::new();
        for found in rows {
            if let Some(run) = read(found?) {
                runs.push(run);
            }
        }
        Ok(runs)
    }

    /// The run ended: its paused state is gone.
    pub fn delete_waiting_run(&self, execution: ExecutionId) -> Result<bool> {
        Ok(self.connection().execute(
            "DELETE FROM workflow_waiting_runs WHERE execution_id = ?1",
            [execution.to_string()],
        )? > 0)
    }

    /// After a restart: records of runs that were continuing from a pause
    /// when the agent stopped go back to waiting (their paused state was
    /// kept), other than `except`. Returns how many.
    pub fn restore_waiting_executions(&self, except: &[ExecutionId]) -> Result<usize> {
        let mut statement = self.connection().prepare(
            "SELECT e.id, e.document FROM workflow_executions e
             JOIN workflow_waiting_runs w ON w.execution_id = e.id
             WHERE e.state = ?1",
        )?;
        let found: Vec<(String, String)> = statement
            .query_map([ExecutionState::Running.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut count = 0;
        for (id, document) in found {
            if except.iter().any(|e| e.to_string() == id) {
                continue;
            }
            let Ok(mut record) = serde_json::from_str::<ExecutionRecord>(&document) else {
                continue;
            };
            let nodes = record.nodes.clone();
            record.pause(nodes);
            self.save_execution(&record)?;
            count += 1;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_core::{ExecutionTrigger, Profile};

    use super::*;
    use crate::ConfigStore;

    fn snapshot() -> RunSnapshot {
        serde_json::from_value(serde_json::json!({
            "version": 1,
            "elapsedMs": 12,
            "initial": { "profileId": ProfileId::new().to_string(), "projectId": null },
            "taken": {},
            "contexts": {},
            "variables": {},
            "initialVariables": {},
            "outputs": {},
            "reports": [],
            "waiting": {}
        }))
        .unwrap()
    }

    #[test]
    fn paused_runs_are_kept_listed_due_and_deleted_with_their_profile() {
        let store = SqliteStore::open_in_memory().unwrap();
        let profile = Profile::new("Work");
        store.save_profile(&profile).unwrap();
        let workflow = Workflow::new("Daily Scrum");
        let run = |execution, due_at| WaitingRun {
            execution,
            profile: profile.id,
            definition: workflow.clone(),
            definition_version: "v1".into(),
            snapshot: snapshot(),
            meta: WaitingMeta::default(),
            due_at,
            created_at: 1_000,
            updated_at: 1_000,
            revision: Some(1),
            phase: RunPhase::Paused,
            event_source: None,
        };
        let first = run(ExecutionId::new(), None);
        let second = run(ExecutionId::new(), Some(5_000));
        store.save_waiting_run(&first).unwrap();
        store.save_waiting_run(&second).unwrap();
        assert_eq!(store.waiting_runs(profile.id).unwrap().len(), 2);
        assert_eq!(
            store.waiting_run(first.execution).unwrap().as_ref(),
            Some(&first)
        );
        assert_eq!(store.due_waiting_runs(4_999).unwrap(), Vec::new());
        assert_eq!(store.due_waiting_runs(5_000).unwrap().len(), 1);
        assert_eq!(store.waiting_run_count(profile.id).unwrap(), 2);
        assert_eq!(
            store
                .waiting_run_of_workflow(profile.id, workflow.id)
                .unwrap()
                .map(|_| ()),
            Some(())
        );
        assert_eq!(
            store
                .waiting_run_of_workflow(profile.id, deckpilot_core::WorkflowId::new())
                .unwrap(),
            None
        );
        assert_eq!(store.stale_waiting_runs(1_000).unwrap().len(), 0);
        assert_eq!(store.stale_waiting_runs(1_001).unwrap().len(), 2);

        // A run that was continuing when the agent stopped goes back to
        // waiting, with its record.
        let mut record = ExecutionRecord::start(
            first.execution,
            &workflow,
            &profile,
            ExecutionTrigger::App,
            1_000,
        );
        store.save_execution(&record).unwrap();
        assert_eq!(store.restore_waiting_executions(&[]).unwrap(), 1);
        assert_eq!(
            store
                .execution(first.execution)
                .unwrap()
                .unwrap()
                .summary
                .state,
            ExecutionState::Waiting
        );
        // Waiting records are neither interrupted, pruned nor cleared.
        assert_eq!(store.interrupt_stale_executions(&[], 2_000).unwrap(), 0);
        store.clear_executions(profile.id, None).unwrap();
        assert!(store.execution(first.execution).unwrap().is_some());
        record.resume();

        assert!(store.delete_waiting_run(first.execution).unwrap());
        assert!(!store.delete_waiting_run(first.execution).unwrap());
        store.delete_profile(profile.id).unwrap();
        assert_eq!(store.waiting_runs(profile.id).unwrap(), Vec::new());
    }

    /// The trigger a run started with is stored with it; a row an older
    /// version wrote (no trigger) and a trigger this version cannot read
    /// both decode, without one.
    #[test]
    fn the_trigger_is_kept_and_older_or_unreadable_metadata_decodes() {
        let older: WaitingMeta = serde_json::from_str(r#"{"origin":{"type":"key"}}"#).unwrap();
        assert_eq!(older.origin, Some(deckpilot_core::RunOrigin::Key));
        assert_eq!(older.trigger, None);
        let unreadable: WaitingMeta = serde_json::from_str(
            r#"{"origin":{"type":"key"},"trigger":{"type":"key","key":{"device":7}}}"#,
        )
        .unwrap();
        assert_eq!(unreadable.origin, Some(deckpilot_core::RunOrigin::Key));
        assert_eq!(unreadable.trigger, None);
        assert_eq!(
            serde_json::to_string(&WaitingMeta {
                origin: Some(deckpilot_core::RunOrigin::App),
                trigger: None,
            })
            .unwrap(),
            r#"{"origin":{"type":"app"}}"#,
            "without a trigger, as an older version wrote it"
        );

        let store = SqliteStore::open_in_memory().unwrap();
        let profile = Profile::new("Work");
        store.save_profile(&profile).unwrap();
        let trigger = deckpilot_core::TriggerContext::from_key(
            deckpilot_core::RunOrigin::Gesture,
            deckpilot_core::TriggerKey {
                device: deckpilot_device::DeviceId {
                    model: deckpilot_device::DeviceModelId::new("elgato.streamdeck-mk2"),
                    serial: "A1".into(),
                },
                control: deckpilot_device::ControlId::Key { index: 4 },
                profile: profile.id,
                layout: deckpilot_core::LayoutId::new(),
                page: deckpilot_core::PageId::new(),
                gesture: Some(deckpilot_core::TriggerGesture::LongPress),
            },
        );
        let run = WaitingRun {
            execution: ExecutionId::new(),
            profile: profile.id,
            definition: Workflow::new("Deploy"),
            definition_version: "v1".into(),
            snapshot: snapshot(),
            meta: WaitingMeta {
                origin: Some(deckpilot_core::RunOrigin::Workflow {
                    cause: deckpilot_core::WorkflowCause::User,
                }),
                trigger: Some(trigger.clone()),
            },
            due_at: None,
            created_at: 1_000,
            updated_at: 1_000,
            revision: None,
            phase: RunPhase::Paused,
            event_source: None,
        };
        store.save_waiting_run(&run).unwrap();
        let read = store.waiting_run(run.execution).unwrap().unwrap();
        assert_eq!(read.meta.trigger, Some(trigger));
    }
}
