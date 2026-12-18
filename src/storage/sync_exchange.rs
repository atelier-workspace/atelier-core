//! The saved copies' side of exchanging changes with another device (see
//! `workspace::sync_exchange`): their versions, the changes another device
//! lacks, read from `crdt_snapshots` and `crdt_updates`, and the changes
//! received, merged into the copies and read back as documents to save.
//!
//! What another device sends is merged into the copies, then every
//! document it changed is read back from its copy and saved like any
//! other, in the same transaction: the saved documents never lag behind
//! their copies.

use std::collections::{HashMap, HashSet};
use std::iter;

use rusqlite::Connection;

use crate::crdt::{CopyVersion, Merged, RawCopy, TreeDocument, WorkspaceTree};
use crate::ids::DocumentId;
use crate::page::Page;
use crate::storage::crdt_copies::{
    CopyWriter, SavedRows, WORKSPACE_COPY, fill_rows, load_page_without_rows, load_whiteboard,
    load_workspace, remove_document, save_merged_copy, saved_rows,
};
use crate::storage::sqlite::{
    database_error, document_id_from_bytes, load_favourites_from, load_index_from,
    load_settings_from, load_workspace_name_from,
};
use crate::whiteboard::Whiteboard;
use crate::workspace::{
    DocumentKind, StoreError, StoredDocument, SyncChanges, SyncVersions, WorkspaceSettings,
};

/// Every document that has a saved copy, the workspace's own first (its
/// id is the nil id, the smallest).
fn documents_with_copies(connection: &Connection) -> Result<Vec<DocumentId>, StoreError> {
    let mut statement = connection
        .prepare_cached("SELECT document FROM crdt_snapshots ORDER BY document")
        .map_err(database_error)?;
    statement
        .query_map([], |row| row.get::<_, Vec<u8>>(0))
        .map_err(database_error)?
        .map(|id| document_id_from_bytes(&id.map_err(database_error)?))
        .collect()
}

/// A document's saved copy, with its version.
struct SavedCopy {
    version: CopyVersion,
    rows: SavedRows,
}

/// The saved copy of `document_id`, `None` if it has no copy or its bytes
/// can't be read (the check at quit reports such a copy).
fn saved_copy(
    connection: &Connection,
    document_id: DocumentId,
) -> Result<Option<SavedCopy>, StoreError> {
    let Some(rows) = saved_rows(connection, document_id)? else {
        return Ok(None);
    };
    let saved = iter::once(rows.snapshot.as_slice()).chain(rows.updates.iter().map(Vec::as_slice));
    Ok(CopyVersion::of_saved(saved)
        .ok()
        .map(|version| SavedCopy { version, rows }))
}

/// Which changes the saved copies hold of each document.
pub(crate) fn saved_versions(connection: &Connection) -> Result<SyncVersions, StoreError> {
    let mut versions = SyncVersions::default();
    for document_id in documents_with_copies(connection)? {
        if let Some(saved) = saved_copy(connection, document_id)? {
            versions
                .documents
                .insert(document_id, saved.version.to_bytes());
        }
    }
    Ok(versions)
}

/// The changes of the saved copies that a device at `known` lacks: only
/// the copies it lacks something of are opened.
pub(crate) fn changes_since(
    connection: &Connection,
    known: &SyncVersions,
) -> Result<SyncChanges, StoreError> {
    let mut changes = SyncChanges::default();
    for document_id in documents_with_copies(connection)? {
        let Some(saved) = saved_copy(connection, document_id)? else {
            continue;
        };
        // A version that can't be read is as good as none: everything is
        // sent, and merging what the other device already has changes
        // nothing.
        let known_version = known
            .documents
            .get(&document_id)
            .and_then(|bytes| CopyVersion::from_bytes(bytes).ok())
            .unwrap_or_default();
        if known_version.includes(&saved.version) {
            continue;
        }
        let lacking = RawCopy::open(
            &saved.rows.snapshot,
            saved.rows.updates.iter().map(Vec::as_slice),
        )
        .and_then(|copy| copy.changes_after(&known_version));
        if let Ok(Some(lacking)) = lacking {
            changes.documents.push((document_id, lacking));
        }
    }
    Ok(changes)
}

/// What changes merged from another device leave to save: the documents
/// they changed, read back from their copies, and what else of the
/// workspace changed.
#[derive(Debug, Default)]
pub(crate) struct MergedDocuments {
    pub(crate) pages: Vec<Page>,
    pub(crate) whiteboards: Vec<Whiteboard>,
    /// The documents the other device deleted for good.
    pub(crate) removed: Vec<DocumentId>,
    /// The new order under each parent (`None`: the top level) whose
    /// documents changed.
    pub(crate) orders: Vec<(Option<DocumentId>, Vec<DocumentId>)>,
    pub(crate) name: Option<String>,
    pub(crate) settings: Option<WorkspaceSettings>,
    pub(crate) favourites: Option<Vec<DocumentId>>,
}

/// Merges `changes` into the saved copies, and reads back what they
/// changed, to be saved with them. `None` if they held nothing new.
///
/// A copy that can't be opened is started again from what the other
/// device sends, like a save starts again a copy it can't write.
///
/// # Errors
///
/// [`StoreError::DamagedPage`] if Loro refuses the changes, or a merged
/// copy can't be read back; like the database otherwise. The caller rolls
/// the transaction back: nothing is merged.
pub(crate) fn merge_changes(
    connection: &Connection,
    writer: &mut CopyWriter,
    changes: &SyncChanges,
) -> Result<Option<MergedDocuments>, StoreError> {
    let mut merged = HashSet::new();
    for (document_id, received) in &changes.documents {
        let opened = match saved_rows(connection, *document_id)? {
            Some(rows) => RawCopy::open(&rows.snapshot, rows.updates.iter().map(Vec::as_slice))
                .ok()
                .map(|copy| (copy, Some(rows.updates.len()))),
            None => None,
        };
        let (mut copy, update_count) = match opened {
            Some(opened) => opened,
            None => (
                RawCopy::empty().map_err(|error| damaged(*document_id, &error))?,
                None,
            ),
        };
        let merged_now = copy
            .merge(received)
            .map_err(|error| damaged(*document_id, &error))?;
        if let Merged::Gained(gained) = merged_now {
            save_merged_copy(
                connection,
                writer,
                *document_id,
                &copy,
                &gained,
                update_count,
            )?;
            merged.insert(*document_id);
        }
    }
    if merged.is_empty() {
        return Ok(None);
    }
    // Without the workspace's copy, nothing says where documents go: they
    // are saved once it arrives.
    let Some(tree) = load_workspace(connection)? else {
        return Ok(Some(MergedDocuments::default()));
    };
    // Changes to a document deleted for good here (or whose place in the
    // tree hasn't come yet): its copy goes, and the other device sends it
    // whole again if it is still wanted.
    let in_tree: HashSet<DocumentId> = tree.documents.iter().map(|document| document.id).collect();
    for document_id in &merged {
        if *document_id != WORKSPACE_COPY && !in_tree.contains(document_id) {
            remove_document(connection, writer, *document_id)?;
        }
    }
    read_back(connection, &tree, &merged).map(Some)
}

/// Reads back, from their merged copies, the documents to save: those
/// whose copy changed (`merged`), those whose place, title, icon or Bin
/// date the tree changed, new ones, and the databases whose rows changed.
///
/// A document the tree lists without a copy here is not saved. Its
/// changes built on a copy this device deleted for good after telling its
/// version (see `Merged::MissingEarlierChanges`), and another device moved
/// it back. Starting a copy for it here would number this device's changes
/// from zero again, mixing them up with those other devices already have
/// (ADR 0083). This device's version no longer names it, so the next
/// exchange brings it whole, and it is saved then. Meanwhile its parent
/// loses its page block (it names a document that isn't here); the block
/// comes back, at the end of the parent, with the document.
fn read_back(
    connection: &Connection,
    tree: &WorkspaceTree,
    merged: &HashSet<DocumentId>,
) -> Result<MergedDocuments, StoreError> {
    let saved_index = load_index_from(connection)?;
    let saved_by_id: HashMap<DocumentId, &StoredDocument> = saved_index
        .iter()
        .map(|document| (document.id, document))
        .collect();
    let saved_lists = listed_by_parent(
        saved_index
            .iter()
            .map(|document| (document.id, document.parent, document.trashed_at)),
    );
    let tree_lists = listed_by_parent(
        tree.documents
            .iter()
            .map(|document| (document.id, document.parent, document.trashed_at)),
    );
    let listed = |lists: &HashMap<Option<DocumentId>, Vec<DocumentId>>,
                  parent: Option<DocumentId>| {
        lists.get(&parent).cloned().unwrap_or_default()
    };

    let in_tree: HashSet<DocumentId> = tree.documents.iter().map(|document| document.id).collect();
    // The documents the saved index will hold: a document is saved only
    // under a parent that will be there. The tree lists parents before
    // their children.
    let mut present: HashSet<DocumentId> = saved_by_id
        .keys()
        .filter(|document_id| in_tree.contains(document_id))
        .copied()
        .collect();
    let mut documents = MergedDocuments::default();
    for document in &tree.documents {
        if document
            .parent
            .is_some_and(|parent_id| !present.contains(&parent_id))
        {
            // Its parent waits for its copy: it waits with it.
            present.remove(&document.id);
            continue;
        }
        let rows_changed = document.kind == DocumentKind::Database
            && listed(&tree_lists, Some(document.id)) != listed(&saved_lists, Some(document.id));
        let fields_changed = saved_by_id
            .get(&document.id)
            .is_none_or(|saved| TreeDocument::from(*saved) != *document);
        if !(merged.contains(&document.id) || fields_changed || rows_changed) {
            continue;
        }
        match document.kind {
            DocumentKind::Page | DocumentKind::Database => {
                // No copy here yet: saved with the next exchange.
                let Some(mut page) = load_page_without_rows(connection, document.id)? else {
                    continue;
                };
                fill_rows(&mut page, Some(tree));
                take_tree_fields(&mut page, document);
                present.insert(page.id);
                documents.pages.push(page);
            }
            DocumentKind::Whiteboard => {
                // No copy here yet: saved with the next exchange.
                let Some(mut whiteboard) = load_whiteboard(connection, document.id)? else {
                    continue;
                };
                whiteboard.parent = document.parent;
                whiteboard.title.clone_from(&document.title);
                whiteboard.icon.clone_from(&document.icon);
                whiteboard.trashed_at = document.trashed_at;
                present.insert(whiteboard.id);
                documents.whiteboards.push(whiteboard);
            }
        }
    }

    documents.removed = saved_index
        .iter()
        .map(|document| document.id)
        .filter(|document_id| !in_tree.contains(document_id))
        .collect();
    let parents: HashSet<Option<DocumentId>> = saved_lists
        .keys()
        .chain(tree_lists.keys())
        .copied()
        .collect();
    for parent in parents {
        let tree_list = listed(&tree_lists, parent);
        if tree_list != listed(&saved_lists, parent) {
            documents.orders.push((parent, tree_list));
        }
    }
    if tree.name.is_some() && tree.name != load_workspace_name_from(connection)? {
        documents.name.clone_from(&tree.name);
    }
    if tree.settings.is_some() && tree.settings != load_settings_from(connection)? {
        documents.settings.clone_from(&tree.settings);
    }
    if tree.favourites != load_favourites_from(connection)? {
        documents.favourites = Some(tree.favourites.clone());
    }
    Ok(documents)
}

/// The documents listed under each parent (`None`: the top level), in
/// the order given, leaving out those in the Bin.
fn listed_by_parent(
    documents: impl Iterator<Item = (DocumentId, Option<DocumentId>, Option<u64>)>,
) -> HashMap<Option<DocumentId>, Vec<DocumentId>> {
    let mut lists: HashMap<Option<DocumentId>, Vec<DocumentId>> = HashMap::new();
    for (document_id, parent, trashed_at) in documents {
        if trashed_at.is_none() {
            lists.entry(parent).or_default().push(document_id);
        }
    }
    lists
}

/// Gives `page` what the workspace's copy says of it: the workspace's copy
/// is the authority on where a document is, and on what the sidebar shows
/// of it.
fn take_tree_fields(page: &mut Page, document: &TreeDocument) {
    page.parent = document.parent;
    if page.title() != document.title {
        let title_end = page.title().len();
        page.replace_text(0, 0..title_end, &document.title);
    }
    page.icon.clone_from(&document.icon);
    page.trashed_at = document.trashed_at;
}

fn damaged(document_id: DocumentId, error: &crate::crdt::CrdtError) -> StoreError {
    StoreError::DamagedPage(
        document_id,
        crate::storage::PageFormatError::Damaged(error.to_string()),
    )
}

#[cfg(test)]
mod tests;
