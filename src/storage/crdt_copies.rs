//! The Loro copy of every document (ADR 0082): what sync will send and
//! merge. Pages and databases since layout 19, whiteboards since layout
//! 20, the workspace's own document (its tree of documents, name,
//! settings and favourites) since layout 21, under [`WORKSPACE_COPY`].
//!
//! For now it is written **next to** the saved content, in the same
//! transaction, and nothing reads it but the tests: the app still opens
//! documents from `page_content`. Once the copy has proven to give back
//! every document as saved, the app will read it instead, and
//! `page_content` will go.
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

use std::collections::HashMap;

use crate::crdt::{
    CrdtError, PageCrdt, RawCopy, TreeDocument, WhiteboardCrdt, WorkspaceChanges, WorkspaceCrdt,
    WorkspaceTree,
};
use crate::ids::{DevicePeerId, DocumentId};
use crate::page::Page;
use crate::storage::PageFormatError;
use crate::storage::sqlite::{
    database_error, document_id_from_bytes, load_favourites_from, load_index_from,
    load_settings_from, load_workspace_name_from,
};
use crate::whiteboard::{Strokes, Whiteboard};
use crate::workspace::{
    CopyDifference, ItemCounts, KeyringContents, StoreChanges, StoreError, SyncCopyCheck,
    SyncCopyDifference, compare_copy, compare_whiteboard_copy,
};

/// The tables of the Loro copies, apart so the upgrade to layout 19
/// creates the same ones.
pub(crate) const CREATE_CRDT_COPIES: &str = "
    CREATE TABLE crdt_snapshots (
        document BLOB PRIMARY KEY,
        snapshot BLOB NOT NULL,
        writer_draw INTEGER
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
/// What the copies are written with until the app gives this device's own
/// ([`CopyWriter::use_peer_id`], ADR 0083), and what the layout upgrades
/// write with: each writes a copy once, so a peer id of its own is as safe,
/// and only makes the document's list of writers a little longer. Reading
/// a copy writes nothing: any peer id will do.
pub(crate) fn opening_peer_id() -> u64 {
    DevicePeerId::random().get()
}

/// How many copies a [`CopyWriter`] keeps open: the documents being
/// edited. A whiteboard of 20,000 strokes takes a few megabytes.
const OPEN_COPIES: usize = 8;

/// Writes the Loro copies of the documents a store saves, keeping the
/// last ones written open: opening a big copy from its snapshot takes
/// longer than writing a change into it (16 ms for a whiteboard of 20,000
/// strokes), and the same few documents are saved again and again while
/// the user edits them.
///
/// The open copies hold what the saves wrote: if a save fails after
/// writing into them, the store calls [`CopyWriter::forget_open_copies`],
/// so the next save opens them again from what the database holds.
pub(crate) struct CopyWriter {
    /// This device's Loro peer id ([`CopyWriter::use_peer_id`]), or one
    /// for this opening ([`opening_peer_id`]): each copy is written under
    /// it XOR the copy's draw (see [`writer_peer_id`]).
    peer_id: u64,
    /// Whether it writes for a layout upgrade before layout 23, whose
    /// tables have no draws: it writes each copy once, under `peer_id`
    /// alone, drawn for the upgrade (as safe), and keeps no removed copy,
    /// since those upgrades start copies again on purpose.
    upgrading: bool,
    /// The copies kept open, the last written last.
    open: Vec<(DocumentId, OpenCopy)>,
    /// The copies of the documents deleted for good since the workspace
    /// was opened, as they were saved (see [`remove_document`]).
    removed: Vec<(DocumentId, RemovedCopy)>,
}

/// The saved rows of a copy removed with its document, kept in memory
/// until the workspace closes.
struct RemovedCopy {
    rows: SavedRows,
    draw: Option<i64>,
}

/// A copy a [`CopyWriter`] keeps open, with how many rows of changes the
/// database holds for it since its snapshot.
enum OpenCopy {
    Page(PageCrdt, usize),
    Whiteboard(WhiteboardCrdt, usize),
    Workspace(WorkspaceCrdt, usize),
}

impl CopyWriter {
    /// A writer with a new peer id, and no copy open.
    pub(crate) fn new() -> Self {
        CopyWriter {
            peer_id: opening_peer_id(),
            upgrading: false,
            open: Vec::new(),
            removed: Vec::new(),
        }
    }

    /// A writer for the layout upgrades before layout 23 (see
    /// `upgrading`).
    pub(crate) fn for_upgrade() -> Self {
        CopyWriter {
            upgrading: true,
            ..CopyWriter::new()
        }
    }

    /// Writes with `peer_id` from now on: this device's own (ADR 0083).
    /// The copies open were opened with the other one: they open again.
    pub(crate) fn use_peer_id(&mut self, peer_id: DevicePeerId) {
        if self.peer_id != peer_id.get() {
            self.peer_id = peer_id.get();
            self.open.clear();
        }
    }

    /// Forgets every open copy: a save failed, and they may hold changes
    /// the database doesn't.
    pub(crate) fn forget_open_copies(&mut self) {
        self.open.clear();
    }

    /// Takes the open copy of `document_id` out, if there is one.
    fn take(&mut self, document_id: DocumentId) -> Option<OpenCopy> {
        let index = self.open.iter().position(|(id, _)| *id == document_id)?;
        Some(self.open.remove(index).1)
    }

    /// Keeps `copy` open, closing the one written longest ago if too many
    /// are.
    fn keep(&mut self, document_id: DocumentId, copy: OpenCopy) {
        if self.open.len() >= OPEN_COPIES {
            self.open.remove(0);
        }
        self.open.push((document_id, copy));
    }
}

/// A document's Loro copy, as the store keeps it: a page's or a
/// whiteboard's.
trait LoroCopy: Sized {
    /// The copy as the writer keeps it open between saves.
    fn into_open(self, update_count: usize) -> OpenCopy;
    /// The copy kept open, if it is of this kind.
    fn from_open(open: OpenCopy) -> Option<SavedCopy<Self>>;
    fn new(peer_id: u64) -> Result<Self, CrdtError>;
    fn from_snapshot(snapshot: &[u8], peer_id: u64) -> Result<Self, CrdtError>;
    fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError>;
    fn snapshot(&self) -> Result<Vec<u8>, CrdtError>;
}

impl LoroCopy for PageCrdt {
    fn into_open(self, update_count: usize) -> OpenCopy {
        OpenCopy::Page(self, update_count)
    }
    fn from_open(open: OpenCopy) -> Option<SavedCopy<Self>> {
        match open {
            OpenCopy::Page(crdt, update_count) => Some(SavedCopy {
                crdt: Ok(crdt),
                update_count,
            }),
            _ => None,
        }
    }
    fn new(peer_id: u64) -> Result<Self, CrdtError> {
        PageCrdt::new(peer_id)
    }
    fn from_snapshot(snapshot: &[u8], peer_id: u64) -> Result<Self, CrdtError> {
        PageCrdt::from_snapshot(snapshot, peer_id)
    }
    fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        PageCrdt::merge(self, changes)
    }
    fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        PageCrdt::snapshot(self)
    }
}

impl LoroCopy for WhiteboardCrdt {
    fn into_open(self, update_count: usize) -> OpenCopy {
        OpenCopy::Whiteboard(self, update_count)
    }
    fn from_open(open: OpenCopy) -> Option<SavedCopy<Self>> {
        match open {
            OpenCopy::Whiteboard(crdt, update_count) => Some(SavedCopy {
                crdt: Ok(crdt),
                update_count,
            }),
            _ => None,
        }
    }
    fn new(peer_id: u64) -> Result<Self, CrdtError> {
        WhiteboardCrdt::new(peer_id)
    }
    fn from_snapshot(snapshot: &[u8], peer_id: u64) -> Result<Self, CrdtError> {
        WhiteboardCrdt::from_snapshot(snapshot, peer_id)
    }
    fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        WhiteboardCrdt::merge(self, changes)
    }
    fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        WhiteboardCrdt::snapshot(self)
    }
}

impl LoroCopy for WorkspaceCrdt {
    fn into_open(self, update_count: usize) -> OpenCopy {
        OpenCopy::Workspace(self, update_count)
    }
    fn from_open(open: OpenCopy) -> Option<SavedCopy<Self>> {
        match open {
            OpenCopy::Workspace(crdt, update_count) => Some(SavedCopy {
                crdt: Ok(crdt),
                update_count,
            }),
            _ => None,
        }
    }
    fn new(peer_id: u64) -> Result<Self, CrdtError> {
        WorkspaceCrdt::new(peer_id)
    }
    fn from_snapshot(snapshot: &[u8], peer_id: u64) -> Result<Self, CrdtError> {
        WorkspaceCrdt::from_snapshot(snapshot, peer_id)
    }
    fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        WorkspaceCrdt::merge(self, changes)
    }
    fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        WorkspaceCrdt::snapshot(self)
    }
}

/// Which copy a document is written into.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Writing {
    /// A new copy, or one started again: the whole document is written.
    Whole,
    /// The copy saved with the document's last save: only what changed
    /// since is written.
    SinceLastSave,
}

/// Writes `page` into its Loro copy, written by `peer_id`: only what
/// changed since the copy's last save, as one row of changes.
///
/// A copy that can't be opened or written (damaged, or written by a newer
/// format) is started again from `page`: while nothing reads it, losing
/// its history is better than failing the user's save.
pub(crate) fn write_page(
    connection: &Connection,
    writer: &mut CopyWriter,
    page: &Page,
) -> Result<(), StoreError> {
    write_copy(connection, writer, page.id, |crdt: &mut PageCrdt, _| {
        crdt.write_page(page)
    })
}

/// Writes `whiteboard` into its Loro copy, like [`write_page`].
/// `strokes_before` are its strokes as last saved, when known: only the
/// tiles that changed since are compared.
pub(crate) fn write_whiteboard(
    connection: &Connection,
    writer: &mut CopyWriter,
    whiteboard: &Whiteboard,
    strokes_before: Option<&Strokes>,
) -> Result<(), StoreError> {
    write_copy(
        connection,
        writer,
        whiteboard.id,
        |crdt: &mut WhiteboardCrdt, writing| {
            let strokes_before = match writing {
                Writing::Whole => None,
                Writing::SinceLastSave => strokes_before,
            };
            crdt.write_whiteboard(whiteboard, strokes_before)
        },
    )
}

/// The key the workspace's own copy is saved under in the copies' tables:
/// the nil id, which no document has (theirs are drawn at random or from
/// the time, never all zeros).
pub(crate) const WORKSPACE_COPY: DocumentId = DocumentId(Uuid::nil());

/// Writes one save's `changes` into the workspace's own copy: the tree of
/// the documents, what the sidebar shows of each, the workspace's name,
/// settings and favourites. Called last in a save, so that a new copy,
/// written whole, reads the index as this save leaves it.
pub(crate) fn write_workspace(
    connection: &Connection,
    writer: &mut CopyWriter,
    changes: &StoreChanges<'_>,
) -> Result<(), StoreError> {
    let saved_documents: Vec<TreeDocument> = changes
        .saved_pages
        .iter()
        .map(|page| TreeDocument::of_page(page))
        .chain(
            changes
                .saved_whiteboards
                .iter()
                .map(|saved| TreeDocument::of_whiteboard(saved.whiteboard)),
        )
        .collect();
    write_copy(
        connection,
        writer,
        WORKSPACE_COPY,
        |crdt: &mut WorkspaceCrdt, writing| match writing {
            Writing::SinceLastSave => crdt.write_changes(&WorkspaceChanges {
                documents: saved_documents.clone(),
                removed: &changes.removed_documents,
                orders: &changes.orders,
                name: changes.workspace_name,
                settings: changes.settings,
                favourites: changes.favourites,
                devices: changes.sync_devices,
                keyring: changes.keyring,
            }),
            Writing::Whole => {
                let saved = saved_workspace(connection)
                    .map_err(|error| CrdtError::Damaged(error.to_string()))?;
                write_whole_workspace(crdt, &saved, changes)
            }
        },
    )
}

/// Writes all of `saved` into `crdt`, with this save's `changes` of the
/// list of devices and of the keyring: both are kept in the copy alone, so
/// a new copy starts from them (and gets the rest from the other devices;
/// a keyring also from the workspaces next to it,
/// [`Atelier::settle`](crate::Atelier::settle)).
fn write_whole_workspace(
    crdt: &mut WorkspaceCrdt,
    saved: &WorkspaceTree,
    changes: &StoreChanges<'_>,
) -> Result<Option<Vec<u8>>, CrdtError> {
    let mut orders: Vec<(Option<DocumentId>, Vec<DocumentId>)> = vec![(None, Vec::new())];
    orders.extend(
        saved
            .documents
            .iter()
            .map(|document| (Some(document.id), Vec::new())),
    );
    // Where each parent's order is in `orders`.
    let place: HashMap<Option<DocumentId>, usize> = orders
        .iter()
        .enumerate()
        .map(|(index, (parent, _))| (*parent, index))
        .collect();
    for document in &saved.documents {
        if document.trashed_at.is_none()
            && let Some(&index) = place.get(&document.parent)
        {
            orders[index].1.push(document.id);
        }
    }
    let orders: Vec<(Option<DocumentId>, &[DocumentId])> = orders
        .iter()
        .filter(|(_, order)| !order.is_empty())
        .map(|(parent, order)| (*parent, order.as_slice()))
        .collect();
    crdt.write_changes(&WorkspaceChanges {
        documents: saved.documents.clone(),
        removed: &[],
        orders: &orders,
        name: saved.name.as_deref(),
        settings: saved.settings.as_ref(),
        favourites: Some(&saved.favourites),
        devices: changes.sync_devices,
        keyring: changes.keyring,
    })
}

/// The workspace as the store saved it, in the shape of its copy: the
/// index, the name, settings and favourites.
pub(crate) fn saved_workspace(connection: &Connection) -> Result<WorkspaceTree, StoreError> {
    Ok(WorkspaceTree {
        documents: load_index_from(connection)?
            .iter()
            .map(TreeDocument::from)
            .collect(),
        name: load_workspace_name_from(connection)?,
        settings: load_settings_from(connection)?,
        favourites: load_favourites_from(connection)?,
        devices: Vec::new(),
    })
}

/// The workspace held by its Loro copy, `None` if it has none yet.
pub(crate) fn load_workspace(connection: &Connection) -> Result<Option<WorkspaceTree>, StoreError> {
    let Some(saved) = open_copy::<WorkspaceCrdt>(connection, WORKSPACE_COPY, opening_peer_id())?
    else {
        return Ok(None);
    };
    saved
        .crdt
        .and_then(|crdt| crdt.read_workspace())
        .map(Some)
        .map_err(|error| damaged(WORKSPACE_COPY, &error))
}

/// What the keyring's Loro copy holds, nothing if it has none yet.
pub(crate) fn load_keyring(connection: &Connection) -> Result<KeyringContents, StoreError> {
    let Some(saved) = open_copy::<WorkspaceCrdt>(connection, WORKSPACE_COPY, opening_peer_id())?
    else {
        return Ok(KeyringContents::default());
    };
    saved
        .crdt
        .and_then(|crdt| crdt.read_keyring())
        .map_err(|error| damaged(WORKSPACE_COPY, &error))
}

/// How the workspace's `copy` differs from what is `saved`, `None` if it
/// gives it back: its documents, then the order under each parent, then
/// the favourites, then the name and settings.
pub(crate) fn compare_workspace_copy(
    saved: &WorkspaceTree,
    copy: &WorkspaceTree,
) -> Option<CopyDifference> {
    if let Some(counts) =
        ItemCounts::between(&saved.documents, &copy.documents, |document| document.id)
    {
        return Some(CopyDifference::Documents(counts));
    }
    let parents =
        std::iter::once(None).chain(saved.documents.iter().map(|document| Some(document.id)));
    for parent in parents {
        if saved.listed_under(parent) != copy.listed_under(parent) {
            return Some(CopyDifference::Order);
        }
    }
    if saved.favourites != copy.favourites {
        return Some(CopyDifference::Favourites);
    }
    if saved.name != copy.name || saved.settings != copy.settings {
        return Some(CopyDifference::Fields);
    }
    None
}

/// Writes a document into its Loro copy with `write`, which returns the
/// changes it made: one row of changes, or a new snapshot after
/// [`UPDATES_BEFORE_COMPACTING`] rows, or a new copy if there is none or
/// the saved one can't be opened or written. The copy stays open in
/// `writer`.
fn write_copy<C: LoroCopy>(
    connection: &Connection,
    writer: &mut CopyWriter,
    document_id: DocumentId,
    write: impl Fn(&mut C, Writing) -> Result<Option<Vec<u8>>, CrdtError>,
) -> Result<(), StoreError> {
    restore_removed_copy(connection, writer, document_id)?;
    let saved = match writer.take(document_id).and_then(C::from_open) {
        Some(open) => open,
        None => match open_copy::<C>(
            connection,
            document_id,
            writer_peer_id(connection, writer, document_id)?,
        )? {
            Some(saved) => saved,
            None => return write_new_copy(connection, writer, document_id, write),
        },
    };
    let written = saved.crdt.and_then(|mut crdt| {
        let changes = write(&mut crdt, Writing::SinceLastSave)?;
        Ok((crdt, changes))
    });
    let id = document_id.0.as_bytes();
    match written {
        Err(_unreadable_copy) => {
            remove(connection, document_id)?;
            write_new_copy(connection, writer, document_id, write)
        }
        Ok((crdt, None)) => {
            writer.keep(document_id, crdt.into_open(saved.update_count));
            Ok(())
        }
        Ok((crdt, Some(_))) if saved.update_count + 1 >= UPDATES_BEFORE_COMPACTING => {
            let snapshot = crdt
                .snapshot()
                .map_err(|error| damaged(document_id, &error))?;
            save_snapshot(connection, document_id, &snapshot)?;
            connection
                .execute("DELETE FROM crdt_updates WHERE document = ?1", params![id])
                .map_err(database_error)?;
            writer.keep(document_id, crdt.into_open(0));
            Ok(())
        }
        Ok((crdt, Some(changes))) => {
            add_update_row(connection, document_id, &changes)?;
            writer.keep(document_id, crdt.into_open(saved.update_count + 1));
            Ok(())
        }
    }
}

/// The peer id this device writes the copy of `document_id` under: its
/// own XOR the number it drew for that copy, drawn now if the copy has
/// none yet (one received from another device, or written before layout
/// 23).
///
/// Loro numbers each peer id's changes in a document from zero. A copy
/// started again (its document deleted for good, then brought back; or
/// unreadable) would number this device's changes from zero again, and
/// devices holding the old copy would take the new changes for ones they
/// have. A new copy draws a new number: its peer id was never used in
/// this document. The number is saved next to the copy, so the same peer
/// id writes it until it goes; a backup opened on another device gives
/// another peer id there, the device's own being in its keychain (ADR
/// 0083).
fn writer_peer_id(
    connection: &Connection,
    writer: &CopyWriter,
    document_id: DocumentId,
) -> Result<u64, StoreError> {
    if writer.upgrading {
        return Ok(writer.peer_id);
    }
    let usable = saved_draw(connection, document_id)?
        .map(|draw| u64::from_le_bytes(draw.to_le_bytes()))
        .filter(|draw| DevicePeerId::new(draw ^ writer.peer_id).is_some());
    let draw = match usable {
        Some(draw) => draw,
        None => {
            let draw = new_draw(writer.peer_id);
            save_draw(connection, document_id, draw)?;
            draw
        }
    };
    Ok(draw ^ writer.peer_id)
}

/// The draw saved with the copy of `document_id`, if it has one.
fn saved_draw(connection: &Connection, document_id: DocumentId) -> Result<Option<i64>, StoreError> {
    connection
        .query_row(
            "SELECT writer_draw FROM crdt_snapshots WHERE document = ?1",
            params![document_id.0.as_bytes()],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)
        .map_err(database_error)
}

/// A number at random that gives a valid peer id with `peer_id`.
fn new_draw(peer_id: u64) -> u64 {
    loop {
        let draw = DevicePeerId::random().get();
        if DevicePeerId::new(draw ^ peer_id).is_some() {
            return draw;
        }
    }
}

/// Saves the draw of `document_id`'s copy, next to its snapshot.
fn save_draw(
    connection: &Connection,
    document_id: DocumentId,
    draw: u64,
) -> Result<(), StoreError> {
    connection
        .execute(
            "UPDATE crdt_snapshots SET writer_draw = ?2 WHERE document = ?1",
            params![
                document_id.0.as_bytes(),
                i64::from_le_bytes(draw.to_le_bytes())
            ],
        )
        .map(|_| ())
        .map_err(database_error)
}

/// Saves one more row of changes of `document_id`'s copy.
fn add_update_row(
    connection: &Connection,
    document_id: DocumentId,
    changes: &[u8],
) -> Result<(), StoreError> {
    connection
        .execute(
            "INSERT INTO crdt_updates (document, sequence, changes)
             VALUES (?1, (SELECT coalesce(max(sequence), 0) + 1
                          FROM crdt_updates WHERE document = ?1), ?2)",
            params![document_id.0.as_bytes(), changes],
        )
        .map(|_| ())
        .map_err(database_error)
}

/// Saves what the copy of `document_id` gained by merging another
/// device's changes: `gained` as one more row of changes after
/// `update_count` rows, or the whole `copy` as its snapshot when the copy
/// is new (`update_count` is `None`) or has enough rows. The copy open in
/// `writer` is closed: it lacks those changes.
pub(super) fn save_merged_copy(
    connection: &Connection,
    writer: &mut CopyWriter,
    document_id: DocumentId,
    copy: &RawCopy,
    gained: &[u8],
    update_count: Option<usize>,
) -> Result<(), StoreError> {
    writer.take(document_id);
    match update_count {
        Some(count) if count + 1 < UPDATES_BEFORE_COMPACTING => {
            add_update_row(connection, document_id, gained)
        }
        Some(_) => {
            // Folded into its snapshot: the copy, and its draw, stay.
            let snapshot = copy
                .snapshot()
                .map_err(|error| damaged(document_id, &error))?;
            connection
                .execute(
                    "DELETE FROM crdt_updates WHERE document = ?1",
                    params![document_id.0.as_bytes()],
                )
                .map_err(database_error)?;
            save_snapshot(connection, document_id, &snapshot)
        }
        None => {
            // A new copy, or one started again: no draw yet.
            let snapshot = copy
                .snapshot()
                .map_err(|error| damaged(document_id, &error))?;
            remove(connection, document_id)?;
            save_snapshot(connection, document_id, &snapshot)
        }
    }
}

/// Starts the Loro copy of a document with `write`, saved as a snapshot,
/// and keeps it open in `writer`.
fn write_new_copy<C: LoroCopy>(
    connection: &Connection,
    writer: &mut CopyWriter,
    document_id: DocumentId,
    write: impl Fn(&mut C, Writing) -> Result<Option<Vec<u8>>, CrdtError>,
) -> Result<(), StoreError> {
    // A new copy: a new draw, so its changes are numbered under a peer id
    // no copy of this document ever used, even one deleted before.
    let draw = (!writer.upgrading).then(|| new_draw(writer.peer_id));
    let peer_id = draw.map_or(writer.peer_id, |draw| draw ^ writer.peer_id);
    let (crdt, snapshot) = C::new(peer_id)
        .and_then(|mut crdt| {
            write(&mut crdt, Writing::Whole)?;
            let snapshot = crdt.snapshot()?;
            Ok((crdt, snapshot))
        })
        .map_err(|error| damaged(document_id, &error))?;
    save_snapshot(connection, document_id, &snapshot)?;
    if let Some(draw) = draw {
        save_draw(connection, document_id, draw)?;
    }
    writer.keep(document_id, crdt.into_open(0));
    Ok(())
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
struct SavedCopy<C> {
    /// The copy, with its rows of changes merged; an error if the saved
    /// bytes can't be opened.
    crdt: Result<C, CrdtError>,
    /// How many rows of changes it was rebuilt from.
    update_count: usize,
}

/// The saved copy of a document, opened by `peer_id`; `None` if the
/// document has none.
fn open_copy<C: LoroCopy>(
    connection: &Connection,
    document_id: DocumentId,
    peer_id: u64,
) -> Result<Option<SavedCopy<C>>, StoreError> {
    let Some(SavedRows { snapshot, updates }) = saved_rows(connection, document_id)? else {
        return Ok(None);
    };
    let crdt = C::from_snapshot(&snapshot, peer_id).and_then(|mut crdt| {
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

/// A document's copy as saved.
pub(super) struct SavedRows {
    /// Its whole Loro state when it was last folded.
    pub(super) snapshot: Vec<u8>,
    /// Its rows of changes since, in order.
    pub(super) updates: Vec<Vec<u8>>,
}

/// The saved bytes of a document's copy, `None` if the document has no
/// copy.
pub(super) fn saved_rows(
    connection: &Connection,
    document_id: DocumentId,
) -> Result<Option<SavedRows>, StoreError> {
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
    Ok(Some(SavedRows { snapshot, updates }))
}

/// The page held by the Loro copy of `document_id`, `None` if it has no
/// copy. Not opened by the app yet: [`check_copies`] compares it with the
/// saved page. A database's rows are those the workspace's copy lists
/// under it.
///
/// Fails with [`StoreError::DamagedPage`] if the copy can't be read.
#[cfg(test)]
pub(crate) fn load_page(
    connection: &Connection,
    document_id: DocumentId,
) -> Result<Option<Page>, StoreError> {
    let Some(mut page) = load_page_without_rows(connection, document_id)? else {
        return Ok(None);
    };
    if page.database.is_some() {
        fill_rows(&mut page, load_workspace(connection)?.as_ref());
    }
    Ok(Some(page))
}

/// Gives a database read from its copy the rows `workspace` (the
/// workspace's copy) lists under it; none without a workspace's copy.
pub(super) fn fill_rows(page: &mut Page, workspace: Option<&WorkspaceTree>) {
    if let (Some(database), Some(workspace)) = (page.database.as_mut(), workspace) {
        for row in workspace.listed_under(Some(page.id)) {
            database.source_mut().add_row(row);
        }
    }
}

/// [`load_page`], leaving a database without its rows.
pub(super) fn load_page_without_rows(
    connection: &Connection,
    document_id: DocumentId,
) -> Result<Option<Page>, StoreError> {
    // Reading writes nothing: any peer id will do.
    let Some(saved) = open_copy::<PageCrdt>(connection, document_id, opening_peer_id())? else {
        return Ok(None);
    };
    saved
        .crdt
        .and_then(|crdt| crdt.read_page())
        .map(Some)
        .map_err(|error| damaged(document_id, &error))
}

/// The whiteboard held by the Loro copy of `document_id`, like
/// [`load_page`].
pub(crate) fn load_whiteboard(
    connection: &Connection,
    document_id: DocumentId,
) -> Result<Option<Whiteboard>, StoreError> {
    let Some(saved) = open_copy::<WhiteboardCrdt>(connection, document_id, opening_peer_id())?
    else {
        return Ok(None);
    };
    saved
        .crdt
        .and_then(|crdt| crdt.read_whiteboard())
        .map(Some)
        .map_err(|error| damaged(document_id, &error))
}

/// Compares the saved documents with their Loro copies until `deadline`,
/// starting at one drawn at random and going round. The saved documents
/// come from `load_saved_page` and `load_saved_whiteboard`; one that can't
/// be read is skipped (the app reports it when it opens it).
pub(crate) fn check_copies(
    connection: &Connection,
    deadline: Instant,
    load_saved_page: impl Fn(DocumentId) -> Result<Option<Page>, StoreError>,
    load_saved_whiteboard: impl Fn(DocumentId) -> Result<Option<Whiteboard>, StoreError>,
) -> Result<SyncCopyCheck, StoreError> {
    let mut statement = connection
        .prepare("SELECT id, kind FROM pages ORDER BY id")
        .map_err(database_error)?;
    let documents: Vec<(DocumentId, bool)> = statement
        .query_map([], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(database_error)?
        .map(|row| {
            let (id, kind) = row.map_err(database_error)?;
            Ok((document_id_from_bytes(&id)?, kind == "whiteboard"))
        })
        .collect::<Result<_, StoreError>>()?;
    // Opened once: it gives the databases their rows.
    let workspace_copy = load_workspace(connection);
    let mut check = SyncCopyCheck {
        workspace: check_workspace_copy(connection, &workspace_copy),
        ..SyncCopyCheck::default()
    };
    if documents.is_empty() {
        return Ok(check);
    }
    // Each check starts elsewhere, so short checks cover every document in
    // time.
    let start = usize::try_from(Uuid::new_v4().as_u128() % documents.len() as u128)
        .expect("smaller than the number of documents");
    for &(document_id, is_whiteboard) in documents[start..].iter().chain(&documents[..start]) {
        if Instant::now() >= deadline {
            break;
        }
        let difference = if is_whiteboard {
            let Ok(Some(saved)) = load_saved_whiteboard(document_id) else {
                continue;
            };
            match load_whiteboard(connection, document_id) {
                Ok(None) => Some(CopyDifference::Missing),
                Err(error) => Some(CopyDifference::Unreadable(error.to_string())),
                Ok(Some(copy)) => compare_whiteboard_copy(&saved, &copy),
            }
        } else {
            let Ok(Some(saved)) = load_saved_page(document_id) else {
                continue;
            };
            match load_page_without_rows(connection, document_id) {
                Ok(None) => Some(CopyDifference::Missing),
                Err(error) => Some(CopyDifference::Unreadable(error.to_string())),
                Ok(Some(mut copy)) => {
                    fill_rows(
                        &mut copy,
                        workspace_copy.as_ref().ok().and_then(Option::as_ref),
                    );
                    compare_copy(&saved, &copy)
                }
            }
        };
        check.checked += 1;
        if let Some(difference) = difference {
            check.differences.push(SyncCopyDifference {
                document: document_id,
                difference,
            });
        }
    }
    Ok(check)
}

/// How the workspace's copy differs from the saved index, `None` if it
/// gives it back. An index that can't be read is not checked (the app
/// reports it when it opens the workspace).
fn check_workspace_copy(
    connection: &Connection,
    workspace_copy: &Result<Option<WorkspaceTree>, StoreError>,
) -> Option<CopyDifference> {
    let saved = saved_workspace(connection).ok()?;
    match workspace_copy {
        Ok(None) => Some(CopyDifference::Missing),
        Err(error) => Some(CopyDifference::Unreadable(error.to_string())),
        Ok(Some(copy)) => compare_workspace_copy(&saved, copy),
    }
}

/// Deletes the Loro copy of a deleted document, and closes it in
/// `writer`.
///
/// `writer` keeps the copy's saved rows in memory until the workspace
/// closes: an undo can bring the document back, and its copy must then go
/// on with the same history. Started again, it would be a history other
/// devices don't know, whose every value loses to the ones they hold
/// (each was written earlier in the new history than in the old).
pub(crate) fn remove_document(
    connection: &Connection,
    writer: &mut CopyWriter,
    document_id: DocumentId,
) -> Result<(), StoreError> {
    writer.take(document_id);
    if !writer.upgrading
        && let Some(rows) = saved_rows(connection, document_id)?
    {
        let draw = saved_draw(connection, document_id)?;
        writer.removed.retain(|(id, _)| *id != document_id);
        writer
            .removed
            .push((document_id, RemovedCopy { rows, draw }));
    }
    remove(connection, document_id)
}

/// Saves again the copy of `document_id` that `writer` keeps since the
/// document was deleted for good, if the document is back and has no
/// copy (see [`remove_document`]).
fn restore_removed_copy(
    connection: &Connection,
    writer: &mut CopyWriter,
    document_id: DocumentId,
) -> Result<(), StoreError> {
    let Some(index) = writer.removed.iter().position(|(id, _)| *id == document_id) else {
        return Ok(());
    };
    if saved_rows(connection, document_id)?.is_some() {
        // A copy came back otherwise (received from another device): the
        // one kept is out of date.
        writer.removed.remove(index);
        return Ok(());
    }
    let (_, removed) = writer.removed.remove(index);
    save_snapshot(connection, document_id, &removed.rows.snapshot)?;
    for changes in &removed.rows.updates {
        add_update_row(connection, document_id, changes)?;
    }
    if let Some(draw) = removed.draw {
        save_draw(
            connection,
            document_id,
            u64::from_le_bytes(draw.to_le_bytes()),
        )?;
    }
    Ok(())
}

/// Deletes the Loro copy of a document from the database.
fn remove(connection: &Connection, document_id: DocumentId) -> Result<(), StoreError> {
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
