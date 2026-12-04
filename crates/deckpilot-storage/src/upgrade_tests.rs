//! Upgrades of real databases checked row by row — 0.5.0-2
//! (`tests/fixtures/v0.5.0-2`, schema 5), 0.6.0 (`tests/fixtures/v0.6.0`,
//! schema 7), `main` before schema 9 (`tests/fixtures/schema8`) and 0.8.1
//! (`tests/fixtures/v0.8.1`, schema 9) — and upgrades that fail or are
//! killed half-way.
//!
//! These are unit tests because failures are injected at points inside the
//! upgrade ([`Failpoint`]), which only test builds have. A killed process is
//! simulated by running this test binary again in a child process that
//! aborts at the failpoint, with the transaction open.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::crypto::Password;
use crate::sqlite::{ABORT_AT_ENV, FAIL_AT, Failpoint};
use crate::vault::Vault;
use crate::{DatabaseKey, Encryption, SqliteStore, StorageError};

/// A database created by a released DeckPilot's development tools.
#[derive(Debug, Clone, Copy)]
struct Fixture {
    dir: &'static str,
    /// Its schema version.
    version: u32,
    /// Rows were added to the seed so that every table of its schema has
    /// some (the 0.8.1 fixture is the plain seed).
    complete: bool,
}

/// `deckpilot-dev validation seed` of 0.5.0-2.
const V0_5_0: Fixture = Fixture {
    dir: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/v0.5.0-2"),
    version: 5,
    complete: true,
};
/// `deckpilot-dev validation seed` of 0.6.0 (`main` before schema 8), plus a
/// workflow run, a credential, an active project and launches, so that
/// every table of schema 7 has rows.
const V0_6_0: Fixture = Fixture {
    dir: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/v0.6.0"),
    version: 7,
    complete: true,
};
/// The 0.6.0 fixture upgraded by `main` before schema 9 (shared variables
/// and provenance, #97), plus shared variables with global, profile and
/// project values and a provenance row, so that every schema 8 table has
/// rows.
const SCHEMA_8: Fixture = Fixture {
    dir: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/schema8"),
    version: 8,
    complete: true,
};
/// `deckpilot-dev validation seed` of the 0.8.1 release (schema 9, the
/// schema of every release from 0.6.0 to 0.8.1), its machine paths replaced
/// with neutral ones.
const V0_8_1: Fixture = Fixture {
    dir: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/v0.8.1"),
    version: 9,
    complete: false,
};
const FIXTURES: [Fixture; 4] = [V0_5_0, V0_6_0, SCHEMA_8, V0_8_1];
/// The schema this build upgrades to.
const CURRENT: u32 = 22;
/// The tables schema 10 adds (shared layouts). `device_layouts` starts
/// empty; the others hold what the profile documents held.
const SCHEMA_10_TABLES: [&str; 9] = [
    "device_layouts",
    "layout_actions",
    "layout_icons",
    "layouts",
    "library_actions",
    "library_icons",
    "profile_actions",
    "profile_icons",
    "profile_layouts",
];
/// The tables schema 9 adds, all empty after the upgrade.
const SCHEMA_9_TABLES: [&str; 5] = [
    "work_session_reviews",
    "work_session_settings",
    "work_session_transitions",
    "work_session_intervals",
    "work_sessions",
];
/// The development password the fixtures were created with.
const PASSWORD: &str = "deckpilot-dev";
/// The database the child process upgrades.
const CHILD_DATABASE_ENV: &str = "DECKPILOT_TEST_DATABASE";

/// A copy of the fixture in a temporary directory, removed on drop.
struct Copy {
    dir: PathBuf,
    key: DatabaseKey,
    version: u32,
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn copy(fixture: Fixture) -> Copy {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "deckpilot-interrupted-{}-{}",
        std::process::id(),
        u64::from_le_bytes(bytes)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["deckpilot.db", "deckpilot.vault.json"] {
        std::fs::copy(Path::new(fixture.dir).join(file), dir.join(file)).unwrap();
    }
    let key = Vault::new(dir.join("deckpilot.db"))
        .unlock(&Password::new(PASSWORD))
        .unwrap();
    Copy {
        dir,
        key,
        version: fixture.version,
    }
}

impl Copy {
    fn database(&self) -> PathBuf {
        self.dir.join("deckpilot.db")
    }

    fn open(&self) -> crate::Result<SqliteStore> {
        SqliteStore::open(self.database(), &Encryption::Key(self.key.clone()))
    }

    /// Every file in `backups/`, sorted.
    fn backup_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.join("backups"))
            .map(|dir| {
                dir.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn backup(&self, name: &str) -> PathBuf {
        self.dir.join("backups").join(name)
    }
}

/// Opens `path` with `key` without DeckPilot's open, which would upgrade it.
fn raw(path: &Path, key: &DatabaseKey) -> Connection {
    let connection = Connection::open(path).unwrap();
    crate::sqlite::apply_key(&connection, &Encryption::Key(key.clone())).unwrap();
    connection
}

/// The schema version and, per table, its definition and every row.
#[derive(Debug, PartialEq, Eq)]
struct Dump {
    version: u32,
    tables: BTreeMap<String, (String, Vec<String>)>,
}

fn dump(connection: &Connection) -> Dump {
    let tables: Vec<(String, String)> = connection
        .prepare(
            "SELECT name, sql FROM sqlite_master
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut dumped = BTreeMap::new();
    for (name, sql) in tables {
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{name}\""))
            .unwrap();
        let columns = statement.column_count();
        let mut rows: Vec<String> = statement
            .query_map([], |row| {
                (0..columns)
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map(|values| format!("{values:?}"))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows.sort();
        dumped.insert(name, (sql, rows));
    }
    Dump {
        version: connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap(),
        tables: dumped,
    }
}

/// Every fixture with every failpoint inside the upgrade transaction: after
/// each migration it runs, and just before the commit.
fn inside_the_transaction() -> Vec<(Fixture, Failpoint)> {
    FIXTURES
        .into_iter()
        .flat_map(|fixture| {
            (fixture.version + 1..=CURRENT)
                .map(Failpoint::Migration)
                .chain([Failpoint::Commit])
                .map(move |point| (fixture, point))
        })
        .collect()
}

/// Runs `open` with an injected failure at `point`.
fn failing_at<T>(point: Failpoint, open: impl FnOnce() -> T) -> T {
    FAIL_AT.with(|fail| fail.set(Some(point)));
    let result = open();
    FAIL_AT.with(|fail| fail.set(None));
    result
}

/// The database is still the fixture, row for row, at its schema.
fn assert_untouched(copy: &Copy, original: &Dump) {
    let now = dump(&raw(&copy.database(), &copy.key));
    assert_eq!(now.version, copy.version);
    assert!(now == *original, "the database changed");
}

/// `name` is a complete, verified backup holding the original state.
fn assert_backup_of(copy: &Copy, name: &str, original: &Dump) {
    assert!(
        name.starts_with(&format!("deckpilot-schema{}-", copy.version))
            && Path::new(name).extension().is_some_and(|e| e == "db"),
        "{name}"
    );
    let backup = raw(&copy.backup(name), &copy.key);
    crate::sqlite::check_integrity(&backup).unwrap();
    assert!(dump(&backup) == *original, "the backup differs");
}

/// The next start upgrades normally.
fn assert_next_start_upgrades(copy: &Copy) {
    let store = copy.open().unwrap();
    assert_eq!(store.schema_version().unwrap(), CURRENT);
    store.check_integrity().unwrap();
    let last = store.migration_history().unwrap().pop().unwrap();
    assert_eq!(
        (last.from_version, last.to_version),
        (copy.version, CURRENT)
    );
    assert_eq!(last.result, "ok");
    assert!(Path::new(&last.backup.unwrap()).exists());
    // Only complete backups remain.
    assert!(
        copy.backup_files()
            .iter()
            .all(|name| Path::new(name).extension().is_some_and(|e| e == "db")),
        "{:?}",
        copy.backup_files()
    );
}

#[test]
fn every_row_of_every_table_is_kept_and_reopening_changes_nothing() {
    for fixture in FIXTURES {
        every_row_is_kept(fixture);
    }
}

#[allow(clippy::too_many_lines)] // One upgrade, every table checked.
fn every_row_is_kept(fixture: Fixture) {
    let copy = copy(fixture);
    let original = dump(&raw(&copy.database(), &copy.key));
    assert_eq!(original.version, fixture.version);
    // The fixture has data in the tables that matter.
    let mut filled = vec![
        "profiles",
        "projects",
        "default_projects",
        "machine_config",
        "settings",
        "migration_history",
    ];
    if fixture.version >= 7 && fixture.complete {
        filled.extend([
            "active_projects",
            "app_launches",
            "credentials",
            "workflow_executions",
        ]);
    }
    if fixture.version >= 8 {
        filled.push("provenance");
        if fixture.complete {
            filled.extend(["shared_variables", "shared_variable_values"]);
        }
    }
    for table in filled {
        assert!(!original.tables[table].1.is_empty(), "{table} is empty");
    }

    let documents = profile_documents(&raw(&copy.database(), &copy.key));
    let projects = project_columns(&raw(&copy.database(), &copy.key));
    let store = copy.open().unwrap();
    let upgraded = dump(store.connection_for_tests());
    assert_eq!(upgraded.version, CURRENT);
    // Migration 14 adds two columns to `projects`; every value of the
    // columns it had is kept.
    assert_eq!(project_columns(store.connection_for_tests()), projects);
    // T-L3: schema 15 adds the managed layouts, empty: no layout is
    // adopted.
    assert_eq!(upgraded.tables["managed_layouts"].1.len(), 0);
    for (table, (sql, rows)) in &original.tables {
        let (new_sql, new_rows) = &upgraded.tables[table];
        if table == "projects" {
            assert_eq!(new_rows.len(), rows.len());
            continue;
        }
        if table == "work_session_settings" {
            // Migration 21 adds three columns with defaults; no fixture
            // before schema 9 has the table, and none since has rows.
            assert_eq!(new_rows.len(), rows.len());
            continue;
        }
        assert_eq!(new_sql, sql, "the definition of {table} changed");
        if table == "migration_history" {
            // One row more: this upgrade.
            assert_eq!(new_rows.len(), rows.len() + 1);
            assert!(rows.iter().all(|row| new_rows.contains(row)));
        } else if table == "profiles" {
            // Migration 10 rewrites the documents (checked below); the
            // rows keep their id, name and time.
            assert_eq!(new_rows.len(), rows.len());
        } else {
            assert_eq!(new_rows, rows, "rows of {table} changed");
        }
    }
    assert_shared_layouts_hold_the_documents(&store, &documents, fixture);
    let added: BTreeSet<&str> = upgraded
        .tables
        .keys()
        .filter(|table| !original.tables.contains_key(*table))
        .map(String::as_str)
        .collect();
    let mut expected = BTreeSet::from(SCHEMA_10_TABLES);
    // Schema 15 (`managed_layouts.rs`).
    expected.insert("managed_layouts");
    // Migration 16: the scripts tables, empty.
    expected.extend(["script_trust", "scripts"]);
    // Migration 17: paused workflow runs, empty.
    expected.insert("workflow_waiting_runs");
    // Migration 19: project variables (the built-in `environment` only).
    expected.extend(["project_variable_values", "project_variables"]);
    // Migration 20: workflow revisions (revision 1 of each workflow) and
    // remembered event occurrences (empty).
    expected.extend(["workflow_revisions", "workflow_trigger_events"]);
    // Migration 22: key effect profiles, empty.
    expected.insert("key_effect_profiles");
    if fixture.version < 9 {
        expected.extend(SCHEMA_9_TABLES);
    }
    if fixture.version < 8 {
        expected.extend(["provenance", "shared_variable_values", "shared_variables"]);
    }
    if fixture.version < 6 {
        expected.insert("workflow_executions");
    }
    if fixture.version < 7 {
        expected.insert("credentials");
    }
    assert_eq!(added, expected, "{fixture:?}");
    // The new tables start empty: no provenance is invented for existing
    // (seeded) data, no variable and no work session is created, and no
    // device has switched layouts. The shared layout tables hold what the
    // documents held (checked above).
    for table in expected
        .iter()
        .filter(|table| !SCHEMA_10_TABLES.contains(table) || **table == "device_layouts")
        .filter(|table| **table != "project_variables" && **table != "workflow_revisions")
    {
        assert!(upgraded.tables[*table].1.is_empty(), "{table}");
    }
    assert_eq!(
        upgraded.tables["project_variables"].1.len(),
        1,
        "only the built-in environment"
    );
    for table in [
        "layouts",
        "profile_layouts",
        "library_actions",
        "profile_actions",
    ] {
        assert!(!upgraded.tables[table].1.is_empty(), "{table} is empty");
    }
    drop(store);

    // Opening again (the agent and the app, every start) writes nothing.
    for _ in 0..2 {
        let store = copy.open().unwrap();
        assert!(
            dump(store.connection_for_tests()) == upgraded,
            "reopening changed the database"
        );
    }
    assert_eq!(copy.backup_files().len(), 1);
}

/// Every value of the columns `projects` had before migration 14.
fn project_columns(connection: &Connection) -> Vec<String> {
    connection
        .prepare("SELECT id, profile_id, key, name, position, resources FROM projects ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            (0..6)
                .map(|i| row.get::<_, rusqlite::types::Value>(i))
                .collect::<rusqlite::Result<Vec<_>>>()
                .map(|values| format!("{values:?}"))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// The profile documents of `connection` as stored: id, document version,
/// name, time and document.
fn profile_documents(
    connection: &Connection,
) -> Vec<(String, u32, String, i64, serde_json::Value)> {
    connection
        .prepare(
            "SELECT id, document_version, name, updated_at, document FROM profiles ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                serde_json::from_str(&row.get::<_, String>(4)?).unwrap(),
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// What migrations 11, 12 and 13 make of `layouts`: folder pages get their
/// Back setting ([`deckpilot_core::DeviceLayout::assign_folder_backs`]),
/// with no binding changed; folder keys keep only what opens their folder
/// ([`deckpilot_core::DeviceLayout::normalize_folder_controls`]), nothing
/// is lost (the rest is recovered); folder keys show their folder's name
/// ([`deckpilot_core::DeviceLayout::normalize_folder_labels`]).
fn with_folder_backs(layouts: &mut [deckpilot_core::DeviceLayout]) {
    let catalog = deckpilot_device::ModelCatalog::builtin();
    for layout in layouts {
        let before: Vec<_> = layout.pages.iter().map(|p| p.bindings.clone()).collect();
        if let Some(model) = catalog.get(&layout.model) {
            layout.assign_folder_backs(&model.capabilities);
        }
        let after: Vec<_> = layout.pages.iter().map(|p| p.bindings.clone()).collect();
        assert_eq!(before, after, "the folder Back migration changed bindings");
        let count = |layout: &deckpilot_core::DeviceLayout| {
            layout.pages.iter().map(|p| p.bindings.len()).sum::<usize>()
                + layout.recovered_bindings().count()
        };
        let total = count(layout);
        layout.normalize_folder_controls();
        assert_eq!(
            count(layout),
            total,
            "the folder key migration lost bindings"
        );
        layout.normalize_folder_labels();
    }
}

/// Migration 10 kept every profile exactly: loading it gives what its
/// document held (layouts, their order, pages, folders and bindings, the
/// active layouts, actions and icons in their order), each layout is
/// assigned to its one profile, and the documents are version 6 without
/// those fields.
fn assert_shared_layouts_hold_the_documents(
    store: &SqliteStore,
    documents: &[(String, u32, String, i64, serde_json::Value)],
    fixture: Fixture,
) {
    use crate::ConfigStore;
    let after = profile_documents(store.connection_for_tests());
    assert_eq!(after.len(), documents.len());
    let mut layouts = 0;
    for (
        (id, version, name, updated_at, document),
        (new_id, new_version, new_name, new_time, new_document),
    ) in documents.iter().zip(&after)
    {
        assert_eq!((id, name, updated_at), (new_id, new_name, new_time));
        assert!(*version <= 5, "{fixture:?}");
        assert_eq!(*new_version, 6);
        for field in ["layouts", "activeLayouts", "actions", "icons"] {
            assert!(
                new_document.get(field).is_none(),
                "{field} is still in the document"
            );
        }
        // What the old document said, as this build reads it.
        let mut expected: deckpilot_core::Profile =
            serde_json::from_value(document.clone()).unwrap();
        let loaded = store.load_profile(id.parse().unwrap()).unwrap().unwrap();
        expected.projects.clone_from(&loaded.projects);
        expected.default_project = loaded.default_project;
        // Migration 11 gave folder pages their Back setting, nothing else.
        with_folder_backs(&mut expected.layouts);
        // An active layout that does not exist, or is for another model,
        // had no effect and is not kept.
        let kept = expected.layouts.clone();
        expected
            .active_layouts
            .retain(|model, layout| kept.iter().any(|l| l.id == *layout && &l.model == model));
        assert_eq!(loaded, expected, "{fixture:?}: profile {name}");
        layouts += expected.layouts.len();
        for layout in &expected.layouts {
            let users = store.layout_users(layout.id).unwrap();
            assert_eq!(users.len(), 1, "{fixture:?}: {}", layout.name);
            assert_eq!(users[0].profile_id.to_string(), *id);
        }
    }
    assert!(layouts > 0, "{fixture:?} has no layouts");
    assert_eq!(store.shared_layouts().unwrap().len(), layouts);
    assert_eq!(store.device_layouts().unwrap().len(), 0);
    // Nothing needed a new identifier.
    assert!(
        store
            .migration_notes()
            .unwrap()
            .iter()
            .all(|n| n.schema_version != 10)
    );
}

#[test]
fn a_failed_upgrade_changes_nothing_and_the_next_start_succeeds() {
    for (fixture, point) in inside_the_transaction() {
        let copy = copy(fixture);
        let original = dump(&raw(&copy.database(), &copy.key));
        let failed = failing_at(point, || copy.open());
        assert!(
            matches!(&failed, Err(StorageError::Invalid(m)) if m.contains("injected")),
            "{point:?}: {failed:?}"
        );
        assert_untouched(&copy, &original);
        // The backup made before the upgrade is complete and restorable.
        let backups = copy.backup_files();
        assert_eq!(backups.len(), 1, "{point:?}: {backups:?}");
        assert_backup_of(&copy, &backups[0], &original);

        assert_next_start_upgrades(&copy);
        assert_eq!(copy.backup_files().len(), 2);
    }
}

#[test]
fn a_backup_that_cannot_be_verified_is_removed_and_nothing_is_upgraded() {
    for fixture in FIXTURES {
        backup_that_cannot_be_verified(fixture);
    }
}

fn backup_that_cannot_be_verified(fixture: Fixture) {
    let copy = copy(fixture);
    let original = dump(&raw(&copy.database(), &copy.key));
    let failed = failing_at(Failpoint::Backup, || copy.open());
    assert!(
        matches!(failed, Err(StorageError::Invalid(_))),
        "{failed:?}"
    );
    assert_untouched(&copy, &original);
    assert_eq!(copy.backup_files(), Vec::<String>::new());
    assert_next_start_upgrades(&copy);
    assert_eq!(copy.backup_files().len(), 1);
}

/// Run by [`a_killed_upgrade_is_rolled_back`] in a child process that
/// aborts at the failpoint named in [`ABORT_AT_ENV`].
#[test]
#[ignore = "runs in a child process of a_killed_upgrade_is_rolled_back"]
fn child_upgrade() {
    let Ok(database) = std::env::var(CHILD_DATABASE_ENV) else {
        return;
    };
    let key = Vault::new(&database)
        .unlock(&Password::new(PASSWORD))
        .unwrap();
    let opened = SqliteStore::open(&database, &Encryption::Key(key));
    panic!("the failpoint was not reached: {opened:?}");
}

/// Upgrades `copy` in a child process that aborts at `point`.
fn kill_upgrade_at(copy: &Copy, point: Failpoint) {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "upgrade_tests::child_upgrade",
            "--ignored",
            "--test-threads=1",
        ])
        .env(ABORT_AT_ENV, format!("{point:?}"))
        .env(CHILD_DATABASE_ENV, copy.database())
        .output()
        .unwrap();
    // Aborted, not finished and not a failed assertion (exit code 101).
    assert!(
        !output.status.success() && output.status.code() != Some(101),
        "{point:?}: {:?}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn a_killed_upgrade_is_rolled_back() {
    let points = FIXTURES
        .into_iter()
        .map(|fixture| (fixture, Failpoint::Backup))
        .chain(inside_the_transaction());
    for (fixture, point) in points {
        let copy = copy(fixture);
        let original = dump(&raw(&copy.database(), &copy.key));
        kill_upgrade_at(&copy, point);

        assert_untouched(&copy, &original);
        let backups = copy.backup_files();
        if point == Failpoint::Backup {
            // The unverified copy is left under its temporary name only.
            assert!(
                backups.iter().all(|name| name.contains(".db.partial")),
                "{backups:?}"
            );
        } else {
            assert_eq!(backups.len(), 1, "{point:?}: {backups:?}");
            assert_backup_of(&copy, &backups[0], &original);
        }

        assert_next_start_upgrades(&copy);
        let expected = if point == Failpoint::Backup { 1 } else { 2 };
        assert_eq!(copy.backup_files().len(), expected, "{point:?}");
    }
}

/// `result` of the newest `migration_history` row, read without opening the
/// database through DeckPilot.
fn last_result(copy: &Copy) -> String {
    raw(&copy.database(), &copy.key)
        .query_row(
            "SELECT result FROM migration_history ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

/// The upgrade was committed, but the integrity check that follows failed.
/// The database stays upgraded and marked unverified; every start checks it
/// again and refuses it, naming the backup, until a check passes. It is
/// never used unchecked, and nothing is upgraded or backed up again.
#[test]
fn a_failed_check_after_the_commit_refuses_the_database_until_it_passes() {
    for fixture in FIXTURES {
        failed_check_after_the_commit(fixture);
    }
}

fn failed_check_after_the_commit(fixture: Fixture) {
    let copy = copy(fixture);
    let original = dump(&raw(&copy.database(), &copy.key));
    let failed = failing_at(Failpoint::Verify, || copy.open());
    let Err(StorageError::MigrationFailed {
        backup: Some(backup),
        ..
    }) = failed
    else {
        panic!("{failed:?}");
    };
    let backups = copy.backup_files();
    assert_eq!(backups.len(), 1);
    assert_eq!(copy.backup(&backups[0]).display().to_string(), backup);
    assert_backup_of(&copy, &backups[0], &original);
    let upgraded = dump(&raw(&copy.database(), &copy.key));
    assert_eq!(upgraded.version, CURRENT);
    assert_eq!(last_result(&copy), "unverified");

    // The next start checks again; while the check fails, the database is
    // refused the same way and left exactly as it is.
    for _ in 0..2 {
        let refused = failing_at(Failpoint::Verify, || copy.open());
        assert!(
            matches!(&refused, Err(StorageError::MigrationFailed { backup: Some(b), .. }) if *b == backup),
            "{refused:?}"
        );
        assert!(
            dump(&raw(&copy.database(), &copy.key)) == upgraded,
            "a refused start changed the database"
        );
        assert_eq!(copy.backup_files(), backups);
    }

    // Once a check passes, the upgrade is recorded as verified, without
    // upgrading or backing up again.
    let store = copy.open().unwrap();
    let history = store.migration_history().unwrap();
    assert_eq!(
        history.len(),
        original.tables["migration_history"].1.len() + 1
    );
    let last = history.last().unwrap();
    assert_eq!(
        (last.from_version, last.to_version),
        (fixture.version, CURRENT)
    );
    assert_eq!(last.result, "ok");
    drop(store);
    assert_eq!(copy.backup_files(), backups);
    copy.open().unwrap();
}

#[test]
fn the_backup_named_by_a_failed_check_restores_the_previous_state() {
    for fixture in FIXTURES {
        backup_named_by_a_failed_check_restores(fixture);
    }
}

fn backup_named_by_a_failed_check_restores(fixture: Fixture) {
    let copy = copy(fixture);
    let original = dump(&raw(&copy.database(), &copy.key));
    let failed = failing_at(Failpoint::Verify, || copy.open());
    let Err(StorageError::MigrationFailed {
        backup: Some(backup),
        ..
    }) = failed
    else {
        panic!("{failed:?}");
    };
    // Restoring, as documented: the backup replaces the database and its
    // side files, which belong to the upgraded database.
    std::fs::copy(&backup, copy.database()).unwrap();
    for side in ["deckpilot.db-wal", "deckpilot.db-shm"] {
        let _ = std::fs::remove_file(copy.dir.join(side));
    }
    let restored = dump(&raw(&copy.database(), &copy.key));
    assert!(restored == original, "the restored database differs");
    assert_next_start_upgrades(&copy);
}

#[test]
fn a_process_killed_before_the_check_is_verified_on_the_next_start() {
    for fixture in FIXTURES {
        let copy = copy(fixture);
        kill_upgrade_at(&copy, Failpoint::Verify);
        // Committed, but never checked.
        assert_eq!(dump(&raw(&copy.database(), &copy.key)).version, CURRENT);
        assert_eq!(last_result(&copy), "unverified");
        assert_eq!(copy.backup_files().len(), 1);

        assert_next_start_upgrades(&copy);
        assert_eq!(last_result(&copy), "ok");
        assert_eq!(copy.backup_files().len(), 1);
    }
}

/// Gestures (`docs/gestures-and-work-session.md`, section 3.3): every
/// binding of a released version decodes unchanged and stays a raw press,
/// which fires at once; nothing is converted to a gesture.
#[test]
fn bindings_of_released_versions_stay_raw_and_unchanged() {
    use crate::ConfigStore;
    use deckpilot_core::{BindingTarget, Trigger};

    for fixture in FIXTURES {
        let copy = copy(fixture);
        let documents = profile_documents(&raw(&copy.database(), &copy.key));
        let store = copy.open().unwrap();
        let mut bindings = 0;
        let mut presses = 0;
        for summary in store.list_profiles().unwrap() {
            let profile = store.load_profile(summary.id).unwrap().unwrap();
            // As the released version stored it, before the upgrade.
            let stored = &documents
                .iter()
                .find(|(id, ..)| *id == summary.id.to_string())
                .unwrap()
                .4;
            // Unchanged but for the folder Back setting of migration 11.
            let mut expected: Vec<deckpilot_core::DeviceLayout> =
                serde_json::from_value(stored["layouts"].clone()).unwrap();
            with_folder_backs(&mut expected);
            assert_eq!(
                serde_json::to_value(&profile.layouts).unwrap(),
                serde_json::to_value(&expected).unwrap(),
                "{fixture:?}"
            );
            for page in profile.layouts.iter().flat_map(|l| &l.pages) {
                assert_eq!(page.gestures, []);
                for binding in &page.bindings {
                    bindings += 1;
                    assert_eq!(binding.trigger.gesture(), None, "{fixture:?}");
                    presses += usize::from(binding.trigger == Trigger::Press);
                    assert!(!page.bound_gestures(binding.control).any());
                    if let BindingTarget::Action { overrides, .. } = &binding.target {
                        assert_eq!(*overrides, deckpilot_core::ActionParameters::new());
                    }
                }
            }
        }
        assert!(bindings >= 10, "{fixture:?}: {bindings} bindings");
        assert!(presses >= 10, "{fixture:?}: {presses} presses");
    }
}

mod managed_layouts;
mod repositories;

/// What migrations 20 and 21 add, undone: the database as schema 19 left
/// it.
const UNDO_20: &str = "ALTER TABLE work_session_settings DROP COLUMN confirm_window_ms; \
     ALTER TABLE work_session_settings DROP COLUMN count_from; \
     ALTER TABLE work_session_settings DROP COLUMN verify_gesture; \
     DROP TABLE workflow_revisions; DROP TABLE workflow_trigger_events; \
     ALTER TABLE workflow_waiting_runs DROP COLUMN revision; \
     ALTER TABLE workflow_waiting_runs DROP COLUMN phase; \
     ALTER TABLE workflow_waiting_runs DROP COLUMN event_source;";

fn two_workflows() -> deckpilot_core::Profile {
    let mut profile = deckpilot_core::Profile::new("Work");
    profile
        .workflows
        .push(deckpilot_core::Workflow::new("After Meeting"));
    let mut scrum = deckpilot_core::Workflow::new("Daily Scrum");
    scrum.enabled = false;
    profile.workflows.push(scrum);
    profile
}

/// Migration 20 publishes revision 1 of every workflow, with the version
/// of the definition the profile holds; the profile does not change, and a
/// published revision never changes.
#[test]
fn schema_20_seeds_revision_one_per_workflow() {
    use crate::ConfigStore;
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .connection()
        .execute_batch(&format!("{UNDO_20} PRAGMA user_version = 19;"))
        .unwrap();
    let profile = two_workflows();
    store.save_profile(&profile).unwrap();
    let before = store.load_profile(profile.id).unwrap().unwrap();
    store.migrate().unwrap();
    assert_eq!(store.schema_version().unwrap(), CURRENT);
    assert_eq!(store.load_profile(profile.id).unwrap().unwrap(), before);
    for workflow in &profile.workflows {
        let revisions = store.workflow_revisions(profile.id, workflow.id).unwrap();
        assert_eq!(revisions.len(), 1, "{}", workflow.name);
        let first = &revisions[0];
        assert_eq!((first.revision, first.published), (1, true));
        assert_eq!(
            first.definition_version,
            crate::workflow_revisions::revision_version(workflow)
        );
    }
    assert!(
        store
            .connection()
            .execute("UPDATE workflow_revisions SET definition = '{}'", [])
            .is_err(),
        "published revisions are immutable"
    );
    // Saving the profile unchanged publishes nothing.
    store.save_profile(&before).unwrap();
    assert_eq!(
        store
            .head_revision(profile.id, profile.workflows[0].id)
            .unwrap(),
        Some(1)
    );
}

/// Stores of schema 18 (before project variables) and 19 upgrade to 20: a
/// paused run of before is kept as paused, without a revision.
#[test]
fn schema_20_upgrade_from_18_and_19() {
    use crate::ConfigStore;
    use crate::waiting_runs::RunPhase;
    for from in [18, 19] {
        let store = SqliteStore::open_in_memory().unwrap();
        let mut undo = UNDO_20.to_owned();
        if from == 18 {
            undo.push_str(" DROP TABLE project_variable_values; DROP TABLE project_variables;");
        }
        store
            .connection()
            .execute_batch(&format!("{undo} PRAGMA user_version = {from};"))
            .unwrap();
        let profile = two_workflows();
        store.save_profile(&profile).unwrap();
        let execution = deckpilot_core::ExecutionId::new();
        let snapshot = serde_json::json!({
            "version": 2, "elapsedMs": 12,
            "initial": { "profileId": profile.id.to_string(), "projectId": null },
            "taken": {}, "contexts": {}, "variables": {}, "initialVariables": {},
            "outputs": {}, "reports": [], "waiting": {}
        });
        store
            .connection()
            .execute(
                "INSERT INTO workflow_waiting_runs (execution_id, profile_id, workflow_id,
                    definition_version, definition, snapshot, meta, due_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'v', ?4, ?5, '{}', NULL, 1, 1)",
                rusqlite::params![
                    execution.to_string(),
                    profile.id.to_string(),
                    profile.workflows[0].id.to_string(),
                    serde_json::to_string(&profile.workflows[0]).unwrap(),
                    snapshot.to_string(),
                ],
            )
            .unwrap();
        store.migrate().unwrap();
        assert_eq!(store.schema_version().unwrap(), CURRENT, "from {from}");
        let run = store.waiting_run(execution).unwrap().unwrap();
        assert_eq!(
            (run.revision, run.phase, run.event_source),
            (None, RunPhase::Paused, None)
        );
        assert_eq!(store.waiting_run_count(profile.id).unwrap(), 1);
        assert_eq!(
            store
                .head_revision(profile.id, profile.workflows[1].id)
                .unwrap(),
            Some(1)
        );
        assert!(
            store
                .first_trigger_event("scope", "occurrence", 60_000, 0)
                .unwrap()
        );
    }
}
