//! Occurrences of events that already started a workflow (schema 20,
//! `workflow_trigger_events`, decision 6): an occurrence reported again —
//! also after the agent restarted — starts the workflow once. Rows older
//! than [`KEPT_MS`] are dropped; never exported.

use rusqlite::{OptionalExtension, params};

use crate::Result;
use crate::sqlite::SqliteStore;

/// How long an occurrence is remembered: the longest dedupe window.
pub const KEPT_MS: u64 = 24 * 60 * 60 * 1000;

fn to_sql(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl SqliteStore {
    /// Whether occurrence `id` at `now_ms` is new for `scope` (a trigger:
    /// its workflow, index and source), which ignores repeats for
    /// `window_ms`. A new one is remembered.
    pub fn first_trigger_event(
        &self,
        scope: &str,
        id: &str,
        window_ms: u64,
        now_ms: u64,
    ) -> Result<bool> {
        let connection = self.connection();
        connection.execute(
            "DELETE FROM workflow_trigger_events WHERE seen_at < ?1",
            [to_sql(now_ms.saturating_sub(KEPT_MS))],
        )?;
        let seen: Option<i64> = connection
            .query_row(
                "SELECT seen_at FROM workflow_trigger_events WHERE scope = ?1 AND occurrence_id = ?2",
                params![scope, id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(seen) = seen
            && now_ms.saturating_sub(u64::try_from(seen).unwrap_or(0)) < window_ms
        {
            return Ok(false);
        }
        connection.execute(
            "INSERT INTO workflow_trigger_events (scope, occurrence_id, seen_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (scope, occurrence_id) DO UPDATE SET seen_at = excluded.seen_at",
            params![scope, id, to_sql(now_ms)],
        )?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_occurrence_counts_once_within_its_window_and_is_forgotten_after_a_day() {
        let store = SqliteStore::open_in_memory().unwrap();
        let minute = 60_000;
        assert!(
            store
                .first_trigger_event("w/0/calls.meetingEnded", "m-1", 10 * minute, 0)
                .unwrap()
        );
        assert!(
            !store
                .first_trigger_event("w/0/calls.meetingEnded", "m-1", 10 * minute, minute)
                .unwrap()
        );
        // Another trigger, or another occurrence, is new.
        assert!(
            store
                .first_trigger_event("w/1/calls.meetingEnded", "m-1", 10 * minute, minute)
                .unwrap()
        );
        assert!(
            store
                .first_trigger_event("w/0/calls.meetingEnded", "m-2", 10 * minute, minute)
                .unwrap()
        );
        // After the window it starts the workflow again.
        assert!(
            store
                .first_trigger_event("w/0/calls.meetingEnded", "m-1", 10 * minute, 11 * minute)
                .unwrap()
        );
        let count = |store: &SqliteStore| -> i64 {
            store
                .connection()
                .query_row("SELECT count(*) FROM workflow_trigger_events", [], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        assert_eq!(count(&store), 3);
        store
            .first_trigger_event("x", "y", minute, KEPT_MS + 12 * minute)
            .unwrap();
        assert_eq!(count(&store), 1);
    }
}
