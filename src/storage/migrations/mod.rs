//! Upgrading a workspace saved by an older release (ADR 0037).
//!
//! The workspace's version is its layout version ([`SCHEMA_VERSION`]):
//! any change to a table or to an encoded shape (page, whiteboard,
//! property values, settings) raises it. Each raise comes with one
//! [`MigrationStep`] that turns a database of the previous layout into
//! one of the new layout. [`upgrade`] chains the steps a database needs,
//! from its layout to the current one, in **one transaction**: a crash or
//! a failing step leaves the database exactly as it was.
//!
//! Before the transaction commits, every saved document is read back with
//! the current decoders: an upgrade that would leave a document this build
//! can't read is cancelled.
//!
//! Layouts older than [`FIRST_RELEASED_SCHEMA_VERSION`] were never
//! released: they are refused, not upgraded (ADR 0009).
//!
//! The steps are listed in [`STEPS`]. A step that converts encoded rows keeps frozen
//! copies of the old types it reads, in its own module here, used nowhere
//! else.
//!
//! Each step also says whether it **keeps older readers** (ADR 0039): a
//! step that only adds tables, columns or rows does, so an older Atelier
//! can still read the upgraded workspace, read-only; a step that changes
//! an encoded shape or removes anything doesn't. The database keeps, in
//! its `meta` row `readable_from_layout`, the oldest layout whose app can
//! still read it ([`readable_from_layout`]).
//!
//! What upgrading does not do (it belongs to opening a workspace): the
//! backup made before the upgrade, and showing the progress.

mod layout_12;
mod layout_13;
mod layout_14;
mod layout_15;
mod layout_16;
mod layout_17;
mod layout_18;
mod layout_19;
mod layout_20;
mod layout_21;
mod layout_22;
mod layout_23;
mod layout_24;
mod layout_25;
mod layout_26;

use std::time::SystemTime;

use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use super::sqlite::{
    SCHEMA_VERSION, database_error, document_id_from_bytes, kind_from_name, layout_version,
    meta_text_row,
};
use super::{decode_page, decode_property_values, decode_whiteboard};
use crate::workspace::{DocumentKind, StoreError, settings_from_bytes, time_to_text};

/// The layout version of the first release of Atelier: the oldest
/// database this build upgrades. Older ones come from prototypes and are
/// refused ([`StoreError::OlderPrototypeDatabase`]).
///
/// Layout 11 is the one of Atelier 0.0.6, whose workspaces are upgraded
/// (an exception to ADR 0009, see ADR 0055); never changed again.
pub const FIRST_RELEASED_SCHEMA_VERSION: u32 = 11;

/// The version of Atelier written in the `meta` rows `created_by_version`
/// (a new database) and `written_by_version` (after an upgrade), so an
/// older app can say which version upgraded the workspace it refuses, and
/// Settings can say where the workspace comes from. The core and the app
/// share their version number (`scripts/release.sh` checks it).
pub(crate) const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// One step of an upgrade: turns a database of layout `from` into one of
/// layout `from + 1`.
///
/// `run` gets the upgrade's open transaction. It changes the tables and
/// rewrites the encoded rows it must, and recomputes what is derived from
/// them (the `pages` columns, the search index). It never commits: the
/// whole upgrade commits at once, after the last step.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MigrationStep {
    /// The layout this step reads.
    pub(crate) from: u32,
    /// Whether an app of layout `from` can still read what this step
    /// leaves: true only for a step that adds tables, columns or rows,
    /// and leaves every table, column and row that existed as it was. A
    /// test checks it on every golden workspace
    /// (`every_step_that_keeps_older_readers_leaves_every_row_as_it_was`).
    pub(crate) keeps_older_readers: bool,
    /// Turns the database into layout `from + 1`. An error cancels the
    /// whole upgrade.
    pub(crate) run: fn(&Transaction<'_>) -> Result<(), StoreError>,
}

/// Every step, in order: the first reads [`FIRST_RELEASED_SCHEMA_VERSION`],
/// the last writes [`SCHEMA_VERSION`].
pub(crate) const STEPS: &[MigrationStep] = &[
    MigrationStep {
        from: 11,
        keeps_older_readers: false,
        run: layout_12::run,
    },
    MigrationStep {
        from: 12,
        keeps_older_readers: true,
        run: layout_13::run,
    },
    MigrationStep {
        from: 13,
        keeps_older_readers: false,
        run: layout_14::run,
    },
    MigrationStep {
        from: 14,
        keeps_older_readers: false,
        run: layout_15::run,
    },
    MigrationStep {
        from: 15,
        keeps_older_readers: false,
        run: layout_16::run,
    },
    MigrationStep {
        from: 16,
        keeps_older_readers: true,
        run: layout_17::run,
    },
    MigrationStep {
        from: 17,
        keeps_older_readers: false,
        run: layout_18::run,
    },
    MigrationStep {
        from: 18,
        keeps_older_readers: true,
        run: layout_19::run,
    },
    MigrationStep {
        from: 19,
        keeps_older_readers: true,
        run: layout_20::run,
    },
    MigrationStep {
        from: 20,
        keeps_older_readers: true,
        run: layout_21::run,
    },
    MigrationStep {
        from: 21,
        keeps_older_readers: true,
        run: layout_22::run,
    },
    MigrationStep {
        from: 22,
        keeps_older_readers: true,
        run: layout_23::run,
    },
    MigrationStep {
        from: 23,
        keeps_older_readers: false,
        run: layout_24::run,
    },
    MigrationStep {
        from: 24,
        keeps_older_readers: false,
        run: layout_25::run,
    },
    MigrationStep {
        from: 25,
        keeps_older_readers: false,
        run: layout_26::run,
    },
];

/// The name of the `meta` row that says which layouts can still read the
/// database (ADR 0039).
pub(crate) const READABLE_FROM_LAYOUT_ROW: &str = "readable_from_layout";

/// The oldest layout whose app can still read a database of layout
/// `layout`, read-only: going back from `layout`, as long as the step
/// that led to it keeps older readers. `layout` itself when its last step
/// doesn't (or there is none).
///
/// It depends on the layout alone, not on the database's history: a
/// workspace created at a layout and one upgraded to it are the same.
pub(crate) fn readable_from_layout(steps: &[MigrationStep], layout: u32) -> u32 {
    let mut readable_from = layout;
    while let Some(step) = steps
        .iter()
        .find(|step| step.from.checked_add(1) == Some(readable_from))
    {
        if !step.keeps_older_readers {
            break;
        }
        readable_from = step.from;
    }
    readable_from
}

/// Which layouts opening a workspace upgrades, and with which steps.
///
/// The app always uses [`UpgradePlan::RELEASED`]. The tests give an older
/// first layout and steps of their own, to open a workspace that needs an
/// upgrade before any release exists.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UpgradePlan {
    /// The oldest layout upgraded; older ones are refused as prototypes.
    pub(crate) oldest_layout: u32,
    /// The steps from `oldest_layout` to [`SCHEMA_VERSION`].
    pub(crate) steps: &'static [MigrationStep],
}

impl UpgradePlan {
    /// The released layouts and their steps.
    pub(crate) const RELEASED: UpgradePlan = UpgradePlan {
        oldest_layout: FIRST_RELEASED_SCHEMA_VERSION,
        steps: STEPS,
    };

    /// Whether a database of layout `layout` must be upgraded before it
    /// opens.
    pub(crate) fn needs_upgrade(&self, layout: u32) -> bool {
        (self.oldest_layout..SCHEMA_VERSION).contains(&layout)
    }
}

/// Upgrades the database of `connection` to layout `target`, running
/// `steps` one after the other in one transaction. Returns the layout it
/// started from. The same transaction writes which version of Atelier did
/// it, which one wrote the database before, and when (`now`), for
/// Settings › About, and which older layouts can still read it
/// ([`readable_from_layout`]).
///
/// The app passes [`STEPS`] and [`SCHEMA_VERSION`]; the tests pass steps of
/// their own. Does nothing if the database is already at `target`.
///
/// Fails, leaving the database as it was, when:
/// - the database is newer than `target` ([`StoreError::NewerDatabase`]);
/// - no step reads one of the layouts on the way (a bug of this build);
/// - a step fails;
/// - a document can't be read back once every step ran
///   ([`StoreError::DamagedPage`] or [`StoreError::DamagedIndex`]).
pub(crate) fn upgrade(
    connection: &mut Connection,
    steps: &[MigrationStep],
    target: u32,
    now: SystemTime,
) -> Result<u32, StoreError> {
    let found = layout_version(connection)?;
    if found > target {
        return Err(StoreError::NewerDatabase {
            found,
            supported: target,
            written_by: super::sqlite::written_by_version(connection),
        });
    }
    if found == target {
        return Ok(found);
    }
    // IMMEDIATE: takes the write lock at once, so nothing else writes
    // between the steps and the commit.
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(database_error)?;
    for layout in found..target {
        let step = steps
            .iter()
            .find(|step| step.from == layout)
            .ok_or_else(|| {
                StoreError::Database(format!(
                    "this version of Atelier has no upgrade from layout {layout}"
                ))
            })?;
        (step.run)(&transaction)?;
    }
    read_every_document(&transaction)?;
    transaction
        .pragma_update(None, "user_version", target)
        .map_err(database_error)?;
    // The version that wrote it before: the last one that upgraded it, or
    // the one that created it.
    let previous_version = match meta_text_row(&transaction, "written_by_version")? {
        Some(version) => Some(version),
        None => meta_text_row(&transaction, "created_by_version")?,
    };
    let upgraded_at = time_to_text(now);
    let readable_from = readable_from_layout(steps, target).to_string();
    let mut rows = vec![
        ("written_by_version", APP_VERSION),
        ("upgraded_at", upgraded_at.as_str()),
        (READABLE_FROM_LAYOUT_ROW, readable_from.as_str()),
    ];
    match &previous_version {
        Some(version) => rows.push(("upgraded_from_version", version.as_str())),
        None => {
            transaction
                .execute("DELETE FROM meta WHERE name = 'upgraded_from_version'", [])
                .map_err(database_error)?;
        }
    }
    for (name, value) in rows {
        transaction
            .execute(
                "INSERT INTO meta (name, value) VALUES (?1, ?2)
                 ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                params![name, value.as_bytes()],
            )
            .map_err(database_error)?;
    }
    // Dropping the transaction without this commit rolls everything back.
    transaction.commit().map_err(database_error)?;
    Ok(found)
}

/// Reads back every encoded row with this build's decoders: the content of
/// every document, every page's property values, the settings. The first
/// one that fails is reported.
fn read_every_document(connection: &Connection) -> Result<(), StoreError> {
    let mut contents = connection
        .prepare(
            "SELECT page_content.id, pages.kind, page_content.content \
             FROM page_content JOIN pages ON pages.id = page_content.id",
        )
        .map_err(database_error)?;
    let mut rows = contents.query([]).map_err(database_error)?;
    while let Some(row) = rows.next().map_err(database_error)? {
        let id_bytes: Vec<u8> = row.get(0).map_err(database_error)?;
        let kind_name: String = row.get(1).map_err(database_error)?;
        let content: Vec<u8> = row.get(2).map_err(database_error)?;
        let document_id = document_id_from_bytes(&id_bytes)?;
        let kind = kind_from_name(&kind_name).ok_or_else(|| {
            StoreError::DamagedIndex(format!("unknown kind of document `{kind_name}`"))
        })?;
        let decoded = match kind {
            DocumentKind::Whiteboard => {
                let strokes = super::sqlite::load_strokes(connection, document_id)?;
                decode_whiteboard(&content, strokes).map(|_| ())
            }
            DocumentKind::Page | DocumentKind::Database => decode_page(&content).map(|_| ()),
        };
        decoded.map_err(|error| StoreError::DamagedPage(document_id, error))?;
    }

    let mut values = connection
        .prepare("SELECT id, property_values FROM page_properties_values")
        .map_err(database_error)?;
    let mut rows = values.query([]).map_err(database_error)?;
    while let Some(row) = rows.next().map_err(database_error)? {
        let id_bytes: Vec<u8> = row.get(0).map_err(database_error)?;
        let encoded_values: Vec<u8> = row.get(1).map_err(database_error)?;
        let page_id = document_id_from_bytes(&id_bytes)?;
        decode_property_values(&encoded_values)
            .map_err(|error| StoreError::DamagedPage(page_id, error))?;
    }

    let settings: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'settings'",
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(database_error(other)),
        })?;
    if let Some(settings) = settings {
        settings_from_bytes(&settings)?;
    }
    Ok(())
}

#[cfg(test)]
mod crash_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Page;
    use crate::storage::SqlitePageStore;
    use crate::workspace::{PageStore, StoreChanges};
    use std::path::Path;

    /// A database with one page, saved by this build, then marked as being
    /// of layout `layout`: what an older release would have left, for the
    /// test steps below.
    fn database_at_layout(path: &Path, layout: u32) -> Connection {
        {
            let mut store = SqlitePageStore::open(path).unwrap();
            let page = Page::new("Kept across upgrades");
            store
                .save_changes(&StoreChanges {
                    saved_pages: vec![&page],
                    ..StoreChanges::default()
                })
                .unwrap();
        }
        let connection = Connection::open(path).unwrap();
        connection
            .pragma_update(None, "user_version", layout)
            .unwrap();
        connection
    }

    /// [`database_at_layout`], without the tables layout `layout` didn't
    /// have yet: for the real steps, which create them.
    fn database_of_release_layout(path: &Path, layout: u32) -> Connection {
        let connection = database_at_layout(path, layout);
        if layout < 19 {
            connection
                .execute_batch("DROP TABLE crdt_snapshots; DROP TABLE crdt_updates;")
                .unwrap();
        }
        connection
    }

    /// The `meta` row `name`, as text.
    fn meta_text(connection: &Connection, name: &str) -> Option<String> {
        connection
            .query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| {
                row.get::<_, Vec<u8>>(0)
            })
            .ok()
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    /// A test step: appends `from` to the `meta` row `steps_run`, so a test
    /// sees which steps ran, and in which order.
    fn record_step(transaction: &Transaction<'_>, from: u32) -> Result<(), StoreError> {
        let before = meta_text(transaction, "steps_run").unwrap_or_default();
        transaction
            .execute(
                "INSERT INTO meta (name, value) VALUES ('steps_run', ?1)
                 ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                [format!("{before}{from};").into_bytes()],
            )
            .map(|_| ())
            .map_err(database_error)
    }

    const ONE_BEFORE: u32 = SCHEMA_VERSION - 1;
    const TWO_BEFORE: u32 = SCHEMA_VERSION - 2;

    const RECORD_ONE_BEFORE: MigrationStep = MigrationStep {
        from: ONE_BEFORE,
        keeps_older_readers: false,
        run: |transaction| record_step(transaction, ONE_BEFORE),
    };
    const RECORD_TWO_BEFORE: MigrationStep = MigrationStep {
        from: TWO_BEFORE,
        keeps_older_readers: false,
        run: |transaction| record_step(transaction, TWO_BEFORE),
    };

    /// A step from `from` that keeps older readers (or not), doing nothing.
    const fn step_from(from: u32, keeps_older_readers: bool) -> MigrationStep {
        MigrationStep {
            from,
            keeps_older_readers,
            run: |_| Ok(()),
        }
    }

    #[test]
    fn a_layout_is_readable_back_to_the_last_step_that_lost_older_readers() {
        let steps = [
            step_from(7, false),
            step_from(8, true),
            step_from(9, true),
            step_from(10, false),
            step_from(11, true),
        ];
        assert_eq!(readable_from_layout(&steps, 12), 11);
        assert_eq!(readable_from_layout(&steps, 11), 11, "10 → 11 lost them");
        assert_eq!(readable_from_layout(&steps, 10), 8);
        assert_eq!(readable_from_layout(&steps, 8), 8, "7 → 8 lost them");
        assert_eq!(readable_from_layout(&steps, 7), 7, "no step led to 7");
    }

    #[test]
    fn an_upgrade_says_which_older_layouts_can_read_the_database() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let keeping = MigrationStep {
            keeps_older_readers: true,
            ..RECORD_ONE_BEFORE
        };

        let mut connection = database_at_layout(&path, ONE_BEFORE);
        upgrade(
            &mut connection,
            &[keeping],
            SCHEMA_VERSION,
            SystemTime::now(),
        )
        .unwrap();
        assert_eq!(
            meta_text(&connection, READABLE_FROM_LAYOUT_ROW),
            Some(ONE_BEFORE.to_string())
        );

        let mut connection = database_at_layout(&path, ONE_BEFORE);
        upgrade(
            &mut connection,
            &[RECORD_ONE_BEFORE],
            SCHEMA_VERSION,
            SystemTime::now(),
        )
        .unwrap();
        assert_eq!(
            meta_text(&connection, READABLE_FROM_LAYOUT_ROW),
            Some(SCHEMA_VERSION.to_string())
        );
    }

    // --- Steps that keep older readers -------------------------------------

    /// Every table of a database: its columns, and its rows as text (each
    /// value as `{:?}` prints it), sorted. Includes the tables of the
    /// search index, which an older app reads too.
    #[derive(Debug, PartialEq)]
    struct TableSnapshot {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    }

    fn snapshot(connection: &Connection) -> std::collections::BTreeMap<String, TableSnapshot> {
        let mut names = connection
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' \
                 AND name NOT LIKE 'sqlite_%' AND sql NOT LIKE 'CREATE VIRTUAL%'",
            )
            .unwrap();
        let table_names: Vec<String> = names
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        table_names
            .into_iter()
            .map(|table| {
                let mut statement = connection
                    .prepare(&format!("SELECT * FROM \"{table}\""))
                    .unwrap();
                let columns: Vec<String> = statement.column_names().map(str::to_string).collect();
                let mut rows: Vec<Vec<String>> = statement
                    .query_map([], |row| {
                        (0..columns.len())
                            .map(|index| {
                                row.get::<_, rusqlite::types::Value>(index)
                                    .map(|value| format!("{value:?}"))
                            })
                            .collect()
                    })
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                rows.sort();
                (table, TableSnapshot { columns, rows })
            })
            .collect()
    }

    /// Checks that `after` keeps everything of `before`: every table, every
    /// column, and every row with the same values in the old columns. New
    /// tables, columns and rows are allowed. Says what was lost, if any.
    fn older_readers_kept(
        before: &std::collections::BTreeMap<String, TableSnapshot>,
        after: &std::collections::BTreeMap<String, TableSnapshot>,
    ) -> Result<(), String> {
        for (table, old) in before {
            let Some(new) = after.get(table) else {
                return Err(format!("the table {table} is gone"));
            };
            let mut old_columns_in_new = Vec::new();
            for column in &old.columns {
                let Some(index) = new.columns.iter().position(|name| name == column) else {
                    return Err(format!("the column {table}.{column} is gone"));
                };
                old_columns_in_new.push(index);
            }
            let mut remaining: Vec<Vec<String>> = new
                .rows
                .iter()
                .map(|row| old_columns_in_new.iter().map(|&i| row[i].clone()).collect())
                .collect();
            for row in &old.rows {
                match remaining.iter().position(|candidate| candidate == row) {
                    Some(found) => {
                        remaining.swap_remove(found);
                    }
                    None => return Err(format!("a row of {table} changed or is gone: {row:?}")),
                }
            }
        }
        Ok(())
    }

    /// Runs `step` on `connection` in a transaction and checks, if it
    /// says it keeps older readers, that it does.
    fn run_and_check(connection: &mut Connection, step: &MigrationStep) -> Result<(), String> {
        let before = snapshot(connection);
        let transaction = connection.transaction().unwrap();
        (step.run)(&transaction).map_err(|error| error.to_string())?;
        transaction.commit().unwrap();
        if step.keeps_older_readers {
            older_readers_kept(&before, &snapshot(connection))?;
        }
        Ok(())
    }

    #[test]
    fn a_step_that_only_adds_keeps_older_readers() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), ONE_BEFORE);
        let adding = MigrationStep {
            from: ONE_BEFORE,
            keeps_older_readers: true,
            run: |transaction| {
                transaction
                    .execute_batch(
                        "ALTER TABLE pages ADD COLUMN colour TEXT; \
                         CREATE TABLE reminders (id BLOB PRIMARY KEY); \
                         INSERT INTO meta (name, value) VALUES ('new_row', x'01');",
                    )
                    .map_err(database_error)
            },
        };

        assert_eq!(run_and_check(&mut connection, &adding), Ok(()));
    }

    #[test]
    fn a_step_that_changes_a_row_while_claiming_to_keep_older_readers_is_caught() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), ONE_BEFORE);
        let changing = MigrationStep {
            from: ONE_BEFORE,
            keeps_older_readers: true,
            run: |transaction| {
                transaction
                    .execute("UPDATE pages SET title = 'Renamed'", [])
                    .map(|_| ())
                    .map_err(database_error)
            },
        };

        let result = run_and_check(&mut connection, &changing);

        assert!(
            matches!(&result, Err(reason) if reason.starts_with("a row of pages changed")),
            "{result:?}"
        );
    }

    #[test]
    fn a_step_that_removes_a_column_while_claiming_to_keep_older_readers_is_caught() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), ONE_BEFORE);
        let removing = MigrationStep {
            from: ONE_BEFORE,
            keeps_older_readers: true,
            run: |transaction| {
                transaction
                    .execute_batch("ALTER TABLE pages DROP COLUMN made_in_a_page")
                    .map_err(database_error)
            },
        };

        assert_eq!(
            run_and_check(&mut connection, &removing),
            Err("the column pages.made_in_a_page is gone".to_string())
        );
    }

    /// The golden workspaces (`tests/fixtures/workspaces/`, ADR 0037): one
    /// per release, with its test recovery phrase.
    fn golden_workspaces() -> Vec<std::path::PathBuf> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/workspaces");
        let Ok(entries) = std::fs::read_dir(folder) else {
            return Vec::new();
        };
        let mut folders: Vec<_> = entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_dir())
            .collect();
        folders.sort();
        folders
    }

    /// Every real step that says it keeps older readers is checked on the
    /// workspace each release left, as it is upgraded step by step. Until
    /// the first such step, nothing is checked.
    #[test]
    fn every_step_that_keeps_older_readers_leaves_every_row_as_it_was() {
        let temporary = tempfile::tempdir().unwrap();
        for golden in golden_workspaces() {
            let copy = temporary
                .path()
                .join(golden.file_name().unwrap())
                .with_extension("db");
            std::fs::copy(golden.join("workspace.db"), &copy).unwrap();
            let phrase_text = std::fs::read_to_string(golden.join("phrase.txt")).unwrap();
            let key = crate::crypto::RecoveryPhrase::parse(phrase_text.trim())
                .unwrap()
                .workspace_key()
                .unwrap();
            let mut connection = crate::storage::sqlite::connect_with_key(&copy, &key).unwrap();
            let found = layout_version(&connection).unwrap();
            for layout in found..SCHEMA_VERSION {
                let step = STEPS
                    .iter()
                    .find(|step| step.from == layout)
                    .expect("every layout has its step");
                if let Err(reason) = run_and_check(&mut connection, step) {
                    panic!(
                        "{}: the step from layout {layout} says it keeps older readers, \
                         but {reason}",
                        golden.display()
                    );
                }
            }
        }
    }

    #[test]
    fn the_steps_lead_from_the_first_release_to_the_current_layout() {
        let froms: Vec<u32> = STEPS.iter().map(|step| step.from).collect();
        let expected: Vec<u32> = (FIRST_RELEASED_SCHEMA_VERSION..SCHEMA_VERSION).collect();
        assert_eq!(froms, expected);
    }

    #[test]
    fn an_upgrade_runs_its_step_and_raises_the_layout() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), ONE_BEFORE);

        let found = upgrade(
            &mut connection,
            &[RECORD_ONE_BEFORE],
            SCHEMA_VERSION,
            SystemTime::now(),
        );

        assert_eq!(found, Ok(ONE_BEFORE));
        assert_eq!(layout_version(&connection), Ok(SCHEMA_VERSION));
        assert_eq!(
            meta_text(&connection, "steps_run").as_deref(),
            Some(format!("{ONE_BEFORE};").as_str())
        );
        assert_eq!(
            meta_text(&connection, "written_by_version").as_deref(),
            Some(APP_VERSION)
        );
    }

    /// Sets the `meta` row `name` to `value`.
    fn set_meta(connection: &Connection, name: &str, value: &str) {
        connection
            .execute(
                "INSERT INTO meta (name, value) VALUES (?1, ?2)
                 ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                params![name, value.as_bytes()],
            )
            .unwrap();
    }

    #[test]
    fn an_upgrade_writes_which_version_did_it_from_which_and_when() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let mut connection = database_at_layout(&path, ONE_BEFORE);
        set_meta(&connection, "created_by_version", "0.1.0");
        let now = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_797_249_600);

        upgrade(&mut connection, &[RECORD_ONE_BEFORE], SCHEMA_VERSION, now).unwrap();
        drop(connection);

        let store = SqlitePageStore::open(&path).unwrap();
        let versions = store.load_versions().unwrap();
        assert_eq!(versions.format, SCHEMA_VERSION);
        assert_eq!(versions.created_by.as_deref(), Some("0.1.0"));
        let upgrade = versions.last_upgrade.expect("the upgrade is written down");
        assert_eq!(upgrade.by, APP_VERSION);
        assert_eq!(upgrade.from.as_deref(), Some("0.1.0"), "the creator, then");
        assert_eq!(upgrade.at, Some(now));
    }

    #[test]
    fn a_second_upgrade_comes_from_the_version_of_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), ONE_BEFORE);
        set_meta(&connection, "created_by_version", "0.1.0");
        set_meta(&connection, "written_by_version", "0.2.0");

        upgrade(
            &mut connection,
            &[RECORD_ONE_BEFORE],
            SCHEMA_VERSION,
            SystemTime::now(),
        )
        .unwrap();

        assert_eq!(
            meta_text(&connection, "upgraded_from_version").as_deref(),
            Some("0.2.0")
        );
    }

    #[test]
    fn steps_are_chained_in_order_whatever_their_order_in_the_list() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), TWO_BEFORE);

        upgrade(
            &mut connection,
            &[RECORD_ONE_BEFORE, RECORD_TWO_BEFORE],
            SCHEMA_VERSION,
            SystemTime::now(),
        )
        .unwrap();

        assert_eq!(
            meta_text(&connection, "steps_run"),
            Some(format!("{TWO_BEFORE};{ONE_BEFORE};"))
        );
        assert_eq!(layout_version(&connection), Ok(SCHEMA_VERSION));
    }

    #[test]
    fn a_failing_step_leaves_the_database_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), TWO_BEFORE);
        let failing = MigrationStep {
            from: ONE_BEFORE,
            keeps_older_readers: false,
            run: |_| Err(StoreError::Database("the disk is full".to_string())),
        };

        let result = upgrade(
            &mut connection,
            &[RECORD_TWO_BEFORE, failing],
            SCHEMA_VERSION,
            SystemTime::now(),
        );

        assert_eq!(
            result,
            Err(StoreError::Database("the disk is full".to_string()))
        );
        // The first step's change was rolled back with the rest.
        assert_eq!(meta_text(&connection, "steps_run"), None);
        assert_eq!(meta_text(&connection, "written_by_version"), None);
        assert_eq!(layout_version(&connection), Ok(TWO_BEFORE));
    }

    #[test]
    fn an_upgrade_that_leaves_an_unreadable_page_is_cancelled() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), ONE_BEFORE);
        let content_before: Vec<u8> = connection
            .query_row("SELECT content FROM page_content", [], |row| row.get(0))
            .unwrap();
        let damaging = MigrationStep {
            from: ONE_BEFORE,
            keeps_older_readers: false,
            run: |transaction| {
                transaction
                    .execute("UPDATE page_content SET content = x'ffff00'", [])
                    .map(|_| ())
                    .map_err(database_error)
            },
        };

        let result = upgrade(
            &mut connection,
            &[damaging],
            SCHEMA_VERSION,
            SystemTime::now(),
        );

        assert!(matches!(result, Err(StoreError::DamagedPage(..))));
        let content_after: Vec<u8> = connection
            .query_row("SELECT content FROM page_content", [], |row| row.get(0))
            .unwrap();
        assert_eq!(content_after, content_before);
        assert_eq!(layout_version(&connection), Ok(ONE_BEFORE));
    }

    #[test]
    fn a_layout_with_no_step_is_reported_and_nothing_changes() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_at_layout(&folder.path().join("workspace.db"), TWO_BEFORE);

        // Only the second step: nothing reads TWO_BEFORE.
        let result = upgrade(
            &mut connection,
            &[RECORD_ONE_BEFORE],
            SCHEMA_VERSION,
            SystemTime::now(),
        );

        assert!(matches!(result, Err(StoreError::Database(_))));
        assert_eq!(layout_version(&connection), Ok(TWO_BEFORE));
        assert_eq!(meta_text(&connection, "steps_run"), None);
    }

    #[test]
    fn a_workspace_of_atelier_0_0_6_is_upgraded() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let mut connection = database_of_release_layout(&path, 11);
        // The helper makes the current tables: without what layouts 14,
        // 15 and 17 add.
        connection
            .execute_batch(
                "DROP TABLE whiteboard_strokes; ALTER TABLE pages DROP COLUMN connections;
                 ALTER TABLE pages DROP COLUMN scenes;
                 DROP TABLE page_versions; ALTER TABLE pages DROP COLUMN saved_at;
                 ALTER TABLE pages DROP COLUMN saved_by;",
            )
            .unwrap();
        // The values of a row without any, in format 2: no entry, then the
        // next edit order.
        connection
            .execute(
                "INSERT INTO page_properties_values (id, property_values)
                 SELECT id, ?1 FROM pages",
                [vec![2u8, 0, 0, 0]],
            )
            .unwrap();
        // The page, in format 16.
        let content = |connection: &Connection| -> Vec<u8> {
            connection
                .query_row("SELECT content FROM page_content", [], |row| row.get(0))
                .unwrap()
        };
        let page = decode_page(&content(&connection)).unwrap();
        connection
            .execute(
                "UPDATE page_content SET content = ?1",
                [layout_16::tests::old_bytes(&page)],
            )
            .unwrap();

        assert_eq!(
            upgrade(&mut connection, STEPS, SCHEMA_VERSION, SystemTime::now()),
            Ok(11)
        );
        assert_eq!(layout_version(&connection), Ok(SCHEMA_VERSION));
        let bytes: Vec<u8> = connection
            .query_row(
                "SELECT property_values FROM page_properties_values",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(decode_property_values(&bytes), Ok(Default::default()));
        assert_eq!(decode_page(&content(&connection)), Ok(page.clone()));
        assert_eq!(
            super::super::crdt_copies::load_page(&connection, page.id),
            Ok(Some(page)),
            "the Loro copy gives back the same page"
        );
    }

    /// The page in the database's one row of `page_content`.
    fn the_page_content(connection: &Connection) -> Vec<u8> {
        connection
            .query_row("SELECT content FROM page_content", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn a_layout_17_without_the_page_history_gets_it() {
        // Made by a development build of the linked images before they
        // met the page history: pages in the current format, no history.
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_of_release_layout(&folder.path().join("workspace.db"), 17);
        connection
            .execute_batch(
                "DROP TABLE page_versions; ALTER TABLE pages DROP COLUMN saved_at;
                 ALTER TABLE pages DROP COLUMN saved_by;",
            )
            .unwrap();
        let page = the_page_content(&connection);

        assert_eq!(
            upgrade(&mut connection, STEPS, SCHEMA_VERSION, SystemTime::now()),
            Ok(17)
        );
        assert_eq!(layout_version(&connection), Ok(SCHEMA_VERSION));
        let saved_at: i64 = connection
            .query_row("SELECT saved_at FROM pages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(saved_at, 0, "unknown: nothing archived");
        let versions: i64 = connection
            .query_row("SELECT count(*) FROM page_versions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(versions, 0);
        assert_eq!(the_page_content(&connection), page, "left alone");
    }

    #[test]
    fn a_layout_17_with_the_page_history_gets_its_pages_rewritten() {
        // Made by the page history before the linked images: pages in
        // format 17.
        let folder = tempfile::tempdir().unwrap();
        let mut connection = database_of_release_layout(&folder.path().join("workspace.db"), 17);
        let page = decode_page(&the_page_content(&connection)).unwrap();
        connection
            .execute(
                "UPDATE page_content SET content = ?1",
                [layout_18::tests::old_bytes(&page)],
            )
            .unwrap();

        assert_eq!(
            upgrade(&mut connection, STEPS, SCHEMA_VERSION, SystemTime::now()),
            Ok(17)
        );
        assert_eq!(decode_page(&the_page_content(&connection)), Ok(page));
    }

    #[test]
    fn a_current_database_is_not_touched() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection =
            database_at_layout(&folder.path().join("workspace.db"), SCHEMA_VERSION);

        assert_eq!(
            upgrade(
                &mut connection,
                &[RECORD_ONE_BEFORE],
                SCHEMA_VERSION,
                SystemTime::now()
            ),
            Ok(SCHEMA_VERSION)
        );
        assert_eq!(meta_text(&connection, "written_by_version"), None);
    }

    #[test]
    fn a_newer_database_is_refused_by_an_upgrade() {
        let folder = tempfile::tempdir().unwrap();
        let mut connection =
            database_at_layout(&folder.path().join("workspace.db"), SCHEMA_VERSION + 1);

        assert_eq!(
            upgrade(&mut connection, STEPS, SCHEMA_VERSION, SystemTime::now()),
            Err(StoreError::NewerDatabase {
                found: SCHEMA_VERSION + 1,
                supported: SCHEMA_VERSION,
                written_by: None,
            })
        );
    }
}
