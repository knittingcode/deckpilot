//! Upgrading a schema 20 database (0.19.0 to 0.20.0) to schema 21, the
//! Workday confirmation window.
//!
//! `fixtures/schema20/` is the schema 8 fixture upgraded by the schema 20
//! code, with work session data written by that code: settings with a
//! 2 min approval lifetime, a 10 min review threshold and `h:mm:ss`; a
//! finished session (counted from the end of its start, D10); a start that
//! failed (`aborted`, as before 0.21); and the active session, working,
//! with a rejected check and a flagged gap. Its backup names were made
//! neutral. It uses the 0.6.0 fixture's vault (development password).
//! Every test works on a copy.

#![cfg(feature = "sqlcipher")]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use deckpilot_core::work_session::{
    CountFrom, VerificationOutcome, VerifyGesture, WorkSessionProblem,
};
use deckpilot_core::{ProfileId, VerificationId, WorkSessionId};
use deckpilot_storage::crypto::Password;
use deckpilot_storage::vault::Vault;
use deckpilot_storage::work_sessions::{
    ElapsedFormat, NewWorkSession, SessionStatus, Transition, VerificationResult,
};
use deckpilot_storage::{DatabaseKey, Encryption, SqliteStore, StorageError};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/schema20");
/// The development password the fixture was created with (a test fixture,
/// protecting demonstration data only).
const PASSWORD: &str = "deckpilot-dev";
/// What the fixture holds (written when it was made).
const PROFILE: &str = "8a61f383-78d7-4738-8aee-721053935081";
const FINISHED: &str = "1863c85f-ae31-48b2-86d3-6ad7b9ac7ce1";
const ABORTED: &str = "36908cbe-ad0c-4fb8-ad4a-0a1e03bed1db";
const ACTIVE: &str = "cd7371bf-6d2d-4516-9a6d-a2a76acbd899";
const T0: i64 = 1_790_000_000_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

struct Copy(PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Copy {
    fn database(&self) -> PathBuf {
        self.0.join("deckpilot.db")
    }

    fn key(&self) -> DatabaseKey {
        Vault::new(self.database())
            .unlock(&Password::new(PASSWORD))
            .unwrap()
    }

    fn open(&self) -> Result<SqliteStore, StorageError> {
        SqliteStore::open(self.database(), &Encryption::Key(self.key()))
    }

    fn backups(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.0.join("backups"))
            .map(|dir| dir.flatten().map(|e| e.path()).collect())
            .unwrap_or_default()
    }

    fn raw(&self) -> rusqlite::Connection {
        let raw = rusqlite::Connection::open(self.database()).unwrap();
        raw.pragma_update(None, "key", format!("x'{}'", self.key().to_hex().as_str()))
            .unwrap();
        raw
    }

    /// The schema version, read without DeckPilot's open (which upgrades).
    fn raw_version(&self) -> u32 {
        self.raw()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    /// Every row of the work session tables, as text.
    fn work_rows(&self) -> Vec<String> {
        let raw = self.raw();
        let mut rows = Vec::new();
        for table in [
            "work_sessions",
            "work_session_intervals",
            "work_session_reviews",
            "work_session_transitions",
        ] {
            let mut statement = raw
                .prepare(&format!("SELECT * FROM {table} ORDER BY 1, 2"))
                .unwrap();
            let columns = statement.column_count();
            let found: Vec<String> = statement
                .query_map([], |row| {
                    let mut text = format!("{table}:");
                    for index in 0..columns {
                        let value: rusqlite::types::Value = row.get(index)?;
                        let _ = write!(text, "{value:?}|");
                    }
                    Ok(text)
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            rows.extend(found);
        }
        rows
    }
}

fn copy() -> Copy {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "deckpilot-upgrade-schema20-{}-{}",
        std::process::id(),
        u64::from_le_bytes(bytes)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["deckpilot.db", "deckpilot.vault.json"] {
        std::fs::copy(Path::new(FIXTURE).join(file), dir.join(file)).unwrap();
    }
    Copy(dir)
}

fn id<T: FromStr>(text: &str) -> T
where
    T::Err: std::fmt::Debug,
{
    text.parse().unwrap()
}

#[test]
fn the_fixture_is_a_schema_20_database() {
    assert_eq!(copy().raw_version(), 20);
}

#[test]
fn upgrading_adds_the_settings_with_their_defaults_and_rewrites_no_session() {
    let copy = copy();
    let before = copy.work_rows();
    assert_eq!(
        before
            .iter()
            .filter(|r| r.starts_with("work_sessions:"))
            .count(),
        3
    );
    let store = copy.open().unwrap();
    // To the current schema (22 adds key effect profiles, an empty table).
    assert_eq!(store.schema_version().unwrap(), 22);
    assert_eq!(SqliteStore::supported_schema_version(), 22);
    let history = store.migration_history().unwrap();
    let upgrade = history.last().unwrap();
    assert_eq!((upgrade.from_version, upgrade.to_version), (20, 22));
    assert_eq!(upgrade.result, "ok");
    assert_eq!(copy.backups().len(), 1);
    drop(store);
    // Sessions, intervals, reviews and the log are byte for byte the same:
    // the stored history is never rewritten.
    assert_eq!(copy.work_rows(), before);

    let store = copy.open().unwrap();
    let profile: ProfileId = id(PROFILE);
    let settings = store.work_session_settings(profile).unwrap();
    // What the user set is kept...
    assert_eq!(settings.approval_ttl_seconds, 120);
    assert_eq!(settings.review_gap_seconds, 600);
    assert_eq!(settings.elapsed_format, ElapsedFormat::Seconds);
    // ...and the new settings get the deterministic defaults: 5 s, from
    // the press, long press to verify.
    assert_eq!(settings.confirm_window_ms, 5_000);
    assert_eq!(settings.count_from, CountFrom::Press);
    assert_eq!(settings.verify_gesture, VerifyGesture::LongPress);
    // A profile without saved settings reads the same defaults.
    let other = store.work_session_settings(ProfileId::new()).unwrap();
    assert_eq!(
        (
            other.confirm_window_ms,
            other.count_from,
            other.verify_gesture
        ),
        (5_000, CountFrom::Press, VerifyGesture::LongPress)
    );

    // The finished session keeps its time (counted from the end of its
    // start, as it was recorded).
    let finished: WorkSessionId = id(FINISHED);
    let record = store.work_session(finished).unwrap().unwrap();
    assert_eq!(record.status, SessionStatus::Stopped);
    assert_eq!(record.started_at_ms, Some(T0 + 30_000));
    assert_eq!(
        store
            .work_session_elapsed_ms(finished, T0 + 9 * DAY)
            .unwrap(),
        u64::try_from(8 * HOUR + 5_000).unwrap()
    );
    // The aborted start stays history.
    let aborted = store.work_session(id(ABORTED)).unwrap().unwrap();
    assert_eq!(aborted.status, SessionStatus::Aborted);
    // The active session goes on as it was: working, its time from its
    // own start, its rejected check and its review kept.
    let active = store.active_work_session().unwrap().unwrap();
    assert_eq!(active.id, id::<WorkSessionId>(ACTIVE));
    assert_eq!(active.status, SessionStatus::Working);
    assert_eq!(active.started_at_ms, Some(T0 + 2 * DAY + 5_000));
    assert!(active.counting());
    assert_eq!(active.can_finish, Some(false));
    assert_eq!(active.verification_details.as_deref(), Some("2 tests fail"));
    assert_eq!(
        active.problem.as_ref().map(|p| p.problem),
        Some(WorkSessionProblem::NotReady)
    );
    assert_eq!(store.work_session_reviews(active.id).unwrap().len(), 1);
    // No finished session is shown while one is active.
    assert_eq!(store.last_completed_work_session().unwrap(), None);
}

#[test]
fn the_active_session_finishes_inside_the_new_window_only() {
    let copy = copy();
    let store = copy.open().unwrap();
    let active: WorkSessionId = id(ACTIVE);
    let now = T0 + 2 * DAY + 4 * HOUR;
    let v = VerificationId::new();
    store
        .begin_work_session_verification(active, SessionStatus::Working, v, None, now)
        .unwrap();
    store
        .record_work_session_verification(
            active,
            v,
            &VerificationResult::Outcome(VerificationOutcome {
                can_finish: true,
                details: None,
            }),
            "boot-21",
            now,
        )
        .unwrap();
    // The 2 min approval lifetime of before no longer applies: 5 s does.
    assert!(matches!(
        store
            .finish_work_session(active, v, "boot-21", now + 60_000)
            .unwrap(),
        Transition::Refused(_)
    ));
    let stopping = store
        .finish_work_session(active, v, "boot-21", now + 4_999)
        .unwrap();
    assert!(matches!(stopping, Transition::Applied(_)));
    store
        .complete_work_session_stop(active, now + 5_000)
        .unwrap();
    let (session, elapsed, stopped_at) = store.last_completed_work_session().unwrap().unwrap();
    assert_eq!((session, stopped_at), (active, now + 4_999));
    assert_eq!(
        elapsed,
        u64::try_from(4 * HOUR - 5_000 + 4_999).unwrap(),
        "its time since its own start, gap included"
    );
    // A new session counts from the press by default.
    let new = NewWorkSession {
        id: WorkSessionId::new(),
        profile: id(PROFILE),
        project: None,
        start_workflow: None,
        at_ms: now + 10_000,
        count_from: store.work_session_settings(id(PROFILE)).unwrap().count_from,
    };
    let Transition::Applied(started) = store.begin_work_session(&new).unwrap() else {
        panic!("not started");
    };
    assert_eq!(started.started_at_ms, Some(now + 10_000));
}

#[test]
fn the_backup_restores_the_schema_20_database() {
    let copy = copy();
    let before = copy.work_rows();
    let store = copy.open().unwrap();
    let backup = PathBuf::from(
        store
            .migration_history()
            .unwrap()
            .pop()
            .unwrap()
            .backup
            .unwrap(),
    );
    assert!(
        backup
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("deckpilot-schema20-")
    );
    drop(store);
    std::fs::copy(&backup, copy.database()).unwrap();
    for side in ["deckpilot.db-wal", "deckpilot.db-shm"] {
        let _ = std::fs::remove_file(copy.0.join(side));
    }
    assert_eq!(copy.raw_version(), 20);
    assert_eq!(copy.work_rows(), before);
}
