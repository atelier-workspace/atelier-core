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
//! The steps list ([`STEPS`]) is empty until the first format change after
//! the first release. A step that converts encoded rows keeps frozen
//! copies of the old types it reads, in its own module here, used nowhere
//! else.
//!
//! What upgrading does not do (it belongs to opening a workspace): the
//! backup made before the upgrade, and showing the progress.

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
/// Equal to [`SCHEMA_VERSION`] until the first release candidate
/// (`v0.1.0-rc.1`) is tagged; never changed after that.
pub const FIRST_RELEASED_SCHEMA_VERSION: u32 = SCHEMA_VERSION;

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
    /// Turns the database into layout `from + 1`. An error cancels the
    /// whole upgrade.
    pub(crate) run: fn(&Transaction<'_>) -> Result<(), StoreError>,
}

/// Every step, in order: the first reads [`FIRST_RELEASED_SCHEMA_VERSION`],
/// the last writes [`SCHEMA_VERSION`].
pub(crate) const STEPS: &[MigrationStep] = &[];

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
/// Settings › About.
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
    let mut rows = vec![
        ("written_by_version", APP_VERSION),
        ("upgraded_at", upgraded_at.as_str()),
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
            DocumentKind::Whiteboard => decode_whiteboard(&content).map(|_| ()),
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
        run: |transaction| record_step(transaction, ONE_BEFORE),
    };
    const RECORD_TWO_BEFORE: MigrationStep = MigrationStep {
        from: TWO_BEFORE,
        run: |transaction| record_step(transaction, TWO_BEFORE),
    };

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
