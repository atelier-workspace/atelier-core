//! Workspaces: every document of a user, organized as a tree.
//!
//! A workspace may hold thousands of pages, so it works on two levels (ADR
//! 0004 in the docs repository):
//!
//! - **the index**: one light [`DocumentInfo`] per document (title, icon,
//!   parent, sub-pages), always in memory. It is all the sidebar,
//!   breadcrumbs and page blocks need;
//! - **contents**: the blocks of a page or the cards of a whiteboard,
//!   loaded only when it is opened, and kept in a small cache so going
//!   back and forward is instant.
//!
//! Both live in a [`PageStore`]: the encrypted database on disk, or memory.
//! [`Workspace::open`] reads the index from it; [`Workspace::save_changes`]
//! writes back everything that changed since the last save, in one
//! transaction (the app calls it 1 second after the last change, ADR 0007).
//!
//! Every change to a page goes through [`Workspace::edit_page`], which keeps
//! the index in step with the page (its title, icon and sub-pages), lets the
//! undo history keep the page as it was, and marks it as unsaved.
//!
//! A workspace saved by a newer Atelier that this version can still read
//! opens **read-only** (ADR 0039, [`Workspace::is_read_only`]): every
//! method that would change it refuses before changing anything, the way
//! it refuses an unknown document (`None`, `false`, or an error saying
//! the workspace is read-only), and nothing is ever written to its store.
//!
//! - `databases`: databases and their rows ([`Workspace::open_database`]);
//! - `whiteboards`: whiteboards and their cards
//!   ([`Workspace::create_whiteboard`], ADR 0025);
//! - `history`: undo and redo ([`Workspace::undo`]);
//! - `store`: the [`PageStore`] trait, its errors and its in-memory version;
//! - `invariants`: the rules a workspace always respects, checked by
//!   [`Workspace::validate`];
//! - `trash`: the trash ([`Workspace::move_to_trash`], ADR 0011);
//! - `links`: how a document is listed by its parent (a page block, a
//!   database row, a whiteboard card), for every operation on the tree.

mod assets;
mod atelier_import;
mod board_elements;
mod collapsing;
mod database_lock;
mod database_views;
mod databases;
mod favourites;
mod history;
mod import_report;
mod importing;
mod invariants;
mod keyring;
mod links;
mod moving;
mod name;
mod new_key;
mod page_history;
mod placing;
#[cfg(test)]
mod read_only_tests;
mod reminders;
mod row_copies;
mod search;
mod settings;
mod shown_names;
mod store;
mod sync_copies;
mod sync_devices;
mod sync_exchange;
mod sync_packet;
mod trash;
mod versions;
mod whiteboard_embeds;
mod whiteboards;

pub(crate) use assets::ReadStoredAssets;
pub use assets::{
    AssetError, AssetReader, CloseError, ImageKind, MAX_FILE_BYTES, MAX_IMAGE_BYTES, PendingAsset,
    image_size,
};
pub use board_elements::{LinkDirection, LinkedPage};
pub use database_views::{DataSourceState, ViewSource, ViewStart, ViewsOwner};
pub use history::{Actor, EditKind, PageCaret};
pub use importing::{
    ImportDestination, ImportJob, ImportProgress, ImportReport, ImportedPageNotes, ReportedNote,
    WebCover,
};
pub use invariants::WorkspaceError;
pub use keyring::{FormerKey, KeyringChange, KeyringContents, KeyringWorkspace};
pub use moving::{MANY_ROWS_TO_COPY, PagePlace};
pub use new_key::NewKey;
pub use page_history::{HistoryError, VersionId, VersionSummary};
pub(crate) use page_history::{
    PrunableVersion, SavedState, archives_old_content, versions_to_prune,
};
pub use reminders::UpcomingReminder;
pub use row_copies::PastedRows;
pub use settings::WorkspaceSettings;
pub(crate) use store::settings_from_bytes;
pub use store::{
    DocumentFacts, MemoryPageStore, PageStore, SavedWhiteboard, StoreChanges, StoreError,
    StoredDocument, TidyUp,
};
pub use sync_copies::{CopyDifference, ItemCounts, SyncCopyCheck, SyncCopyDifference};
pub(crate) use sync_copies::{compare_copy, compare_whiteboard_copy};
pub use sync_devices::{MAX_DEVICE_NAME_CHARS, SyncDevice, SyncDeviceChange, SyncDeviceId};
pub use sync_exchange::{ReceivedChanges, SyncChanges, SyncVersions};
pub use sync_packet::{SYNC_PACKET_FORMAT_VERSION, SyncMessage, SyncPacketError};
pub use versions::{WorkspaceUpgrade, WorkspaceVersions};
pub(crate) use versions::{time_from_text, time_to_text};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::block::BlockKind;
use crate::crypto::{DeviceSyncSecret, KeyVault, SyncKeys, WorkspaceKey};
use crate::database::PagePropertiesValues;
use crate::dates::TextDate;
use crate::ids::{AssetId, DocumentId, WorkspaceId};
use crate::page::{InvariantError, Page, PageCover, PageIcon, ViewBlock};
use crate::whiteboard::{DocumentConnection, SceneName, Strokes, Whiteboard};
use history::UndoHistory;

/// How many pages stay loaded, at most, besides the pages in view (see
/// [`Workspace::set_pages_in_view`]). The last pages visited stay in
/// memory, so back and forward don't wait for storage; older ones are
/// released (they are already in the store). Pages with unsaved changes
/// are never released, so the cache can grow past this until the next
/// save.
const LOADED_PAGES_CAPACITY: usize = 16;

/// What kind of document an index entry describes. Every kind lives in
/// the same tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentKind {
    /// A page of blocks.
    Page,
    /// A database: a page showing a table of its rows (ADR 0008).
    Database,
    /// A whiteboard: an infinite canvas holding cards (ADR 0025). Unlike
    /// databases, it is not a [`Page`]: it is a [`Whiteboard`].
    Whiteboard,
}

impl DocumentKind {
    /// The kind whose name is the first word of `query`, and what is typed
    /// after it: `db trip` asks for the databases about "trip". `None` when
    /// the first word isn't the whole name of a kind.
    ///
    /// ```
    /// use atelier_core::DocumentKind;
    ///
    /// let (kind, rest) = DocumentKind::named_by("db trip").unwrap();
    /// assert_eq!((kind, rest), (DocumentKind::Database, "trip"));
    /// assert_eq!(DocumentKind::named_by("data"), None);
    /// ```
    pub fn named_by(query: &str) -> Option<(Self, &str)> {
        let query = query.trim();
        let (name, rest) = query.split_once(char::is_whitespace).unwrap_or((query, ""));
        let kind = match name.to_lowercase().as_str() {
            "page" | "pages" => DocumentKind::Page,
            "db" | "database" | "databases" => DocumentKind::Database,
            "whiteboard" | "whiteboards" | "board" | "boards" => DocumentKind::Whiteboard,
            _ => return None,
        };
        Some((kind, rest.trim_start()))
    }

    /// The kind of `page`: a database if it holds one.
    pub fn of_page(page: &Page) -> Self {
        if page.is_database() {
            DocumentKind::Database
        } else {
            DocumentKind::Page
        }
    }
}

/// The light description of one document, always kept in memory: enough to
/// draw the sidebar, a breadcrumb or a page block without loading the
/// document itself (a few hundred bytes per document).
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentInfo {
    /// The document described.
    pub id: DocumentId,
    /// Whether it is a page, a database or a whiteboard.
    pub kind: DocumentKind,
    /// The document that contains it, `None` at the top level.
    pub parent: Option<DocumentId>,
    /// Its title, as typed (may be empty: the apps show "Untitled").
    pub title: String,
    /// Its icon, if it has one.
    pub icon: Option<PageIcon>,
    /// The documents it contains: in the order of their page blocks for a
    /// page, the rows in their order for a database, the cards back to
    /// front for a whiteboard.
    pub children: Vec<DocumentId>,
    /// When it was moved to the trash, `None` if it isn't there. A trashed
    /// document keeps its `parent` (where it goes back when restored), but
    /// is listed neither there nor at the top level (ADR 0011).
    pub trashed_at: Option<u64>,
    /// The pages it mentions (`@Page`), or that a whiteboard links to, once
    /// each, in reading order: what
    /// [`Workspace::backlinks`] reads, without loading any page.
    pub mentions: Vec<DocumentId>,
    /// Its dates with a reminder, for [`Workspace::upcoming_reminders`].
    pub reminders: Vec<TextDate>,
    /// The image of its cover, if it has one: which images are still used
    /// is known without loading any page.
    pub cover: Option<AssetId>,
    /// The assets its blocks or a whiteboard's elements use (see
    /// [`Page::block_assets`]: images and files), for the same reason.
    pub block_assets: Vec<AssetId>,
    /// The databases its view blocks show (see [`Page::view_blocks`]): the
    /// sidebar lists them under the page, and a database made in a page is
    /// known to be still shown, without loading any page (ADR 0023).
    pub view_blocks: Vec<ViewBlock>,
    /// For a database: whether it was made by a view block in a page
    /// ([`Database::is_made_in_a_page`](crate::Database::is_made_in_a_page)).
    pub made_in_a_page: bool,
    /// For a whiteboard: the documents its arrows join, what
    /// [`Workspace::linked_pages`] reads without loading any board.
    pub connections: Vec<DocumentConnection>,
    /// For a whiteboard: its scenes by name (see
    /// [`Whiteboard::scene_names`]), which pages name without loading any
    /// board.
    pub scenes: Vec<SceneName>,
}

impl DocumentInfo {
    /// The index entry describing `page`, read from the page itself.
    fn of_page(page: &Page) -> Self {
        Self {
            id: page.id,
            kind: DocumentKind::of_page(page),
            parent: page.parent,
            title: page.title().to_string(),
            icon: page.icon.clone(),
            children: sub_pages_of(page),
            trashed_at: page.trashed_at,
            mentions: page.mentioned_pages(),
            reminders: page.reminders(),
            cover: page.cover.and_then(PageCover::image),
            block_assets: page.block_assets(),
            view_blocks: page.view_blocks(),
            made_in_a_page: made_in_a_page(page),
            connections: Vec::new(),
            scenes: Vec::new(),
        }
    }

    /// The index entry describing `whiteboard`, read from the whiteboard
    /// itself.
    fn of_whiteboard(whiteboard: &Whiteboard) -> Self {
        Self {
            id: whiteboard.id,
            kind: DocumentKind::Whiteboard,
            parent: whiteboard.parent,
            title: whiteboard.title.clone(),
            icon: whiteboard.icon.clone(),
            children: whiteboard.sub_documents(),
            trashed_at: whiteboard.trashed_at,
            mentions: whiteboard.linked_documents(),
            reminders: Vec::new(),
            cover: None,
            block_assets: whiteboard.assets(),
            view_blocks: Vec::new(),
            made_in_a_page: false,
            connections: whiteboard.document_connections(),
            scenes: whiteboard.scene_names(),
        }
    }
}

/// Whether `page` is a database made by a view block in a page.
pub(crate) fn made_in_a_page(page: &Page) -> bool {
    page.database
        .as_ref()
        .is_some_and(|database| database.is_made_in_a_page())
}

/// The sub-pages of a page: in the order of their page blocks, or the rows
/// of a database.
fn sub_pages_of(page: &Page) -> Vec<DocumentId> {
    if let Some(database) = &page.database {
        return database.source().rows().to_vec();
    }
    page.blocks
        .iter()
        .filter_map(|block| block.kind.linked_page())
        .collect()
}

/// What [`Workspace::delete_page`] or [`Workspace::move_to_trash`] took out
/// of the tree, so the app can update what it shows (leave a deleted page,
/// move the cursor up in the parent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDeletion {
    /// The parent of the deleted page, `None` if it was a top-level page.
    pub parent: Option<DocumentId>,
    /// The index the page block had in the parent, `None` for a top-level
    /// page.
    pub page_block_index: Option<usize>,
    /// The page and its sub-pages, at every depth.
    pub deleted_documents: Vec<DocumentId>,
}

/// All the documents of one user, as a tree of pages.
///
/// # Invariants
///
/// Checked by [`Workspace::validate`], which the tests call after every
/// operation:
///
/// - every loaded page is valid, and agrees with its index entry (parent,
///   title, icon, sub-pages);
/// - each top-level document is listed once among the top-level documents,
///   and every other document is listed once among its parent's children
///   (for a page: exactly one page block in its parent points to it),
///   except documents in the trash, listed nowhere;
/// - every listed id exists in the index;
/// - following parents always ends at the top level (no cycles);
/// - every document with unsaved changes is loaded (so nothing unsaved is
///   ever lost by releasing it).
pub struct Workspace {
    /// Every document, light: always in memory.
    index: HashMap<DocumentId, DocumentInfo>,
    /// Top-level documents, in sidebar order.
    root_documents: Vec<DocumentId>,
    /// Full contents of the pages in use.
    loaded_pages: HashMap<DocumentId, Page>,
    /// Full contents of the whiteboards in use. They share the loading
    /// rules of pages: `recently_used`, `pages_in_view` and the unsaved
    /// documents count both.
    loaded_whiteboards: HashMap<DocumentId, Whiteboard>,
    /// The strokes of the loaded whiteboards as the store holds them: what
    /// changed since is found by comparing, and only those tiles are
    /// written (ADR 0068). A loaded whiteboard missing here is written
    /// whole.
    saved_strokes: HashMap<DocumentId, Strokes>,
    /// The property values of database rows that are not loaded, read when
    /// their database was opened. A page is never both here and in
    /// `loaded_pages`: a loaded page holds its own values.
    unloaded_property_values: HashMap<DocumentId, PagePropertiesValues>,
    /// The databases whose rows all had their values in memory, with the
    /// revision when that was checked: until the next change, opening them
    /// again has nothing to check (see [`Workspace::open_database`]).
    databases_with_all_values: HashMap<DocumentId, u64>,
    /// Loaded pages, most recently used first: the last ones are released
    /// first when the cache is full.
    recently_used: VecDeque<DocumentId>,
    /// The pages the app shows right now: never released, and not counted
    /// in [`LOADED_PAGES_CAPACITY`].
    pages_in_view: HashSet<DocumentId>,
    /// Where documents are saved, and read back from.
    store: Box<dyn PageStore>,
    /// Documents created or changed since the last save.
    unsaved_documents: HashSet<DocumentId>,
    /// Documents deleted since the last save.
    deleted_documents: HashSet<DocumentId>,
    /// Whether the list of top-level documents changed since the last save.
    root_order_changed: bool,
    /// Goes up by one with every change (see [`Workspace::revision`]).
    revision: u64,
    /// See [`Workspace::own_saves`].
    own_saves: u64,
    /// Whether the store is known to be marked as holding changes no other
    /// device has.
    is_marked_unshared: bool,
    /// Pages that could not be read from the store, waiting for the app to
    /// show them (see [`Workspace::take_load_errors`]).
    load_errors: Vec<StoreError>,
    /// Pages that broke a rule when they were read, and were repaired (see
    /// [`Workspace::take_page_repairs`]).
    page_repairs: Vec<(DocumentId, InvariantError)>,
    /// Steps that can be undone and redone.
    history: UndoHistory,
    /// Images added and not saved yet. Saved ones are read from the store
    /// when asked for, and not kept: images are large.
    loaded_assets: HashMap<AssetId, Arc<[u8]>>,
    /// Images added since the last save.
    unsaved_assets: HashSet<AssetId>,
    /// The settings (see [`Workspace::settings`]).
    settings: WorkspaceSettings,
    /// Which versions of Atelier made and changed it (see
    /// [`Workspace::versions`]).
    versions: WorkspaceVersions,
    /// Whether the settings changed since the last save.
    settings_changed: bool,
    /// The workspace's name (see [`Workspace::name`]).
    name: String,
    /// Whether the name changed since the last save.
    name_changed: bool,
    /// The favourite documents, in order, those in the Bin included (see
    /// [`Workspace::favourites`]).
    favourites: Vec<DocumentId>,
    /// Whether the favourites changed since the last save.
    favourites_changed: bool,
}

impl Workspace {
    /// Creates an empty workspace, which keeps its pages in memory: for the
    /// tests and the generated workspaces. Nothing survives quitting.
    pub fn new() -> Self {
        Self::empty(Box::new(MemoryPageStore::default()))
    }

    /// Opens the workspace saved in `store`: reads every document's index
    /// entry (page contents are read later, when opened). An empty store
    /// gives an empty workspace.
    ///
    /// Fails if the store can't be read, or if its documents don't form a
    /// valid tree (a missing parent, a cycle…): a damaged workspace is
    /// reported, never half opened.
    pub fn open(store: impl PageStore + 'static) -> Result<Self, StoreError> {
        Self::open_boxed(Box::new(store))
    }

    /// [`Workspace::open`], for a store that is already boxed.
    fn open_boxed(store: Box<dyn PageStore>) -> Result<Self, StoreError> {
        let mut workspace = Self::empty(store);
        workspace.read_index()?;
        workspace
            .validate()
            .map_err(StoreError::InconsistentIndex)?;
        Ok(workspace)
    }

    /// Reads every document's index entry, the settings, the name, the
    /// favourites and the versions from the store, in place of those in
    /// memory: at opening, and after changes from another device were
    /// saved. Doesn't validate: the caller does.
    ///
    /// Fails, changing nothing, if the store can't be read or a document is
    /// listed under a parent that doesn't exist.
    fn read_index(&mut self) -> Result<(), StoreError> {
        let stored_documents = self.store.load_index()?;
        let settings = self.store.load_settings()?.unwrap_or_default();
        let name = self.store.load_workspace_name()?.unwrap_or_default();
        let favourites = self.store.load_favourites()?;
        let versions = self.store.load_versions()?;
        let mut root_documents = Vec::new();
        let mut children_by_parent: HashMap<DocumentId, Vec<DocumentId>> = HashMap::new();
        for document in &stored_documents {
            // A trashed document is listed nowhere: the trash finds it by
            // its date (see `Workspace::trash`).
            if document.trashed_at.is_some() {
                continue;
            }
            match document.parent {
                None => root_documents.push(document.id),
                Some(parent_id) => children_by_parent
                    .entry(parent_id)
                    .or_default()
                    .push(document.id),
            }
        }
        let mut index = HashMap::with_capacity(stored_documents.len());
        for document in stored_documents {
            let children = children_by_parent.remove(&document.id).unwrap_or_default();
            let info = DocumentInfo {
                id: document.id,
                kind: document.kind,
                parent: document.parent,
                title: document.title,
                icon: document.icon,
                children,
                trashed_at: document.trashed_at,
                mentions: document.mentions,
                reminders: document.reminders,
                cover: document.cover,
                block_assets: document.block_assets,
                view_blocks: document.view_blocks,
                made_in_a_page: document.made_in_a_page,
                connections: document.connections,
                scenes: document.scenes,
            };
            index.insert(info.id, info);
        }
        // Children listed under a parent that doesn't exist.
        if let Some(orphan) = children_by_parent.values().flatten().next() {
            return Err(StoreError::InconsistentIndex(
                WorkspaceError::MisplacedDocument(*orphan),
            ));
        }
        self.index = index;
        self.root_documents = root_documents;
        self.settings = settings;
        self.versions = versions;
        self.name = name;
        self.favourites = favourites;
        Ok(())
    }

    /// A workspace with no documents, saving to `store`.
    fn empty(store: Box<dyn PageStore>) -> Self {
        Self {
            index: HashMap::new(),
            root_documents: Vec::new(),
            loaded_pages: HashMap::new(),
            loaded_whiteboards: HashMap::new(),
            saved_strokes: HashMap::new(),
            unloaded_property_values: HashMap::new(),
            databases_with_all_values: HashMap::new(),
            recently_used: VecDeque::new(),
            pages_in_view: HashSet::new(),
            store,
            unsaved_documents: HashSet::new(),
            deleted_documents: HashSet::new(),
            root_order_changed: false,
            revision: 0,
            own_saves: 0,
            is_marked_unshared: false,
            load_errors: Vec::new(),
            page_repairs: Vec::new(),
            history: UndoHistory::default(),
            settings: WorkspaceSettings::default(),
            versions: WorkspaceVersions::default(),
            settings_changed: false,
            name: String::new(),
            name_changed: false,
            favourites: Vec::new(),
            favourites_changed: false,
            loaded_assets: HashMap::new(),
            unsaved_assets: HashSet::new(),
        }
    }

    // --- Saving -------------------------------------------------------------

    /// A number that goes up with every change to the workspace (editing,
    /// creating, deleting, undoing), and never otherwise: opening or saving
    /// a page leaves it as it is. The app compares it between frames to know
    /// when to restart its "save in 1 second" timer.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether something changed since the last save.
    pub fn has_unsaved_changes(&self) -> bool {
        !self.unsaved_documents.is_empty()
            || !self.deleted_documents.is_empty()
            || self.root_order_changed
            || self.settings_changed
            || self.name_changed
            || self.favourites_changed
            || !self.unsaved_assets.is_empty()
    }

    /// What a backup of this workspace copies: its database file and key
    /// (ADR 0032). `Ok(None)` for a workspace that lives in memory. A
    /// backup copies what was **saved**: save the changes first.
    ///
    /// Fails if the database can't be read, or has no workspace id (a
    /// database opened outside a workspace folder, in tests).
    pub fn backup_source(&self) -> Result<Option<crate::BackupSource>, StoreError> {
        self.store.backup_source()
    }

    /// The keys this workspace's sync packets are sealed with, derived
    /// from its key (ADR 0083 §4): every device that opened the workspace
    /// with its recovery phrase gets the same.
    ///
    /// `Ok(None)` for a workspace that doesn't sync: one in memory, one
    /// not encrypted (tests), or a read-only one (opened by an older
    /// Atelier, it must not take changes in).
    ///
    /// Fails if the database can't be read, or has no workspace id.
    pub fn sync_keys(&self) -> Result<Option<SyncKeys>, StoreError> {
        Ok(self
            .store
            .backup_source()?
            .and_then(|source| source.key().map(SyncKeys::new)))
    }

    /// The workspace's id and key, to give to a device that pairs with this
    /// one once its user allowed it: the key opens everything, so nothing
    /// else should ask for it. `Ok(None)` for a workspace that doesn't sync.
    ///
    /// # Errors
    ///
    /// Like [`Workspace::sync_keys`].
    pub fn key_to_give(&self) -> Result<Option<(WorkspaceId, WorkspaceKey)>, StoreError> {
        Ok(self.store.backup_source()?.and_then(|source| {
            let key = source.key()?.clone();
            Some((source.workspace_id(), key))
        }))
    }

    /// Lets this device, removed earlier from the workspace's devices, sync
    /// again: a device that pairs with it gave the workspace `granted`, so
    /// it takes a new sync secret, kept in `vault`, and is a new device to
    /// the others. What it holds stays, and is merged once it syncs. The
    /// app then starts its sync.
    ///
    /// Returns `false`, changing nothing, if `granted` is another workspace.
    ///
    /// # Errors
    ///
    /// Like [`Workspace::sync_keys`], and [`StoreError::Key`] if the secret
    /// can't be drawn or kept.
    pub fn rejoin_sync(
        &self,
        granted: WorkspaceId,
        vault: &mut dyn KeyVault,
    ) -> Result<bool, StoreError> {
        if self.key_to_give()?.map(|(held, _)| held) != Some(granted) {
            return Ok(false);
        }
        let secret = DeviceSyncSecret::generate().map_err(StoreError::Key)?;
        vault
            .store_sync_secret(granted, &secret)
            .map_err(StoreError::Key)?;
        Ok(true)
    }

    /// Writes every change since the last save to the store, in one
    /// transaction: created and changed pages, deleted documents, the
    /// order of pages that moved, the settings, the name and the favourites. Does nothing if nothing
    /// changed.
    ///
    /// If it fails, nothing was saved and the changes are kept: the next
    /// call tries again.
    ///
    /// A read-only workspace saves nothing: a page repaired as it opened
    /// (ADR 0041) stays repaired in memory only.
    pub fn save_changes(&mut self) -> Result<(), StoreError> {
        self.save_changes_at(trash::seconds_since_1970())
    }

    /// [`Workspace::save_changes`] as if the clock said `now` (seconds
    /// since 1970, UTC): the page history's rules measure the time between
    /// saves (ADR 0079), which tests and benchmarks need to control.
    pub fn save_changes_at(&mut self, now: u64) -> Result<(), StoreError> {
        if self.is_read_only() {
            return Ok(());
        }
        if !self.has_unsaved_changes() {
            return Ok(());
        }
        let saved_pages: Vec<&Page> = self
            .unsaved_documents
            .iter()
            .filter_map(|document_id| self.loaded_pages.get(document_id))
            .collect();
        let saved_whiteboards: Vec<SavedWhiteboard<'_>> = self
            .unsaved_documents
            .iter()
            .filter_map(|document_id| self.loaded_whiteboards.get(document_id))
            .map(|whiteboard| SavedWhiteboard {
                whiteboard,
                strokes_before: self.saved_strokes.get(&whiteboard.id),
            })
            .collect();
        // A changed page may have gained, lost or reordered sub-pages.
        let mut orders: Vec<(Option<DocumentId>, &[DocumentId])> = self
            .unsaved_documents
            .iter()
            .filter_map(|document_id| self.index.get(document_id))
            .map(|info| (Some(info.id), info.children.as_slice()))
            .collect();
        if self.root_order_changed {
            orders.push((None, self.root_documents.as_slice()));
        }
        // A favourite deleted for good leaves the saved list, even when the
        // list itself didn't change.
        let favourite_deleted = self
            .favourites
            .iter()
            .any(|document_id| self.deleted_documents.contains(document_id));
        let favourites =
            (self.favourites_changed || favourite_deleted).then(|| self.favourites_to_save());
        let saved_by = self.undo_actor().cloned().unwrap_or_default();
        let changes = StoreChanges {
            sync_devices: &[],
            keyring: &[],
            saved_at: now,
            saved_by,
            saved_pages,
            saved_whiteboards,
            removed_documents: self.deleted_documents.iter().copied().collect(),
            orders,
            settings: self.settings_changed.then_some(&self.settings),
            workspace_name: self.name_changed.then_some(self.name.as_str()),
            favourites: favourites.as_deref(),
            saved_assets: self
                .unsaved_assets
                .iter()
                .filter_map(|asset_id| {
                    let bytes = self.loaded_assets.get(asset_id)?;
                    Some((*asset_id, bytes.as_ref()))
                })
                .collect(),
        };
        if !self.is_marked_unshared {
            // Before the save: a mark too many is taken off at the next
            // exchange, one missing would lose the change in a deletion.
            self.store.set_unshared_changes(true)?;
        }
        self.store.save_changes(&changes)?;
        self.is_marked_unshared = true;
        self.own_saves += 1;
        for document_id in &self.unsaved_documents {
            if let Some(whiteboard) = self.loaded_whiteboards.get(document_id) {
                self.saved_strokes
                    .insert(*document_id, whiteboard.strokes.clone());
            }
        }
        self.settings_changed = false;
        self.name_changed = false;
        self.favourites_changed = false;
        // Saved images are read again from the store when needed.
        for asset_id in self.unsaved_assets.drain() {
            self.loaded_assets.remove(&asset_id);
        }
        self.unsaved_documents.clear();
        self.deleted_documents.clear();
        self.root_order_changed = false;
        // Pages kept in memory only because they were unsaved can go now.
        self.release_old_pages();
        Ok(())
    }

    // --- Settings -----------------------------------------------------------

    /// The workspace's settings: the defaults until the user changes them.
    pub fn settings(&self) -> &WorkspaceSettings {
        &self.settings
    }

    /// Which versions of Atelier made the workspace and last changed its
    /// format, read when it opened: what Settings › About shows.
    pub fn versions(&self) -> &WorkspaceVersions {
        &self.versions
    }

    /// Whether the workspace is read-only: saved by a newer Atelier that
    /// this version can read but not write (ADR 0039). Every change is
    /// then refused, and nothing is written: [`save_changes`] and
    /// [`close`] save nothing.
    ///
    /// [`save_changes`]: Workspace::save_changes
    /// [`close`]: Workspace::close
    pub fn is_read_only(&self) -> bool {
        self.store.is_read_only()
    }

    /// This workspace, read-only from now on ([`is_read_only`]): its
    /// unsaved changes are saved first, then nothing more is ever written.
    /// The undo history is dropped: nothing can be undone any more.
    ///
    /// A newer Atelier's workspace opens read-only by itself
    /// (`NewerWorkspace::open_read_only`); this is for the apps' tests,
    /// and to try the read-only mode on any workspace.
    ///
    /// Fails, giving nothing back, if the unsaved changes can't be saved.
    ///
    /// [`is_read_only`]: Workspace::is_read_only
    pub fn into_read_only(mut self) -> Result<Workspace, StoreError> {
        self.save_changes()?;
        let store = std::mem::replace(&mut self.store, Box::new(MemoryPageStore::default()));
        self.store = Box::new(store::ReadOnlyStore(store));
        self.history = UndoHistory::default();
        Ok(self)
    }

    /// Changes the settings. They are saved with the next
    /// [`Workspace::save_changes`], and are not a step of undo. Setting the
    /// same settings again changes nothing.
    pub fn set_settings(&mut self, settings: WorkspaceSettings) {
        if self.is_read_only() {
            return;
        }
        if settings == self.settings {
            return;
        }
        self.settings = settings;
        self.settings_changed = true;
        // The app's autosave watches the revision.
        self.revision += 1;
    }

    /// Pages that could not be read from the store since the last call (a
    /// damaged page, a failing disk): the app shows them to the user. Such a
    /// page stays in the sidebar but can't be opened.
    pub fn take_load_errors(&mut self) -> Vec<StoreError> {
        std::mem::take(&mut self.load_errors)
    }

    /// The pages read since the last call that broke a rule and were
    /// repaired as they opened, with the rule each broke (ADR 0026).
    /// Nothing was lost; each is saved repaired with the next save. A
    /// repair means an editing operation has a bug: the apps log it.
    pub fn take_page_repairs(&mut self) -> Vec<(DocumentId, InvariantError)> {
        std::mem::take(&mut self.page_repairs)
    }

    /// Records that a document was created or changed.
    fn mark_unsaved(&mut self, document_id: DocumentId) {
        self.deleted_documents.remove(&document_id);
        self.unsaved_documents.insert(document_id);
        self.revision += 1;
    }

    /// Records that a document was deleted.
    fn mark_deleted(&mut self, document_id: DocumentId) {
        self.unsaved_documents.remove(&document_id);
        self.deleted_documents.insert(document_id);
        self.revision += 1;
    }

    // --- Reading the tree ---------------------------------------------------

    /// The index entry of a document, `None` if there is no such document.
    pub fn info(&self, document_id: DocumentId) -> Option<&DocumentInfo> {
        self.index.get(&document_id)
    }

    /// The pages that mention `page_id` (`@Page`), by title, leaving out
    /// pages in the trash and the page itself: the "Backlinks" of a page.
    /// It reads the index only, so pages that are not loaded count too.
    pub fn backlinks(&self, page_id: DocumentId) -> Vec<DocumentId> {
        let mut mentioning: Vec<&DocumentInfo> = self
            .index
            .values()
            .filter(|info| {
                info.id != page_id && info.mentions.contains(&page_id) && !self.is_in_trash(info.id)
            })
            .collect();
        mentioning.sort_by(|first, second| {
            first
                .title
                .to_lowercase()
                .cmp(&second.title.to_lowercase())
                .then(first.id.cmp(&second.id))
        });
        mentioning.into_iter().map(|info| info.id).collect()
    }

    /// The documents whose title contains `query`, ignoring case, for the
    /// `@` menu: titles starting with it first, then the others, each group
    /// by title. Documents in the trash are left out; an empty query
    /// matches every other document.
    ///
    /// A query starting with the name of a kind lists the documents of that
    /// kind first (see [`DocumentKind::named_by`]): `db` every database,
    /// `db trip` those with "trip" in their title. The documents with the
    /// words themselves in their title follow.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// workspace.create_page("Budget");
    /// let trips = workspace.create_database("Trips");
    /// assert_eq!(workspace.documents_matching("db"), [trips]);
    /// ```
    pub fn documents_matching(&self, query: &str) -> Vec<DocumentId> {
        let Some((kind, rest)) = DocumentKind::named_by(query) else {
            return self.documents_titled(query, None);
        };
        let mut matching = self.documents_titled(rest, Some(kind));
        let of_the_kind: HashSet<DocumentId> = matching.iter().copied().collect();
        matching.extend(
            self.documents_titled(query.trim(), None)
                .into_iter()
                .filter(|document| !of_the_kind.contains(document)),
        );
        matching
    }

    /// The documents of `kind` (of any kind when `None`) with `query` in
    /// their title, in the order of [`Workspace::documents_matching`].
    fn documents_titled(&self, query: &str, kind: Option<DocumentKind>) -> Vec<DocumentId> {
        let query = query.to_lowercase();
        let mut matching: Vec<(bool, String, DocumentId)> = self
            .index
            .values()
            .filter(|info| kind.is_none_or(|kind| info.kind == kind))
            .filter(|info| !self.is_in_trash(info.id))
            .filter_map(|info| {
                let title = info.title.to_lowercase();
                let starts_with_query = title.starts_with(&query);
                let matches = starts_with_query || title.contains(&query);
                matches.then_some((!starts_with_query, title, info.id))
            })
            .collect();
        // `false` sorts first: the titles starting with the query.
        matching.sort();
        matching.into_iter().map(|(_, _, id)| id).collect()
    }

    /// Top-level documents, in sidebar order.
    pub fn root_documents(&self) -> &[DocumentId] {
        &self.root_documents
    }

    /// Number of documents in the workspace, loaded or not.
    pub fn document_count(&self) -> usize {
        self.index.len()
    }

    /// The documents containing `document_id`, from the top level down to
    /// its parent: what a breadcrumb shows before the document itself. Empty
    /// for a top-level document or an unknown id.
    ///
    /// A page in the trash is cut off from where it was: the ancestors stop
    /// at the trashed page.
    pub fn ancestors(&self, document_id: DocumentId) -> Vec<DocumentId> {
        let mut ancestors = Vec::new();
        let parent_unless_trashed = |info: &DocumentInfo| match info.trashed_at {
            Some(_) => None,
            None => info.parent,
        };
        let mut next_parent = self.info(document_id).and_then(parent_unless_trashed);
        while let Some(parent_id) = next_parent {
            // A cycle is a bug that `validate` reports; never loop forever.
            if ancestors.len() >= self.index.len() {
                break;
            }
            ancestors.push(parent_id);
            next_parent = self.info(parent_id).and_then(parent_unless_trashed);
        }
        ancestors.reverse();
        ancestors
    }

    // --- Creating pages -----------------------------------------------------

    /// Creates an empty top-level page, listed last in the sidebar, and
    /// returns its id.
    ///
    /// In a read-only workspace nothing is created: the id returned
    /// belongs to no document, so every later call with it finds nothing.
    pub fn create_page(&mut self, title: impl Into<String>) -> DocumentId {
        let page = Page::new(title);
        let page_id = page.id;
        if self.is_read_only() {
            return page_id;
        }
        self.remember_root_documents_before_change();
        self.remember_before_change(page_id);
        self.root_documents.push(page_id);
        self.root_order_changed = true;
        self.add_loaded_page(page);
        page_id
    }

    /// Creates an empty sub-page of `parent_id` and returns its id.
    ///
    /// Its page block goes at `block_index` in the parent, as with the `/page`
    /// command: an empty paragraph there is replaced; any other block is kept
    /// and the page block goes right below it.
    ///
    /// Returns `None`, and changes nothing, if the parent doesn't exist or
    /// isn't a page (a database or a whiteboard).
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block of the parent.
    pub fn create_sub_page(
        &mut self,
        parent_id: DocumentId,
        block_index: usize,
        title: impl Into<String>,
    ) -> Option<DocumentId> {
        if self.is_read_only() {
            return None;
        }
        // A database lists its rows and a whiteboard its cards: page
        // blocks only go in pages.
        if self.kind_of(parent_id)? != DocumentKind::Page {
            return None;
        }
        let mut sub_page = Page::new(title);
        sub_page.parent = Some(parent_id);
        let sub_page_id = sub_page.id;
        self.edit_page(parent_id, |parent| {
            parent.place_page_block(block_index, BlockKind::Page { page: sub_page_id })
        })?;
        self.remember_before_change(sub_page_id);
        self.add_loaded_page(sub_page);
        Some(sub_page_id)
    }

    // --- Deleting pages -------------------------------------------------------

    /// Deletes a page and all its sub-pages for good, at every depth, and
    /// removes its page block from its parent (or the page from the top
    /// level, or the row from its database). A page in the trash is already
    /// out of the tree: it is just deleted. Returns what was deleted, `None`
    /// if there is no such page. A database is deleted with all its rows.
    ///
    /// The app uses [`Workspace::move_to_trash`] first (ADR 0011). Like
    /// every change, it joins the open undo step: Cmd+Z brings the whole
    /// branch back, until the app quits.
    pub fn delete_page(&mut self, page_id: DocumentId) -> Option<PageDeletion> {
        if self.is_read_only() {
            return None;
        }
        let info = self.info(page_id)?;
        let parent = info.parent;
        let in_the_tree = info.trashed_at.is_none();
        let deleted_documents = self.branch(page_id);
        let page_block_index = if in_the_tree {
            self.detach_from_parent(page_id, parent)
        } else {
            None
        };
        for &document_id in &deleted_documents {
            self.remember_before_change(document_id);
            self.take_document(document_id);
        }
        // A document in the Bin whose parent goes for good would come back
        // at the top level: it is there from now on, as the workspace's
        // sync copy holds no document under one that is gone.
        let left_in_the_bin: Vec<DocumentId> = self
            .index
            .values()
            .filter(|info| {
                info.trashed_at.is_some()
                    && info
                        .parent
                        .is_some_and(|parent_id| deleted_documents.contains(&parent_id))
            })
            .map(|info| info.id)
            .collect();
        for document_id in left_in_the_bin {
            self.set_parent(document_id, None);
        }
        self.remove_mentions_of(&deleted_documents);
        Some(PageDeletion {
            parent,
            page_block_index,
            deleted_documents,
        })
    }

    /// Removes the mentions of pages deleted for good from every page that
    /// still has some, and their links from the whiteboards, in the trash
    /// too: nothing points to a page that is
    /// gone. These edits join the undo step of the deletion, so undo brings
    /// the mentions back with the pages.
    fn remove_mentions_of(&mut self, deleted: &[DocumentId]) {
        let mentioning: Vec<DocumentId> = self
            .index
            .values()
            .filter(|info| info.mentions.iter().any(|page| deleted.contains(page)))
            .map(|info| info.id)
            .collect();
        for page_id in mentioning {
            if self.kind_of(page_id) == Some(DocumentKind::Whiteboard) {
                self.edit_whiteboard(page_id, |board| board.remove_links_to(deleted));
            } else {
                self.edit_page(page_id, |page| page.remove_mentions_of(deleted));
            }
        }
    }

    /// Takes a document out of the tree: removes its page block from its
    /// parent page (returning the index it had), its row from its
    /// database, its card from its whiteboard, or the document from the
    /// top level.
    fn detach_from_parent(
        &mut self,
        document_id: DocumentId,
        parent: Option<DocumentId>,
    ) -> Option<usize> {
        match parent {
            Some(parent_id) => match self.kind_of(parent_id)? {
                // The app wants the index the page block had, to put the
                // cursor back near it.
                DocumentKind::Page => self
                    .edit_page(parent_id, |parent_page| {
                        parent_page.remove_page_block(document_id)
                    })
                    .flatten(),
                DocumentKind::Database | DocumentKind::Whiteboard => {
                    self.take_link(parent_id, document_id);
                    None
                }
            },
            None => {
                self.take_from_top_level(document_id);
                None
            }
        }
    }

    /// A document and everything under it, parents before their children.
    fn branch(&self, document_id: DocumentId) -> Vec<DocumentId> {
        let mut branch = Vec::new();
        let mut pending = vec![document_id];
        while let Some(next_id) = pending.pop() {
            // A cycle is a bug that `validate` reports; never loop forever.
            if branch.contains(&next_id) {
                continue;
            }
            branch.push(next_id);
            if let Some(info) = self.info(next_id) {
                pending.extend(info.children.iter().rev());
            }
        }
        branch
    }

    /// Adds a new page (or one brought back by undo) to the index and to the
    /// loaded pages, as unsaved.
    fn add_loaded_page(&mut self, page: Page) {
        let page_id = page.id;
        self.index.insert(page_id, DocumentInfo::of_page(&page));
        self.unloaded_property_values.remove(&page_id);
        self.loaded_pages.insert(page_id, page);
        self.mark_unsaved(page_id);
        self.mark_recently_used(page_id);
    }

    // --- Opening and editing pages ------------------------------------------

    /// Loads a page if needed, and returns it. Returns `None` if there is no
    /// such page.
    ///
    /// The page joins the most recently used ones, so it stays loaded while
    /// the user works on it.
    pub fn open_page(&mut self, page_id: DocumentId) -> Option<&Page> {
        if !self.load(page_id) {
            return None;
        }
        self.loaded_pages.get(&page_id)
    }

    /// Tells which pages the app shows right now: the open page and the
    /// databases it shows inside it. They stay loaded whatever the number
    /// of other pages used since, so a page showing many databases never
    /// pushes itself out of memory. Replaces the pages given last time;
    /// pages that are no longer in view can be released again.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let notes = workspace.create_page("Notes");
    /// workspace.set_pages_in_view([notes]);
    /// for number in 0..40 {
    ///     workspace.create_page(format!("Page {number}"));
    /// }
    /// workspace.save_changes()?;
    /// assert!(workspace.is_loaded(notes));
    /// # Ok::<(), atelier_core::StoreError>(())
    /// ```
    pub fn set_pages_in_view(&mut self, pages: impl IntoIterator<Item = DocumentId>) {
        let pages_in_view: HashSet<DocumentId> = pages.into_iter().collect();
        if pages_in_view != self.pages_in_view {
            self.pages_in_view = pages_in_view;
            self.release_old_pages();
        }
    }

    /// A page that is already loaded, `None` otherwise. Unlike
    /// [`open_page`](Self::open_page), it never touches the store, so it can
    /// be called on every frame.
    pub fn page(&self, page_id: DocumentId) -> Option<&Page> {
        self.loaded_pages.get(&page_id)
    }

    /// Whether a document's contents (a page's or a whiteboard's) are in
    /// memory right now.
    pub fn is_loaded(&self, document_id: DocumentId) -> bool {
        self.loaded_pages.contains_key(&document_id)
            || self.loaded_whiteboards.contains_key(&document_id)
    }

    /// Changes a page: loads it if needed, runs `edit` on it, then updates
    /// the index from the page (title, icon, sub-pages) and marks it as
    /// unsaved. Returns what `edit` returns, or `None` if there is no such
    /// page (or it can't be read).
    ///
    /// Every change to a page goes through here, so the index never falls
    /// behind:
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let page_id = workspace.create_page("Draft");
    ///
    /// workspace.edit_page(page_id, |page| page.blocks[0].text = "Ideas".into());
    ///
    /// assert_eq!(workspace.info(page_id).unwrap().title, "Ideas");
    /// ```
    pub fn edit_page<R>(
        &mut self,
        page_id: DocumentId,
        edit: impl FnOnce(&mut Page) -> R,
    ) -> Option<R> {
        if self.is_read_only() {
            return None;
        }
        if !self.load(page_id) {
            return None;
        }
        self.remember_before_change(page_id);
        let page = self.loaded_pages.get_mut(&page_id)?;
        let edit_result = edit(page);
        if let Some(info) = self.index.get_mut(&page_id) {
            if info.title != page.title() {
                info.title = page.title().to_string();
            }
            info.icon.clone_from(&page.icon);
            info.children = sub_pages_of(page);
            // Moving to the trash and restoring change these.
            info.parent = page.parent;
            info.trashed_at = page.trashed_at;
            info.mentions = page.mentioned_pages();
            info.reminders = page.reminders();
            info.cover = page.cover.and_then(PageCover::image);
            info.block_assets = page.block_assets();
            info.view_blocks = page.view_blocks();
            info.made_in_a_page = made_in_a_page(page);
        }
        self.mark_unsaved(page_id);
        Some(edit_result)
    }

    /// Makes sure a document (a page or a whiteboard) is loaded and marks
    /// it as just used. Returns `false` if there is no such document, or if
    /// the store can't give it back (the error is kept for
    /// [`Workspace::take_load_errors`]).
    fn load(&mut self, document_id: DocumentId) -> bool {
        let Some(kind) = self.index.get(&document_id).map(|info| info.kind) else {
            return false;
        };
        if !self.is_loaded(document_id) {
            let read = match kind {
                DocumentKind::Page | DocumentKind::Database => self.read_page(document_id),
                DocumentKind::Whiteboard => self.read_whiteboard(document_id),
            };
            if !read {
                return false;
            }
        }
        self.mark_recently_used(document_id);
        true
    }

    /// Reads a page from the store into the loaded pages. Returns `false`,
    /// keeping the error, if the store can't give it back.
    fn read_page(&mut self, page_id: DocumentId) -> bool {
        let (page, broken_rule) = match self.store.load_page_repairing(page_id) {
            Ok(Some((page, broken_rule))) if page.id == page_id => (page, broken_rule),
            Ok(Some((other_page, _))) => {
                self.load_errors.push(StoreError::DamagedIndex(format!(
                    "page {} was saved under the id of page {}",
                    other_page.id.0, page_id.0
                )));
                return false;
            }
            Ok(None) => {
                self.load_errors.push(StoreError::DamagedIndex(format!(
                    "page {} is listed but its content is missing",
                    page_id.0
                )));
                return false;
            }
            Err(error) => {
                self.load_errors.push(error);
                return false;
            }
        };
        self.unloaded_property_values.remove(&page_id);
        self.loaded_pages.insert(page_id, page);
        if let Some(broken_rule) = broken_rule {
            self.page_repairs.push((page_id, broken_rule));
            // Saved repaired, so the next opening needs no repair.
            self.mark_unsaved(page_id);
        }
        true
    }

    /// Puts a page first in the recently used list, then releases old pages
    /// if there are too many.
    fn mark_recently_used(&mut self, page_id: DocumentId) {
        self.recently_used.retain(|&used_id| used_id != page_id);
        self.recently_used.push_front(page_id);
        self.release_old_pages();
    }

    /// Releases the least recently used pages while there are too many,
    /// skipping pages with unsaved changes (they would be lost) and the page
    /// used last (first in the list).
    fn release_old_pages(&mut self) {
        let mut releasable_count = self
            .recently_used
            .iter()
            .filter(|used_id| !self.pages_in_view.contains(used_id))
            .count();
        while releasable_count > LOADED_PAGES_CAPACITY {
            let oldest_saved = self.recently_used.iter().rposition(|used_id| {
                !self.unsaved_documents.contains(used_id) && !self.pages_in_view.contains(used_id)
            });
            let Some(position) = oldest_saved.filter(|&position| position > 0) else {
                break;
            };
            releasable_count -= 1;
            let Some(released_id) = self.recently_used.remove(position) else {
                break;
            };
            self.loaded_whiteboards.remove(&released_id);
            self.saved_strokes.remove(&released_id);
            if let Some(released_page) = self.loaded_pages.remove(&released_id)
                && self.is_database_row(&released_page)
            {
                // Its database's table still shows its values.
                self.unloaded_property_values
                    .insert(released_id, released_page.properties);
            }
        }
    }
}

impl Workspace {
    /// Whether a page is a row of a database.
    fn is_database_row(&self, page: &Page) -> bool {
        page.parent
            .and_then(|parent_id| self.info(parent_id))
            .is_some_and(|parent| parent.kind == DocumentKind::Database)
    }
}

impl std::fmt::Debug for Workspace {
    /// A summary (never the content of pages), for test failures and logs.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Workspace")
            .field("documents", &self.index.len())
            .field("loaded_pages", &self.loaded_pages.len())
            .field("loaded_whiteboards", &self.loaded_whiteboards.len())
            .field("unsaved_documents", &self.unsaved_documents.len())
            .finish_non_exhaustive()
    }
}

impl Default for Workspace {
    /// Same as [`Workspace::new`]: an empty workspace in memory.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind};

    /// Puts a mention of `mentioned` at the start of `page_id`'s first
    /// paragraph.
    fn mention(workspace: &mut Workspace, page_id: DocumentId, mentioned: DocumentId) {
        workspace.edit_page(page_id, |page| {
            page.insert_mention(crate::caret::Caret::new(1, 0), mentioned)
        });
    }

    #[test]
    fn backlinks_list_the_pages_mentioning_a_page_by_title() {
        let mut workspace = Workspace::new();
        let kyoto = workspace.create_page("Kyoto");
        let travel = workspace.create_page("travel");
        let budget = workspace.create_page("Budget");
        let _unrelated = workspace.create_page("Unrelated");
        mention(&mut workspace, travel, kyoto);
        mention(&mut workspace, budget, kyoto);
        assert_eq!(workspace.info(travel).unwrap().mentions, [kyoto]);
        assert_eq!(workspace.backlinks(kyoto), [budget, travel]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn backlinks_leave_out_the_page_itself_and_pages_in_the_trash() {
        let mut workspace = Workspace::new();
        let kyoto = workspace.create_page("Kyoto");
        let travel = workspace.create_page("Travel");
        mention(&mut workspace, kyoto, kyoto);
        mention(&mut workspace, travel, kyoto);
        workspace.move_to_trash(travel).unwrap();
        assert!(workspace.backlinks(kyoto).is_empty());
        workspace.restore(travel).unwrap();
        assert_eq!(workspace.backlinks(kyoto), [travel]);
    }

    #[test]
    fn deleting_a_page_for_good_removes_its_mentions_everywhere() {
        let mut workspace = Workspace::new();
        let kyoto = workspace.create_page("Kyoto");
        let osaka = workspace.create_page("Osaka");
        let travel = workspace.create_page("Travel");
        let old_notes = workspace.create_page("Old notes");
        mention(&mut workspace, travel, osaka);
        mention(&mut workspace, travel, kyoto);
        mention(&mut workspace, old_notes, kyoto);
        workspace.move_to_trash(old_notes).unwrap();
        workspace.move_to_trash(kyoto).unwrap();
        // In the trash, the mentions stay: the page can come back.
        assert_eq!(workspace.info(travel).unwrap().mentions, [kyoto, osaka]);

        workspace.empty_trash();
        assert_eq!(workspace.info(travel).unwrap().mentions, [osaka]);
        assert_eq!(workspace.page(travel).unwrap().mentioned_pages(), [osaka]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn undo_brings_back_a_deleted_page_and_its_mentions() {
        let mut workspace = Workspace::new();
        let kyoto = workspace.create_page("Kyoto");
        let travel = workspace.create_page("Travel");
        mention(&mut workspace, travel, kyoto);
        let caret = crate::PageCaret {
            page: travel,
            caret: crate::caret::Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, crate::EditKind::Other);
        workspace.delete_page(kyoto).unwrap();
        assert!(workspace.info(travel).unwrap().mentions.is_empty());
        workspace.undo(caret);
        assert_eq!(workspace.info(travel).unwrap().mentions, [kyoto]);
        assert_eq!(workspace.backlinks(kyoto), [travel]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn deleting_a_mention_removes_the_backlink() {
        let mut workspace = Workspace::new();
        let kyoto = workspace.create_page("Kyoto");
        let travel = workspace.create_page("Travel");
        mention(&mut workspace, travel, kyoto);
        workspace.edit_page(travel, |page| {
            let mention_end = page.blocks[1].text.len();
            page.replace_text(1, 0..mention_end, "")
        });
        assert!(workspace.backlinks(kyoto).is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn documents_matching_a_query_put_titles_starting_with_it_first() {
        let mut workspace = Workspace::new();
        let osaka = workspace.create_page("Trip to Osaka");
        let kyoto = workspace.create_page("Trip to Kyoto");
        let trips = workspace.create_page("trips");
        let budget = workspace.create_page("Budget");
        let old_trip = workspace.create_page("Old trip");
        workspace.move_to_trash(old_trip).unwrap();
        assert_eq!(workspace.documents_matching("TRIP"), [kyoto, osaka, trips]);
        assert_eq!(workspace.documents_matching("to"), [kyoto, osaka]);
        assert_eq!(workspace.documents_matching("").len(), 4);
        assert!(workspace.documents_matching("zzz").is_empty());
        assert!(workspace.documents_matching("").contains(&budget));
    }

    #[test]
    fn the_name_of_a_kind_filters_the_documents() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Page of notes");
        let trip = workspace.create_page("Trip");
        let books = workspace.create_database("Books");
        let trips = workspace.create_database("Trips");
        let sketches = workspace.create_whiteboard("Sketches");
        for name in ["db", "DB", "database", "Databases "] {
            assert_eq!(workspace.documents_matching(name), [books, trips], "{name}");
        }
        assert_eq!(workspace.documents_matching("db tri"), [trips]);
        assert_eq!(workspace.documents_matching("whiteboard"), [sketches]);
        assert_eq!(workspace.documents_matching("page"), [notes, trip]);
        // A title with the words themselves is still found, after.
        let old = workspace.create_page("Database ideas");
        assert_eq!(
            workspace.documents_matching("database"),
            [books, trips, old]
        );
        assert_eq!(workspace.documents_matching("database id"), [old]);
        // Not the start of another word.
        assert!(workspace.documents_matching("dbx").is_empty());
    }

    #[test]
    fn a_new_workspace_is_empty_and_valid() {
        let workspace = Workspace::new();
        assert_eq!(workspace.document_count(), 0);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn created_pages_are_listed_at_the_top_level_in_order() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        let second = workspace.create_page("Second");
        assert_eq!(workspace.root_documents(), [first, second]);
        assert_eq!(workspace.info(second).unwrap().title, "Second");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sub_page_gets_a_page_block_in_its_parent() {
        let mut workspace = Workspace::new();
        let parent = workspace.create_page("Parent");
        // `Page::new` adds an empty paragraph at index 1: it is replaced.
        let child = workspace.create_sub_page(parent, 1, "Child").unwrap();

        let parent_page = workspace.page(parent).unwrap();
        assert_eq!(parent_page.blocks[1].kind, BlockKind::Page { page: child });
        assert_eq!(workspace.info(parent).unwrap().children, [child]);
        assert_eq!(workspace.info(child).unwrap().parent, Some(parent));
        assert_eq!(workspace.page(child).unwrap().parent, Some(parent));
        assert_eq!(workspace.root_documents(), [parent]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sub_page_of_an_unknown_page_is_refused() {
        let mut workspace = Workspace::new();
        assert_eq!(workspace.create_sub_page(DocumentId::new(), 0, "x"), None);
        assert_eq!(workspace.document_count(), 0);
    }

    #[test]
    fn editing_a_page_updates_the_index() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Draft");
        workspace.edit_page(page_id, |page| {
            page.blocks[0].text = "Final".to_string();
            page.icon = Some(PageIcon::emoji("📘"));
        });
        let info = workspace.info(page_id).unwrap();
        assert_eq!(info.title, "Final");
        assert_eq!(info.icon, Some(PageIcon::emoji("📘")));
    }

    #[test]
    fn editing_an_unknown_page_does_nothing() {
        let mut workspace = Workspace::new();
        assert_eq!(workspace.edit_page(DocumentId::new(), |_| 42), None);
    }

    #[test]
    fn deleting_a_page_deletes_its_sub_pages_and_its_page_block() {
        let mut workspace = Workspace::new();
        let top = workspace.create_page("Top");
        let middle = workspace.create_sub_page(top, 1, "Middle").unwrap();
        let bottom = workspace.create_sub_page(middle, 1, "Bottom").unwrap();

        let deletion = workspace.delete_page(middle).unwrap();

        assert_eq!(deletion.parent, Some(top));
        assert_eq!(deletion.page_block_index, Some(1));
        assert_eq!(deletion.deleted_documents, [middle, bottom]);
        assert_eq!(workspace.document_count(), 1);
        assert_eq!(workspace.info(top).unwrap().children, []);
        assert_eq!(
            workspace.page(top).unwrap().blocks.len(),
            1,
            "only the title"
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn deleting_a_top_level_page_removes_it_from_the_top_level() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        let second = workspace.create_page("Second");

        let deletion = workspace.delete_page(first).unwrap();

        assert_eq!(deletion.parent, None);
        assert_eq!(deletion.page_block_index, None);
        assert_eq!(workspace.root_documents(), [second]);
        assert_eq!(workspace.validate(), Ok(()));
        assert_eq!(workspace.delete_page(first), None, "already deleted");
    }

    #[test]
    fn ancestors_go_from_the_top_level_down_to_the_parent() {
        let mut workspace = Workspace::new();
        let top = workspace.create_page("Top");
        let middle = workspace.create_sub_page(top, 1, "Middle").unwrap();
        let bottom = workspace.create_sub_page(middle, 1, "Bottom").unwrap();
        assert_eq!(workspace.ancestors(bottom), [top, middle]);
        assert_eq!(workspace.ancestors(top), []);
    }

    #[test]
    fn pages_in_view_stay_loaded_past_the_capacity() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let tables: Vec<DocumentId> = (0..LOADED_PAGES_CAPACITY + 4)
            .map(|number| {
                workspace
                    .create_sub_database(notes, 1, format!("Table {number}"))
                    .unwrap()
            })
            .collect();
        workspace.save_changes().unwrap();
        workspace.set_pages_in_view(std::iter::once(notes).chain(tables.iter().copied()));
        for &table in &tables {
            workspace.open_database(table);
        }
        assert!(workspace.is_loaded(notes), "the open page stays");
        assert!(tables.iter().all(|&table| workspace.is_loaded(table)));

        // Out of view, they are ordinary pages again.
        workspace.set_pages_in_view([notes]);
        assert_eq!(workspace.loaded_pages.len(), LOADED_PAGES_CAPACITY + 1);
        assert!(workspace.is_loaded(notes));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn unsaved_pages_stay_loaded_and_saved_ones_are_released() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        workspace.edit_page(first, |page| page.blocks[1].text = "kept".to_string());
        for number in 0..LOADED_PAGES_CAPACITY + 4 {
            workspace.create_page(format!("Page {number}"));
        }
        // Nothing saved yet: releasing a page would lose it.
        assert!(workspace.is_loaded(first), "unsaved, so kept in memory");
        assert_eq!(workspace.validate(), Ok(()));

        workspace.save_changes().unwrap();
        assert!(!workspace.is_loaded(first), "saved, so released");
        assert_eq!(workspace.loaded_pages.len(), LOADED_PAGES_CAPACITY);

        let reopened = workspace.open_page(first).unwrap();
        assert_eq!(reopened.blocks[1].text, "kept");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn the_revision_goes_up_with_changes_only() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Draft");
        workspace.save_changes().unwrap();
        let after_save = workspace.revision();

        workspace.open_page(page_id);
        workspace.save_changes().unwrap();
        assert_eq!(
            workspace.revision(),
            after_save,
            "opening and saving change nothing"
        );

        workspace.edit_page(page_id, |page| page.blocks[1].text = "a".to_string());
        assert!(workspace.revision() > after_save);
        let after_edit = workspace.revision();
        workspace.delete_page(page_id);
        assert!(workspace.revision() > after_edit);
    }

    #[test]
    fn changes_are_tracked_until_saved() {
        let mut workspace = Workspace::new();
        assert!(!workspace.has_unsaved_changes());
        let page_id = workspace.create_page("Draft");
        assert!(workspace.has_unsaved_changes());
        workspace.save_changes().unwrap();
        assert!(!workspace.has_unsaved_changes());

        workspace.open_page(page_id);
        assert!(!workspace.has_unsaved_changes(), "opening is not changing");
        workspace.edit_page(page_id, |page| page.blocks[1].text = "x".to_string());
        assert!(workspace.has_unsaved_changes());
        workspace.save_changes().unwrap();

        workspace.delete_page(page_id);
        assert!(workspace.has_unsaved_changes());
        workspace.save_changes().unwrap();
        assert!(!workspace.has_unsaved_changes());
    }

    #[test]
    fn validate_reports_a_page_block_to_a_missing_page() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Page");
        let missing = DocumentId::new();
        workspace.edit_page(page_id, |page| {
            page.blocks
                .push(Block::new(BlockKind::Page { page: missing }, ""))
        });
        assert_eq!(
            workspace.validate(),
            Err(WorkspaceError::MissingDocument(missing))
        );
    }

    #[test]
    fn validate_reports_a_page_out_of_sync_with_the_index() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Page");
        // Bypass `edit_page`, which would have updated the index.
        workspace.loaded_pages.get_mut(&page_id).unwrap().blocks[0].text = "Changed".into();
        assert_eq!(
            workspace.validate(),
            Err(WorkspaceError::PageOutOfSync(page_id))
        );
    }

    #[test]
    fn validate_reports_a_cycle() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        let second = workspace.create_page("Second");
        // Make each page the parent of the other, in the index only.
        workspace.loaded_pages.clear();
        workspace.root_documents.clear();
        workspace.index.get_mut(&first).unwrap().parent = Some(second);
        workspace.index.get_mut(&first).unwrap().children = vec![second];
        workspace.index.get_mut(&second).unwrap().parent = Some(first);
        workspace.index.get_mut(&second).unwrap().children = vec![first];
        assert!(matches!(
            workspace.validate(),
            Err(WorkspaceError::Cycle(_))
        ));
    }
}
