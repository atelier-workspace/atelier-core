//! The Loro copy of every page and database (ADR 0082): what sync will
//! send and merge.
//!
//! For now it is written **next to** the saved content, in the same
//! transaction, and nothing reads it but the tests: the app still opens
//! pages from `page_content`. Once the copy has proven to give back every
//! page as saved, the app will read it instead, and `page_content` will
//! go. Whiteboards come later.
//!
//! ```sql
//! crdt_snapshots (document, snapshot)           -- a document's whole Loro state
//! crdt_updates   (document, sequence, changes)  -- the changes saved since
//! ```
//!
//! A save adds one row of changes, a few hundred bytes for a typed
//! sentence, instead of rewriting the whole document. After
//! [`UPDATES_BEFORE_COMPACTING`] of them, they are folded into the
//! snapshot.

use std::time::Instant;

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::crdt::{CrdtError, PageCrdt};
use crate::ids::DocumentId;
use crate::page::Page;
use crate::storage::PageFormatError;
use crate::storage::sqlite::{database_error, document_id_from_bytes};
use crate::workspace::{
    CopyDifference, StoreError, SyncCopyCheck, SyncCopyDifference, compare_copy,
};

/// The tables of the Loro copies, apart so the upgrade to layout 19
/// creates the same ones.
pub(crate) const CREATE_PAGE_CRDTS: &str = "
    CREATE TABLE crdt_snapshots (
        document BLOB PRIMARY KEY,
        snapshot BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE crdt_updates (
        document BLOB NOT NULL,
        sequence INTEGER NOT NULL,
        changes BLOB NOT NULL,
        PRIMARY KEY (document, sequence)
    ) WITHOUT ROWID;
";

/// How many rows of changes a document keeps before they are folded into
/// its snapshot. Opening a document merges each of them: more rows mean a
/// slower opening, fewer a bigger write more often.
const UPDATES_BEFORE_COMPACTING: usize = 64;

/// A Loro peer id for this opening of the workspace: random, so two
/// devices (or two openings) never write under the same one.
///
/// ADR 0083 keeps one peer id per device in the keychain; until sync needs
/// it, a new one per opening is as safe, and only makes each document's
/// list of writers a little longer.
pub(crate) fn opening_peer_id() -> u64 {
    // `u64::MAX` is the one id Loro refuses.
    Uuid::new_v4().as_u64_pair().1.min(u64::MAX - 1)
}

/// Writes `page` into its Loro copy, written by `peer_id`: only what
/// changed since the copy's last save, as one row of changes.
///
/// A copy that can't be opened or written (damaged, or written by a newer
/// format) is started again from `page`: while nothing reads it, losing
/// its history is better than failing the user's save.
pub(crate) fn write_page(
    connection: &Connection,
    page: &Page,
    peer_id: u64,
) -> Result<(), StoreError> {
    let Some(saved) = open_copy(connection, page.id, peer_id)? else {
        return write_new_copy(connection, page, peer_id);
    };
    let written = saved.crdt.and_then(|mut crdt| {
        let changes = crdt.write_page(page)?;
        Ok((crdt, changes))
    });
    let id = page.id.0.as_bytes();
    match written {
        Err(_unreadable_copy) => {
            remove(connection, page.id)?;
            write_new_copy(connection, page, peer_id)
        }
        Ok((_, None)) => Ok(()),
        Ok((crdt, Some(_))) if saved.update_count + 1 >= UPDATES_BEFORE_COMPACTING => {
            let snapshot = crdt.snapshot().map_err(|error| damaged(page.id, &error))?;
            save_snapshot(connection, page.id, &snapshot)?;
            connection
                .execute("DELETE FROM crdt_updates WHERE document = ?1", params![id])
                .map(|_| ())
                .map_err(database_error)
        }
        Ok((_, Some(changes))) => connection
            .execute(
                "INSERT INTO crdt_updates (document, sequence, changes)
                 VALUES (?1, (SELECT coalesce(max(sequence), 0) + 1
                              FROM crdt_updates WHERE document = ?1), ?2)",
                params![id, changes],
            )
            .map(|_| ())
            .map_err(database_error),
    }
}

/// Starts the Loro copy of `page`, saved as a snapshot.
fn write_new_copy(connection: &Connection, page: &Page, peer_id: u64) -> Result<(), StoreError> {
    let snapshot = PageCrdt::new(peer_id)
        .and_then(|mut crdt| {
            crdt.write_page(page)?;
            crdt.snapshot()
        })
        .map_err(|error| damaged(page.id, &error))?;
    save_snapshot(connection, page.id, &snapshot)
}

fn save_snapshot(
    connection: &Connection,
    document_id: DocumentId,
    snapshot: &[u8],
) -> Result<(), StoreError> {
    connection
        .execute(
            "INSERT INTO crdt_snapshots (document, snapshot) VALUES (?1, ?2)
             ON CONFLICT (document) DO UPDATE SET snapshot = excluded.snapshot",
            params![document_id.0.as_bytes(), snapshot],
        )
        .map(|_| ())
        .map_err(database_error)
}

/// The saved Loro copy of a document.
struct SavedCopy {
    /// The copy, with its rows of changes merged; an error if the saved
    /// bytes can't be opened.
    crdt: Result<PageCrdt, CrdtError>,
    /// How many rows of changes it was rebuilt from.
    update_count: usize,
}

/// The saved copy of a document, opened by `peer_id`; `None` if the
/// document has none.
fn open_copy(
    connection: &Connection,
    document_id: DocumentId,
    peer_id: u64,
) -> Result<Option<SavedCopy>, StoreError> {
    let id = document_id.0.as_bytes();
    let snapshot: Option<Vec<u8>> = connection
        .query_row(
            "SELECT snapshot FROM crdt_snapshots WHERE document = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    let mut statement = connection
        .prepare_cached("SELECT changes FROM crdt_updates WHERE document = ?1 ORDER BY sequence")
        .map_err(database_error)?;
    let updates: Vec<Vec<u8>> = statement
        .query_map(params![id], |row| row.get(0))
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)?;
    let crdt = PageCrdt::from_snapshot(&snapshot, peer_id).and_then(|mut crdt| {
        for changes in &updates {
            crdt.merge(changes)?;
        }
        Ok(crdt)
    });
    Ok(Some(SavedCopy {
        crdt,
        update_count: updates.len(),
    }))
}

/// The page held by the Loro copy of `document_id`, `None` if it has no
/// copy. Not opened by the app yet: [`check_copies`] compares it with the
/// saved page.
///
/// Fails with [`StoreError::DamagedPage`] if the copy can't be read.
pub(crate) fn load_page(
    connection: &Connection,
    document_id: DocumentId,
) -> Result<Option<Page>, StoreError> {
    // Reading writes nothing: any peer id will do.
    let Some(saved) = open_copy(connection, document_id, opening_peer_id())? else {
        return Ok(None);
    };
    saved
        .crdt
        .and_then(|crdt| crdt.read_page())
        .map(Some)
        .map_err(|error| damaged(document_id, &error))
}

/// Compares the saved pages and databases with their Loro copies until
/// `deadline`, starting at one drawn at random and going round. The saved
/// page comes from `load_saved`; one that can't be read is skipped (the
/// app reports it when it opens it).
pub(crate) fn check_copies(
    connection: &Connection,
    deadline: Instant,
    load_saved: impl Fn(DocumentId) -> Result<Option<Page>, StoreError>,
) -> Result<SyncCopyCheck, StoreError> {
    let mut statement = connection
        .prepare("SELECT id FROM pages WHERE kind <> 'whiteboard' ORDER BY id")
        .map_err(database_error)?;
    let ids: Vec<DocumentId> = statement
        .query_map([], |row| row.get::<_, Vec<u8>>(0))
        .map_err(database_error)?
        .map(|id| {
            id.map_err(database_error)
                .and_then(|id| document_id_from_bytes(&id))
        })
        .collect::<Result<_, _>>()?;
    let mut check = SyncCopyCheck::default();
    if ids.is_empty() {
        return Ok(check);
    }
    // Each check starts elsewhere, so short checks cover every page in time.
    let start = usize::try_from(Uuid::new_v4().as_u128() % ids.len() as u128)
        .expect("smaller than the number of pages");
    for &page_id in ids[start..].iter().chain(&ids[..start]) {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(Some(saved)) = load_saved(page_id) else {
            continue;
        };
        check.checked += 1;
        let difference = match load_page(connection, page_id) {
            Ok(None) => Some(CopyDifference::Missing),
            Err(error) => Some(CopyDifference::Unreadable(error.to_string())),
            Ok(Some(copy)) => compare_copy(&saved, &copy),
        };
        if let Some(difference) = difference {
            check.differences.push(SyncCopyDifference {
                document: page_id,
                difference,
            });
        }
    }
    Ok(check)
}

/// Deletes the Loro copy of a deleted document.
pub(crate) fn remove(connection: &Connection, document_id: DocumentId) -> Result<(), StoreError> {
    let id = document_id.0.as_bytes();
    connection
        .execute(
            "DELETE FROM crdt_snapshots WHERE document = ?1",
            params![id],
        )
        .map_err(database_error)?;
    connection
        .execute("DELETE FROM crdt_updates WHERE document = ?1", params![id])
        .map(|_| ())
        .map_err(database_error)
}

fn damaged(document_id: DocumentId, error: &CrdtError) -> StoreError {
    StoreError::DamagedPage(document_id, PageFormatError::Damaged(error.to_string()))
}

#[cfg(test)]
mod tests;
