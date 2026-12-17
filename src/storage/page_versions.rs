//! The `page_versions` table: the SQL side of the page history (ADR 0079).
//!
//! The rules (when a save archives the old content, which versions the
//! limits let go) are plain functions in `workspace::page_history`; this
//! module only reads and writes the rows, and copies the old content
//! inside SQLite, so archiving never decodes or encodes a page.

use rusqlite::{Connection, OptionalExtension, params};

use super::sqlite::database_error;
use crate::ids::DocumentId;
use crate::workspace::{
    Actor, StoreError, VersionId, VersionSummary, archives_old_content, versions_to_prune,
};
use crate::workspace::{PrunableVersion, SavedState};

/// The table of the versions, apart from the other tables so the upgrade
/// to layout 17 creates the same one.
pub(super) const CREATE_PAGE_VERSIONS: &str = "
    CREATE TABLE page_versions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        document BLOB NOT NULL,
        taken_at INTEGER NOT NULL,
        actor TEXT NOT NULL,
        name TEXT,
        content BLOB NOT NULL,
        property_values BLOB
    );
    CREATE INDEX page_versions_by_document ON page_versions (document, taken_at);
";

/// Called inside the save transaction, **before** a page's rows are
/// overwritten: archives its old content as a version when the rules say so
/// and the new content differs from it. `new_property_values` is empty for
/// a page without any.
pub(super) fn archive_before_overwrite(
    connection: &Connection,
    page_id: DocumentId,
    new_content: &[u8],
    new_property_values: &[u8],
    now: u64,
) -> Result<(), StoreError> {
    let id = page_id.0.as_bytes();
    let saved: Option<(i64, String, i64)> = connection
        .prepare_cached(
            "SELECT p.saved_at, p.saved_by, length(c.content)
             FROM pages p JOIN page_content c ON c.id = p.id
             WHERE p.id = ?1 AND p.kind != 'whiteboard'",
        )
        .map_err(database_error)?
        .query_row(params![id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()
        .map_err(database_error)?;
    let Some((saved_at, saved_by, content_size)) = saved else {
        return Ok(());
    };
    let latest_version_at: Option<i64> = connection
        .prepare_cached("SELECT max(taken_at) FROM page_versions WHERE document = ?1")
        .map_err(database_error)?
        .query_row(params![id], |row| row.get(0))
        .map_err(database_error)?;
    let old = SavedState {
        saved_at: u64::try_from(saved_at).unwrap_or(0),
        content_size: usize::try_from(content_size).unwrap_or(0),
        latest_version_at: latest_version_at.map(|seconds| u64::try_from(seconds).unwrap_or(0)),
    };
    if !archives_old_content(old, new_content.len(), now) {
        return Ok(());
    }
    // The copy happens inside SQLite, and only when something differs.
    let archived = connection
        .prepare_cached(
            "INSERT INTO page_versions (document, taken_at, actor, name, content, property_values)
             SELECT ?1, ?2, ?3, NULL, c.content,
                    (SELECT property_values FROM page_properties_values WHERE id = ?1)
             FROM page_content c
             WHERE c.id = ?1
               AND (c.content != ?4
                    OR coalesce((SELECT property_values FROM page_properties_values
                                 WHERE id = ?1), x'') != ?5)",
        )
        .map_err(database_error)?
        .execute(params![
            id,
            saved_at,
            saved_by,
            new_content,
            new_property_values
        ])
        .map_err(database_error)?;
    if archived > 0 {
        prune(connection, page_id, now)?;
    }
    Ok(())
}

/// Applies the history's limits to the versions of one page.
fn prune(connection: &Connection, page_id: DocumentId, now: u64) -> Result<(), StoreError> {
    let id = page_id.0.as_bytes();
    let versions: Vec<PrunableVersion> = connection
        .prepare_cached(
            "SELECT id, taken_at, name IS NOT NULL, length(content)
             FROM page_versions WHERE document = ?1",
        )
        .map_err(database_error)?
        .query_map(params![id], |row| {
            Ok(PrunableVersion {
                id: VersionId(row.get(0)?),
                taken_at: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                named: row.get(2)?,
                size_in_bytes: usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
            })
        })
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)?;
    let mut delete = connection
        .prepare_cached("DELETE FROM page_versions WHERE id = ?1")
        .map_err(database_error)?;
    for version_id in versions_to_prune(&versions, now) {
        delete
            .execute(params![version_id.0])
            .map_err(database_error)?;
    }
    Ok(())
}

/// Deletes every version of a document: it was deleted for good.
pub(super) fn remove_all(connection: &Connection, page_id: DocumentId) -> Result<(), StoreError> {
    connection
        .prepare_cached("DELETE FROM page_versions WHERE document = ?1")
        .map_err(database_error)?
        .execute(params![page_id.0.as_bytes()])
        .map_err(database_error)?;
    Ok(())
}

/// The versions of a page, newest first.
pub(super) fn list(
    connection: &Connection,
    page_id: DocumentId,
) -> Result<Vec<VersionSummary>, StoreError> {
    connection
        .prepare_cached(
            "SELECT id, taken_at, actor, name, length(content) FROM page_versions
             WHERE document = ?1 ORDER BY taken_at DESC, id DESC",
        )
        .map_err(database_error)?
        .query_map(params![page_id.0.as_bytes()], |row| {
            Ok(VersionSummary {
                id: VersionId(row.get(0)?),
                taken_at: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                actor: Actor::from_stored_text(&row.get::<_, String>(2)?),
                name: row.get(3)?,
                size_in_bytes: usize::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
            })
        })
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)
}

/// The saved bytes of a version: its content, and its property values if
/// it had any.
pub(super) struct VersionBytes {
    pub(super) content: Vec<u8>,
    pub(super) property_values: Option<Vec<u8>>,
}

/// Reads the saved bytes of a version.
pub(super) fn load_bytes(
    connection: &Connection,
    page_id: DocumentId,
    version_id: VersionId,
) -> Result<Option<VersionBytes>, StoreError> {
    connection
        .prepare_cached(
            "SELECT content, property_values FROM page_versions WHERE id = ?1 AND document = ?2",
        )
        .map_err(database_error)?
        .query_row(params![version_id.0, page_id.0.as_bytes()], |row| {
            Ok(VersionBytes {
                content: row.get(0)?,
                property_values: row.get(1)?,
            })
        })
        .optional()
        .map_err(database_error)
}

/// Makes a version of the page as it is saved now (`name`d or not), then
/// applies the limits. `Ok(None)` for a document that isn't a saved page.
pub(super) fn archive_current(
    connection: &Connection,
    page_id: DocumentId,
    name: Option<&str>,
    actor: &Actor,
    now: u64,
) -> Result<Option<VersionId>, StoreError> {
    let id = page_id.0.as_bytes();
    let taken_at = i64::try_from(now).unwrap_or(i64::MAX);
    let archived = connection
        .prepare_cached(
            "INSERT INTO page_versions (document, taken_at, actor, name, content, property_values)
             SELECT ?1, ?2, ?3, ?4, c.content,
                    (SELECT property_values FROM page_properties_values WHERE id = ?1)
             FROM page_content c JOIN pages p ON p.id = c.id
             WHERE c.id = ?1 AND p.kind != 'whiteboard'",
        )
        .map_err(database_error)?
        .execute(params![id, taken_at, actor.to_stored_text(), name])
        .map_err(database_error)?;
    if archived == 0 {
        return Ok(None);
    }
    let version_id = VersionId(connection.last_insert_rowid());
    prune(connection, page_id, now)?;
    Ok(Some(version_id))
}

/// Deletes one version.
pub(super) fn delete(
    connection: &Connection,
    page_id: DocumentId,
    version_id: VersionId,
) -> Result<(), StoreError> {
    connection
        .prepare_cached("DELETE FROM page_versions WHERE id = ?1 AND document = ?2")
        .map_err(database_error)?
        .execute(params![version_id.0, page_id.0.as_bytes()])
        .map_err(database_error)?;
    Ok(())
}
