//! Where documents are kept: the [`PageStore`] trait, and its in-memory
//! version.
//!
//! A workspace keeps every document's index entry in memory, but only a few
//! page contents (see [`Workspace`]). Everything else lives in a store: the
//! encrypted SQLite database on disk (`SqlitePageStore`, ADR 0003 and ADR
//! 0007), or memory for the tests and the generated workspaces
//! ([`MemoryPageStore`]). Both follow exactly the same rules.
//!
//! [`Workspace`]: crate::Workspace

use crate::dates::TextDate;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use super::Actor;
use super::DocumentKind;
use super::WorkspaceSettings;
use super::assets::{AssetReader, ReadStoredAssets};
use super::page_history::{
    PrunableVersion, SavedState, VersionId, VersionSummary, archives_old_content, versions_to_prune,
};
use super::sync_copies::SyncCopyCheck;
use super::sync_exchange::{ReceivedChanges, SyncChanges, SyncVersions};
use super::versions::WorkspaceVersions;
use crate::database::PagePropertiesValues;
use crate::ids::{AssetId, DevicePeerId, DocumentId, WorkspaceId};
use crate::page::{InvariantError, Page, PageCover, PageIcon, ViewBlock};
use crate::search::{SearchableText, title_holds_words};
use crate::storage::{
    PageFormatError, decode_page, decode_page_repairing, decode_property_values, decode_settings,
    decode_whiteboard, encode_page, encode_property_values, encode_settings, encode_whiteboard,
};
use crate::whiteboard::{DocumentConnection, SceneName, Strokes, Whiteboard};
use uuid::Uuid;

/// One document as the store lists it at startup: what the sidebar needs,
/// without the content.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredDocument {
    /// The document.
    pub id: DocumentId,
    /// Whether it is a page, a database or a whiteboard.
    pub kind: DocumentKind,
    /// The document that contains it, `None` at the top level.
    pub parent: Option<DocumentId>,
    /// Its title, as typed.
    pub title: String,
    /// Its icon, if it has one.
    pub icon: Option<PageIcon>,
    /// When it was moved to the trash, `None` if it isn't there (see
    /// [`Page::trashed_at`]).
    pub trashed_at: Option<u64>,
    /// The pages it mentions (see [`Page::mentioned_pages`]).
    pub mentions: Vec<DocumentId>,
    /// Its dates with a reminder (see [`Page::reminders`]).
    pub reminders: Vec<TextDate>,
    /// The image of its cover, if it has one.
    pub cover: Option<AssetId>,
    /// The assets its blocks use (see [`Page::block_assets`]).
    pub block_assets: Vec<AssetId>,
    /// The databases its view blocks show (see [`Page::view_blocks`]).
    pub view_blocks: Vec<ViewBlock>,
    /// For a database: whether it was made by a view block in a page.
    pub made_in_a_page: bool,
    /// For a whiteboard: the documents its arrows join (see
    /// [`Whiteboard::document_connections`]).
    pub connections: Vec<DocumentConnection>,
    /// For a whiteboard: its scenes by name (see
    /// [`Whiteboard::scene_names`]), which pages name without loading any
    /// board.
    pub scenes: Vec<SceneName>,
}

impl StoredDocument {
    /// The index entry of `page`, as the store keeps it.
    pub fn of_page(page: &Page) -> Self {
        Self {
            id: page.id,
            kind: DocumentKind::of_page(page),
            parent: page.parent,
            title: page.title().to_string(),
            icon: page.icon.clone(),
            trashed_at: page.trashed_at,
            mentions: page.mentioned_pages(),
            reminders: page.reminders(),
            cover: page.cover.and_then(PageCover::image),
            block_assets: page.block_assets(),
            view_blocks: page.view_blocks(),
            made_in_a_page: super::made_in_a_page(page),
            connections: Vec::new(),
            scenes: Vec::new(),
        }
    }

    /// The index entry of `whiteboard`, as the store keeps it. The
    /// documents it links to are its mentions, the images and files it
    /// shows its assets.
    pub fn of_whiteboard(whiteboard: &Whiteboard) -> Self {
        Self {
            id: whiteboard.id,
            kind: DocumentKind::Whiteboard,
            parent: whiteboard.parent,
            title: whiteboard.title.clone(),
            icon: whiteboard.icon.clone(),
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

/// Changes to save in one go: either all of them are saved, or none (a
/// crash in the middle never leaves the store half updated).
#[derive(Debug, Default)]
pub struct StoreChanges<'workspace> {
    /// Pages created or changed: saved whole (index entry, content and
    /// property values).
    pub saved_pages: Vec<&'workspace Page>,
    /// Whiteboards created or changed: their index entry and their
    /// elements are saved whole, their strokes by tile.
    pub saved_whiteboards: Vec<SavedWhiteboard<'workspace>>,
    /// Documents deleted (with their content). Ids the store doesn't hold
    /// are ignored.
    pub removed_documents: Vec<DocumentId>,
    /// The order of the documents under a parent (`None`: the top level),
    /// for every parent whose list may have changed.
    pub orders: Vec<(Option<DocumentId>, &'workspace [DocumentId])>,
    /// The workspace's settings, when they changed.
    pub settings: Option<&'workspace WorkspaceSettings>,
    /// The workspace's name, when it changed.
    pub workspace_name: Option<&'workspace str>,
    /// The favourite documents, in order, when they changed: the whole
    /// list, replacing the saved one (ADR 0061).
    pub favourites: Option<&'workspace [DocumentId]>,
    /// Images added: their id and bytes. Images never change, so an id
    /// already stored keeps its bytes.
    pub saved_assets: Vec<(AssetId, &'workspace [u8])>,
    /// Changes of the workspace's list of devices (ADR 0087), written into
    /// the workspace's own document only.
    pub sync_devices: &'workspace [super::SyncDeviceChange],
    /// Changes of an atelier's keyring (ADR 0110), written into its own
    /// document only.
    pub keyring: &'workspace [super::KeyringChange],
    /// When this save happens (seconds since 1970, UTC): the time the saved
    /// documents are marked with, and what the history's rules measure from
    /// (ADR 0079). 0 means "unknown": nothing is archived.
    pub saved_at: u64,
    /// Who made the changes being saved (ADR 0063).
    pub saved_by: Actor,
}

/// What the store knows of a saved document besides its content: what an
/// app shows in small print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentFacts {
    /// When it was last saved (seconds since 1970, UTC); `None` if that was
    /// never written down.
    pub saved_at: Option<u64>,
    /// How much it holds, in bytes: its content, its property values, its
    /// strokes, and the images and files it uses.
    pub size_in_bytes: u64,
}

/// A whiteboard to save.
#[derive(Clone, Copy, Debug)]
pub struct SavedWhiteboard<'workspace> {
    /// The whiteboard.
    pub whiteboard: &'workspace Whiteboard,
    /// Its strokes as the store holds them: only the tiles that differ are
    /// written. `None` when that isn't known: every tile is replaced.
    pub strokes_before: Option<&'workspace Strokes>,
}

/// Why the store could not read or write.
#[derive(Clone, Debug, PartialEq)]
pub enum StoreError {
    /// The database could not be opened, read or written (disk full, file
    /// locked or not a database…). The message comes from SQLite or the
    /// file system.
    Database(String),
    /// The workspace in this folder is already open in another app.
    AlreadyOpen(String),
    /// The key doesn't open the database: another workspace's key, or a
    /// file that isn't an encrypted Atelier database.
    CannotDecrypt,
    /// The database in the folder belongs to another workspace than its
    /// keys file.
    WrongDatabase,
    /// A key could not be created, found or opened.
    Key(crate::crypto::KeyError),
    /// The database was created by an older prototype of Atelier, in a
    /// layout this build no longer reads (ADR 0009: no migrations before
    /// the first release).
    OlderPrototypeDatabase {
        /// The version of the database's layout.
        found: u32,
        /// The oldest version this build reads.
        supported: u32,
    },
    /// The database was created by a newer version of Atelier.
    NewerDatabase {
        /// The version of the database's layout.
        found: u32,
        /// The newest version this build knows.
        supported: u32,
        /// The version of Atelier that last upgraded it (`0.3.0`), if the
        /// database says (ADR 0037).
        written_by: Option<String>,
    },
    /// The list of documents is damaged (an id of the wrong size, an
    /// unknown kind of document, a page saved under another id…).
    DamagedIndex(String),
    /// The saved content of this page can't be read back.
    DamagedPage(DocumentId, PageFormatError),
    /// The documents are readable but don't form a valid tree (a missing
    /// parent, a cycle…).
    InconsistentIndex(super::WorkspaceError),
    /// The workspace is read-only (a newer Atelier's, ADR 0039): nothing
    /// is ever written to it.
    ReadOnly,
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Database(message) => write!(formatter, "the database failed: {message}"),
            StoreError::ReadOnly => write!(
                formatter,
                "the workspace is read-only: a newer Atelier updated it"
            ),
            StoreError::CannotDecrypt => {
                write!(formatter, "the key doesn't open this workspace's database")
            }
            StoreError::Key(error) => write!(formatter, "{error}"),
            StoreError::WrongDatabase => write!(
                formatter,
                "the database in this folder belongs to another workspace"
            ),
            StoreError::AlreadyOpen(folder) => write!(
                formatter,
                "the workspace in {folder} is already open in another window"
            ),
            StoreError::OlderPrototypeDatabase { found, supported } => write!(
                formatter,
                "the workspace was saved by an older prototype of Atelier (layout {found}, this version only reads {supported}): create a new workspace"
            ),
            StoreError::NewerDatabase {
                found,
                supported,
                written_by: Some(version),
            } => write!(
                formatter,
                "the workspace was upgraded by Atelier {version}, a newer version (layout {found}, this version reads up to {supported})"
            ),
            StoreError::NewerDatabase {
                found,
                supported,
                written_by: None,
            } => write!(
                formatter,
                "the workspace was saved by a newer version of Atelier (layout {found}, this version reads up to {supported})"
            ),
            StoreError::DamagedIndex(reason) => {
                write!(formatter, "the list of pages is damaged: {reason}")
            }
            StoreError::DamagedPage(page_id, error) => {
                write!(formatter, "page {} can't be read: {error}", page_id.0)
            }
            StoreError::InconsistentIndex(error) => {
                write!(formatter, "the pages don't form a valid tree: {error}")
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// Reads and writes the documents of a workspace.
///
/// The workspace reads the index once at startup ([`load_index`]), a page's
/// or a whiteboard's content when it is opened ([`load_page`],
/// [`load_whiteboard`]), and saves its changes in one transaction
/// ([`save_changes`]).
///
/// [`load_index`]: PageStore::load_index
/// [`load_page`]: PageStore::load_page
/// [`load_whiteboard`]: PageStore::load_whiteboard
/// [`save_changes`]: PageStore::save_changes
pub trait PageStore {
    /// Every stored document. Documents with the same parent come in their
    /// saved order (the top level first is not required).
    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError>;

    /// The content of a page, with its property values, `Ok(None)` if the
    /// store doesn't hold it.
    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError>;

    /// [`load_page`](PageStore::load_page), repairing a broken rule that
    /// can be repaired without losing anything (ADR 0026): the page, and
    /// the rule it broke if it broke one. What the workspace uses to open a
    /// page. The default repairs nothing.
    fn load_page_repairing(
        &self,
        page_id: DocumentId,
    ) -> Result<Option<(Page, Option<InvariantError>)>, StoreError> {
        Ok(self.load_page(page_id)?.map(|page| (page, None)))
    }

    /// The content of a whiteboard, `Ok(None)` if the store doesn't hold
    /// it. Asking for a page here (or for a whiteboard with
    /// [`load_page`](PageStore::load_page)) reports a damaged document.
    fn load_whiteboard(&self, whiteboard_id: DocumentId) -> Result<Option<Whiteboard>, StoreError>;

    /// The property values of several pages, without their content: what a
    /// database needs to show its rows. Pages without values (or unknown to
    /// the store) are left out.
    fn load_property_values(
        &self,
        page_ids: &[DocumentId],
    ) -> Result<Vec<(DocumentId, PagePropertiesValues)>, StoreError>;

    /// The workspace's settings, `Ok(None)` if they were never saved (a new
    /// workspace keeps the defaults). Damaged settings are reported as a
    /// damaged index.
    fn load_settings(&self) -> Result<Option<WorkspaceSettings>, StoreError>;

    /// The workspace's name, `Ok(None)` if it was never named.
    fn load_workspace_name(&self) -> Result<Option<String>, StoreError>;

    /// The favourite documents, in order (ADR 0061); empty if none were
    /// ever saved. The ids may name documents that no longer exist: the
    /// workspace leaves them out. A store that keeps no favourites gives
    /// none.
    fn load_favourites(&self) -> Result<Vec<DocumentId>, StoreError> {
        Ok(Vec::new())
    }

    /// Which versions of Atelier made and changed the workspace. A store
    /// that keeps no history (in memory) gives this build's format alone.
    fn load_versions(&self) -> Result<WorkspaceVersions, StoreError> {
        Ok(WorkspaceVersions::default())
    }

    /// The bytes of an asset (an image), `Ok(None)` if the store doesn't
    /// hold it.
    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError>;

    /// A reader of the saved assets for other threads, `None` when the
    /// store can't offer one (the workspace then reads them itself).
    fn asset_reader(&self) -> Option<AssetReader> {
        None
    }

    /// Whether the store refuses every write (ADR 0039): the workspace
    /// then refuses every edit too ([`Workspace::is_read_only`]). The
    /// default store writes.
    ///
    /// [`Workspace::is_read_only`]: super::Workspace::is_read_only
    fn is_read_only(&self) -> bool {
        false
    }

    /// What a backup of this store copies (its database file and key),
    /// `Ok(None)` for a store that isn't a file (ADR 0032).
    fn backup_source(&self) -> Result<Option<crate::storage::BackupSource>, StoreError> {
        Ok(None)
    }

    /// The workspace's devices as its own document lists them (ADR 0087).
    /// A store without that document (in memory) lists none.
    fn load_sync_devices(&self) -> Result<Vec<super::SyncDevice>, StoreError> {
        Ok(Vec::new())
    }

    /// What the keyring kept in this store holds (ADR 0110): nothing for
    /// an ordinary workspace, and for a store in memory.
    fn load_keyring(&self) -> Result<super::KeyringContents, StoreError> {
        Ok(super::KeyringContents::default())
    }

    /// Whether the store holds the asset `asset_id`, without reading it.
    fn has_asset(&self, asset_id: AssetId) -> Result<bool, StoreError> {
        Ok(self.load_asset(asset_id)?.is_some())
    }

    /// When each device of the workspace was last connected to this one
    /// (seconds since 1970, UTC), kept on this device only (ADR 0088). A
    /// store that keeps none gives none.
    fn load_sync_last_seen(&self) -> Result<Vec<(super::SyncDeviceId, u64)>, StoreError> {
        Ok(Vec::new())
    }

    /// Keeps that the device `device` was connected to at `seen_at`.
    fn save_sync_last_seen(
        &mut self,
        _device: super::SyncDeviceId,
        _seen_at: u64,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    /// Whether the workspace was joined from another device and waits for
    /// its pages (ADR 0086). The default store never does.
    fn is_waiting_for_its_pages(&self) -> Result<bool, StoreError> {
        Ok(false)
    }

    /// Marks the workspace as waiting for its pages, or not any more.
    fn set_waiting_for_its_pages(&mut self, _waiting: bool) -> Result<(), StoreError> {
        Ok(())
    }

    /// Whether some saved change never reached another device
    /// ([`Workspace::has_unshared_changes`]). The default store never says
    /// so.
    ///
    /// [`Workspace::has_unshared_changes`]: super::Workspace::has_unshared_changes
    fn has_unshared_changes(&self) -> Result<bool, StoreError> {
        Ok(false)
    }

    /// Keeps whether some saved change never reached another device.
    fn set_unshared_changes(&mut self, _unshared: bool) -> Result<(), StoreError> {
        Ok(())
    }

    /// Makes this the store of another workspace, `workspace_id`.
    fn become_workspace(&mut self, _workspace_id: WorkspaceId) -> Result<(), StoreError> {
        Ok(())
    }

    /// Deletes every asset but `kept`, and returns how many went.
    fn remove_assets_except(&mut self, kept: &[AssetId]) -> Result<usize, StoreError>;

    /// Tidies the store up when the workspace closes: deletes every asset
    /// but `kept`, then gives the space they took back to the disk, until
    /// `deadline`. What is left waits for the next closing. A store that
    /// keeps no file only deletes the assets.
    fn tidy_up(&mut self, kept: &[AssetId], deadline: Instant) -> Result<TidyUp, StoreError> {
        let _ = deadline;
        Ok(TidyUp {
            removed_assets: self.remove_assets_except(kept)?,
            finished: true,
        })
    }

    /// Compares the saved pages and databases with their sync copies until
    /// `deadline`, starting at a page drawn at random (see
    /// [`Workspace::check_sync_copies`](crate::Workspace::check_sync_copies)).
    /// A store that keeps no copies checks nothing.
    fn check_sync_copies(&self, deadline: Instant) -> Result<SyncCopyCheck, StoreError> {
        let _ = deadline;
        Ok(SyncCopyCheck::default())
    }

    /// The id of the workspace the store belongs to, `Ok(None)` if it
    /// doesn't say (a store in memory, a database from before ids were
    /// kept).
    fn stored_workspace_id(&self) -> Result<Option<WorkspaceId>, StoreError> {
        Ok(None)
    }

    /// Writes the sync copies with `peer_id`, this device's own (ADR 0083),
    /// from now on. A store that keeps no copies ignores it.
    fn write_copies_as(&mut self, peer_id: DevicePeerId) {
        let _ = peer_id;
    }

    /// Which changes the saved copies hold of each document (see
    /// [`Workspace::sync_versions`](crate::Workspace::sync_versions)). A
    /// store that keeps no copies holds none.
    fn sync_versions(&self) -> Result<SyncVersions, StoreError> {
        Ok(SyncVersions::default())
    }

    /// The changes of the saved copies that a device at `known` lacks (see
    /// [`Workspace::changes_for`](crate::Workspace::changes_for)). A store
    /// that keeps no copies has none.
    fn sync_changes_since(&self, known: &SyncVersions) -> Result<SyncChanges, StoreError> {
        let _ = known;
        Ok(SyncChanges::default())
    }

    /// Merges the changes another device sent into the saved copies, and
    /// saves every document they changed as read back from its copy, in
    /// one transaction, marked as saved at `saved_at` (see
    /// [`Workspace::receive_changes`](crate::Workspace::receive_changes)).
    /// A store that keeps no copies merges nothing.
    fn apply_sync_changes(
        &mut self,
        changes: &SyncChanges,
        saved_at: u64,
    ) -> Result<ReceivedChanges, StoreError> {
        let _ = (changes, saved_at);
        Ok(ReceivedChanges::default())
    }

    /// The documents whose searchable text holds every one of `words` (from
    /// [`search_words`](crate::search_words)) at the start of a word, most
    /// relevant first (ADR 0027). Documents in the Bin are included: the
    /// workspace filters. No words find nothing.
    fn search_content(&self, words: &[String]) -> Result<Vec<DocumentId>, StoreError>;

    /// The searchable text saved for a document, `Ok(None)` if the store
    /// doesn't hold it: what search excerpts are cut from.
    fn load_searchable_text(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<SearchableText>, StoreError>;

    /// When a document was last saved and how much it weighs, `assets`
    /// (those it uses) included. `Ok(None)` if the store doesn't hold it or
    /// doesn't keep count.
    fn load_document_facts(
        &self,
        document_id: DocumentId,
        assets: &[AssetId],
    ) -> Result<Option<DocumentFacts>, StoreError> {
        let _ = (document_id, assets);
        Ok(None)
    }

    /// The versions of a page, newest first (ADR 0079). A store that keeps
    /// no history gives none.
    fn list_versions(&self, page_id: DocumentId) -> Result<Vec<VersionSummary>, StoreError> {
        let _ = page_id;
        Ok(Vec::new())
    }

    /// The page as a version holds it, `Ok(None)` if the store has no such
    /// version of this page.
    fn load_version(
        &self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<Option<Page>, StoreError> {
        let _ = (page_id, version_id);
        Ok(None)
    }

    /// Makes a version of the page **as it is saved now**, `name`d or not,
    /// dated `now`, and applies the limits. Save the changes first to
    /// version what the person sees. `Ok(None)` if the store keeps no
    /// history or doesn't hold the page.
    fn archive_current_version(
        &mut self,
        page_id: DocumentId,
        name: Option<&str>,
        actor: &Actor,
        now: u64,
    ) -> Result<Option<VersionId>, StoreError> {
        let _ = (page_id, name, actor, now);
        Ok(None)
    }

    /// Deletes one version, named or not. Does nothing if it doesn't exist.
    fn delete_version(
        &mut self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<(), StoreError> {
        let _ = (page_id, version_id);
        Ok(())
    }

    /// Saves every change at once, or none of them. The search index
    /// follows: saved documents are indexed again, removed ones leave it.
    fn save_changes(&mut self, changes: &StoreChanges<'_>) -> Result<(), StoreError>;
}

/// A store that reads through another one and refuses every write: what
/// [`Workspace::into_read_only`] puts in place of a workspace's store.
///
/// [`Workspace::into_read_only`]: super::Workspace::into_read_only
pub(super) struct ReadOnlyStore(pub(super) Box<dyn PageStore>);

impl PageStore for ReadOnlyStore {
    fn load_document_facts(
        &self,
        document_id: DocumentId,
        assets: &[AssetId],
    ) -> Result<Option<DocumentFacts>, StoreError> {
        self.0.load_document_facts(document_id, assets)
    }

    fn list_versions(&self, page_id: DocumentId) -> Result<Vec<VersionSummary>, StoreError> {
        self.0.list_versions(page_id)
    }

    fn load_version(
        &self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<Option<Page>, StoreError> {
        self.0.load_version(page_id, version_id)
    }

    fn archive_current_version(
        &mut self,
        _page_id: DocumentId,
        _name: Option<&str>,
        _actor: &Actor,
        _now: u64,
    ) -> Result<Option<VersionId>, StoreError> {
        Err(StoreError::ReadOnly)
    }

    fn delete_version(
        &mut self,
        _page_id: DocumentId,
        _version_id: VersionId,
    ) -> Result<(), StoreError> {
        Err(StoreError::ReadOnly)
    }

    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError> {
        self.0.load_index()
    }

    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError> {
        self.0.load_page(page_id)
    }

    fn load_page_repairing(
        &self,
        page_id: DocumentId,
    ) -> Result<Option<(Page, Option<InvariantError>)>, StoreError> {
        self.0.load_page_repairing(page_id)
    }

    fn load_whiteboard(&self, whiteboard_id: DocumentId) -> Result<Option<Whiteboard>, StoreError> {
        self.0.load_whiteboard(whiteboard_id)
    }

    fn load_property_values(
        &self,
        page_ids: &[DocumentId],
    ) -> Result<Vec<(DocumentId, PagePropertiesValues)>, StoreError> {
        self.0.load_property_values(page_ids)
    }

    fn load_settings(&self) -> Result<Option<WorkspaceSettings>, StoreError> {
        self.0.load_settings()
    }

    fn load_workspace_name(&self) -> Result<Option<String>, StoreError> {
        self.0.load_workspace_name()
    }

    fn load_favourites(&self) -> Result<Vec<DocumentId>, StoreError> {
        self.0.load_favourites()
    }

    fn load_versions(&self) -> Result<WorkspaceVersions, StoreError> {
        self.0.load_versions()
    }

    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        self.0.load_asset(asset_id)
    }

    fn asset_reader(&self) -> Option<AssetReader> {
        self.0.asset_reader()
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn remove_assets_except(&mut self, _kept: &[AssetId]) -> Result<usize, StoreError> {
        Err(StoreError::ReadOnly)
    }

    fn tidy_up(&mut self, _kept: &[AssetId], _deadline: Instant) -> Result<TidyUp, StoreError> {
        Err(StoreError::ReadOnly)
    }

    fn search_content(&self, words: &[String]) -> Result<Vec<DocumentId>, StoreError> {
        self.0.search_content(words)
    }

    fn sync_versions(&self) -> Result<SyncVersions, StoreError> {
        self.0.sync_versions()
    }

    fn sync_changes_since(&self, known: &SyncVersions) -> Result<SyncChanges, StoreError> {
        self.0.sync_changes_since(known)
    }

    fn apply_sync_changes(
        &mut self,
        _changes: &SyncChanges,
        _saved_at: u64,
    ) -> Result<ReceivedChanges, StoreError> {
        Err(StoreError::ReadOnly)
    }

    fn load_searchable_text(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<SearchableText>, StoreError> {
        self.0.load_searchable_text(document_id)
    }

    fn save_changes(&mut self, _changes: &StoreChanges<'_>) -> Result<(), StoreError> {
        Err(StoreError::ReadOnly)
    }
}

/// What tidying a store up did (see [`PageStore::tidy_up`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TidyUp {
    /// How many unused images and files were deleted.
    pub removed_assets: usize,
    /// Whether everything was done before the deadline; if not, the rest
    /// waits for the next closing.
    pub finished: bool,
}

/// Settings read back from `bytes`, a damaged index if they can't be.
pub(crate) fn settings_from_bytes(bytes: &[u8]) -> Result<WorkspaceSettings, StoreError> {
    decode_settings(bytes)
        .map_err(|error| StoreError::DamagedIndex(format!("the settings can't be read: {error}")))
}

/// One document kept by [`MemoryPageStore`]: the same columns as the
/// `pages`, `page_content` and `page_properties_values` tables of the
/// database.
#[derive(Debug)]
struct MemoryRow {
    document: StoredDocument,
    position: usize,
    content: Vec<u8>,
    /// `None` when the page has no property values (no row in the table).
    property_values: Option<Vec<u8>>,
    /// A whiteboard's strokes.
    strokes: Strokes,
    /// What the search looks at, like the `search` table.
    searchable: SearchableText,
    /// When the row was last saved, and by whom (the `saved_at` and
    /// `saved_by` columns).
    saved_at: u64,
    saved_by: Actor,
}

/// One version kept by [`MemoryPageStore`]: a row of the `page_versions`
/// table.
#[derive(Debug)]
struct MemoryVersion {
    id: VersionId,
    taken_at: u64,
    actor: Actor,
    name: Option<String>,
    content: Vec<u8>,
    property_values: Option<Vec<u8>>,
}

/// A [`PageStore`] in memory, for the tests and the generated workspaces
/// (`--stress`, `--bench`). Nothing survives quitting the app.
///
/// Pages are kept in their saved format (bytes), like on disk, so the
/// workspace behaves the same whatever its store.
#[derive(Debug, Default)]
pub struct MemoryPageStore {
    rows: HashMap<DocumentId, MemoryRow>,
    /// The saved settings, in their saved format, like on disk.
    settings: Option<Vec<u8>>,
    /// The saved name of the workspace.
    workspace_name: Option<String>,
    /// The saved favourites.
    favourites: Vec<DocumentId>,
    /// The saved images, shared with the store's [`AssetReader`].
    assets: MemoryAssets,
    /// The versions of each page (ADR 0079).
    versions: HashMap<DocumentId, Vec<MemoryVersion>>,
    /// The id the next version gets.
    next_version_id: i64,
}

/// The saved assets of a [`MemoryPageStore`], readable from other threads.
#[derive(Debug, Default, Clone)]
struct MemoryAssets(Arc<Mutex<HashMap<AssetId, Vec<u8>>>>);

impl MemoryAssets {
    /// The assets, for this thread alone until the guard goes. A thread that
    /// panicked while holding them left them whole: each change is one call.
    fn lock(&self) -> MutexGuard<'_, HashMap<AssetId, Vec<u8>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ReadStoredAssets for MemoryAssets {
    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.lock().get(&asset_id).cloned())
    }
}

impl MemoryPageStore {
    /// `page` with the property values saved for it.
    fn with_property_values(
        &self,
        page_id: DocumentId,
        mut page: Page,
    ) -> Result<Page, StoreError> {
        if let Some(bytes) = self
            .rows
            .get(&page_id)
            .and_then(|row| row.property_values.as_ref())
        {
            page.properties = decode_property_values(bytes)
                .map_err(|error| StoreError::DamagedPage(page_id, error))?;
        }
        Ok(page)
    }
}

impl MemoryPageStore {
    /// Adds a version and returns its id.
    fn add_version(
        &mut self,
        page_id: DocumentId,
        taken_at: u64,
        actor: Actor,
        name: Option<String>,
        content: Vec<u8>,
        property_values: Option<Vec<u8>>,
    ) -> VersionId {
        self.next_version_id += 1;
        let id = VersionId(self.next_version_id);
        self.versions
            .entry(page_id)
            .or_default()
            .push(MemoryVersion {
                id,
                taken_at,
                actor,
                name,
                content,
                property_values,
            });
        id
    }

    /// Applies the history's limits to one page's versions (ADR 0079).
    fn prune_versions(&mut self, page_id: DocumentId, now: u64) {
        let Some(versions) = self.versions.get_mut(&page_id) else {
            return;
        };
        let prunable: Vec<PrunableVersion> = versions
            .iter()
            .map(|version| PrunableVersion {
                id: version.id,
                taken_at: version.taken_at,
                named: version.name.is_some(),
                size_in_bytes: version.content.len(),
            })
            .collect();
        let pruned = versions_to_prune(&prunable, now);
        versions.retain(|version| !pruned.contains(&version.id));
    }

    /// Before a save overwrites a page: archives its old content when the
    /// history's rules say so (ADR 0079), unless nothing differs.
    fn archive_before_overwrite(
        &mut self,
        page_id: DocumentId,
        new_content: &[u8],
        new_property_values: Option<&[u8]>,
        changes: &StoreChanges<'_>,
    ) {
        let Some(row) = self.rows.get(&page_id) else {
            return;
        };
        if row.document.kind == DocumentKind::Whiteboard {
            return;
        }
        let nothing_differs =
            row.content == new_content && row.property_values.as_deref() == new_property_values;
        let old = SavedState {
            saved_at: row.saved_at,
            content_size: row.content.len(),
            latest_version_at: self
                .versions
                .get(&page_id)
                .and_then(|versions| versions.iter().map(|version| version.taken_at).max()),
        };
        if nothing_differs || !archives_old_content(old, new_content.len(), changes.saved_at) {
            return;
        }
        let (content, property_values, taken_at, actor) = (
            row.content.clone(),
            row.property_values.clone(),
            row.saved_at,
            row.saved_by.clone(),
        );
        self.add_version(page_id, taken_at, actor, None, content, property_values);
        self.prune_versions(page_id, changes.saved_at);
    }
}

impl PageStore for MemoryPageStore {
    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError> {
        let mut rows: Vec<&MemoryRow> = self.rows.values().collect();
        rows.sort_by_key(|row| (row.document.parent.map(|parent| parent.0), row.position));
        Ok(rows.into_iter().map(|row| row.document.clone()).collect())
    }

    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError> {
        let Some(row) = self.rows.get(&page_id) else {
            return Ok(None);
        };
        let page =
            decode_page(&row.content).map_err(|error| StoreError::DamagedPage(page_id, error))?;
        self.with_property_values(page_id, page).map(Some)
    }

    fn load_page_repairing(
        &self,
        page_id: DocumentId,
    ) -> Result<Option<(Page, Option<InvariantError>)>, StoreError> {
        let Some(row) = self.rows.get(&page_id) else {
            return Ok(None);
        };
        let (page, broken_rule) = decode_page_repairing(&row.content)
            .map_err(|error| StoreError::DamagedPage(page_id, error))?;
        Ok(Some((
            self.with_property_values(page_id, page)?,
            broken_rule,
        )))
    }

    fn load_whiteboard(&self, whiteboard_id: DocumentId) -> Result<Option<Whiteboard>, StoreError> {
        let Some(row) = self.rows.get(&whiteboard_id) else {
            return Ok(None);
        };
        decode_whiteboard(&row.content, row.strokes.clone())
            .map(Some)
            .map_err(|error| StoreError::DamagedPage(whiteboard_id, error))
    }

    fn load_property_values(
        &self,
        page_ids: &[DocumentId],
    ) -> Result<Vec<(DocumentId, PagePropertiesValues)>, StoreError> {
        let mut found = Vec::new();
        for &page_id in page_ids {
            if let Some(bytes) = self
                .rows
                .get(&page_id)
                .and_then(|row| row.property_values.as_ref())
            {
                let values = decode_property_values(bytes)
                    .map_err(|error| StoreError::DamagedPage(page_id, error))?;
                found.push((page_id, values));
            }
        }
        Ok(found)
    }

    fn load_settings(&self) -> Result<Option<WorkspaceSettings>, StoreError> {
        self.settings
            .as_deref()
            .map(settings_from_bytes)
            .transpose()
    }

    fn load_workspace_name(&self) -> Result<Option<String>, StoreError> {
        Ok(self.workspace_name.clone())
    }

    fn load_favourites(&self) -> Result<Vec<DocumentId>, StoreError> {
        Ok(self.favourites.clone())
    }

    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        self.assets.load_asset(asset_id)
    }

    fn asset_reader(&self) -> Option<AssetReader> {
        Some(AssetReader::new(self.assets.clone()))
    }

    fn remove_assets_except(&mut self, kept: &[AssetId]) -> Result<usize, StoreError> {
        let mut assets = self.assets.lock();
        let count_before = assets.len();
        assets.retain(|asset_id, _| kept.contains(asset_id));
        Ok(count_before - assets.len())
    }

    fn search_content(&self, words: &[String]) -> Result<Vec<DocumentId>, StoreError> {
        // Without FTS5's ranking: documents whose title holds more of the
        // words come first, then any fixed order, so tests can rely on it.
        let mut found: Vec<(usize, Uuid, DocumentId)> = self
            .rows
            .values()
            .filter(|row| row.searchable.matches(words))
            .map(|row| {
                let words_in_title = words
                    .iter()
                    .filter(|word| {
                        title_holds_words(&row.searchable.title, std::slice::from_ref(word))
                    })
                    .count();
                (
                    usize::MAX - words_in_title,
                    row.document.id.0,
                    row.document.id,
                )
            })
            .collect();
        found.sort();
        Ok(found.into_iter().map(|(_, _, id)| id).collect())
    }

    fn load_searchable_text(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<SearchableText>, StoreError> {
        Ok(self
            .rows
            .get(&document_id)
            .map(|row| row.searchable.clone()))
    }

    fn list_versions(&self, page_id: DocumentId) -> Result<Vec<VersionSummary>, StoreError> {
        let mut summaries: Vec<VersionSummary> = self
            .versions
            .get(&page_id)
            .map(|versions| {
                versions
                    .iter()
                    .map(|version| VersionSummary {
                        id: version.id,
                        taken_at: version.taken_at,
                        actor: version.actor.clone(),
                        name: version.name.clone(),
                        size_in_bytes: version.content.len(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        summaries.sort_by_key(|summary| std::cmp::Reverse((summary.taken_at, summary.id)));
        Ok(summaries)
    }

    fn load_version(
        &self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<Option<Page>, StoreError> {
        let Some(version) = self
            .versions
            .get(&page_id)
            .and_then(|versions| versions.iter().find(|version| version.id == version_id))
        else {
            return Ok(None);
        };
        let mut page = decode_page(&version.content)
            .map_err(|error| StoreError::DamagedPage(page_id, error))?;
        if let Some(bytes) = &version.property_values {
            page.properties = decode_property_values(bytes)
                .map_err(|error| StoreError::DamagedPage(page_id, error))?;
        }
        Ok(Some(page))
    }

    fn archive_current_version(
        &mut self,
        page_id: DocumentId,
        name: Option<&str>,
        actor: &Actor,
        now: u64,
    ) -> Result<Option<VersionId>, StoreError> {
        let Some(row) = self.rows.get(&page_id) else {
            return Ok(None);
        };
        if row.document.kind == DocumentKind::Whiteboard {
            return Ok(None);
        }
        let (content, property_values) = (row.content.clone(), row.property_values.clone());
        let id = self.add_version(
            page_id,
            now,
            actor.clone(),
            name.map(str::to_string),
            content,
            property_values,
        );
        self.prune_versions(page_id, now);
        Ok(Some(id))
    }

    fn delete_version(
        &mut self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<(), StoreError> {
        if let Some(versions) = self.versions.get_mut(&page_id) {
            versions.retain(|version| version.id != version_id);
        }
        Ok(())
    }

    fn save_changes(&mut self, changes: &StoreChanges<'_>) -> Result<(), StoreError> {
        {
            let mut assets = self.assets.lock();
            for (asset_id, bytes) in &changes.saved_assets {
                assets.entry(*asset_id).or_insert_with(|| bytes.to_vec());
            }
        }
        if let Some(settings) = changes.settings {
            self.settings = Some(encode_settings(settings));
        }
        if let Some(workspace_name) = changes.workspace_name {
            self.workspace_name = Some(workspace_name.to_string());
        }
        if let Some(favourites) = changes.favourites {
            self.favourites = favourites.to_vec();
        }
        for removed_id in &changes.removed_documents {
            self.rows.remove(removed_id);
            self.versions.remove(removed_id);
        }
        for page in &changes.saved_pages {
            let new_content = encode_page(page);
            let new_values = (!page.properties.entries().is_empty())
                .then(|| encode_property_values(&page.properties));
            self.archive_before_overwrite(page.id, &new_content, new_values.as_deref(), changes);
            let position = self.rows.get(&page.id).map_or(0, |row| row.position);
            self.rows.insert(
                page.id,
                MemoryRow {
                    document: StoredDocument::of_page(page),
                    position,
                    content: encode_page(page),
                    property_values: (!page.properties.entries().is_empty())
                        .then(|| encode_property_values(&page.properties)),
                    strokes: Strokes::default(),
                    searchable: SearchableText::of_page(page),
                    saved_at: changes.saved_at,
                    saved_by: changes.saved_by.clone(),
                },
            );
        }
        for SavedWhiteboard { whiteboard, .. } in &changes.saved_whiteboards {
            let position = self.rows.get(&whiteboard.id).map_or(0, |row| row.position);
            self.rows.insert(
                whiteboard.id,
                MemoryRow {
                    document: StoredDocument::of_whiteboard(whiteboard),
                    position,
                    content: encode_whiteboard(whiteboard),
                    property_values: None,
                    strokes: whiteboard.strokes.clone(),
                    searchable: SearchableText::of_whiteboard(whiteboard),
                    saved_at: changes.saved_at,
                    saved_by: changes.saved_by.clone(),
                },
            );
        }
        for (_, ordered_ids) in &changes.orders {
            for (position, document_id) in ordered_ids.iter().enumerate() {
                if let Some(row) = self.rows.get_mut(document_id) {
                    row.position = position;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_titled(title: &str, parent: Option<DocumentId>) -> Page {
        let mut page = Page::new(title);
        page.parent = parent;
        page
    }

    #[test]
    fn a_saved_page_loads_back_identical() {
        let mut store = MemoryPageStore::default();
        let page = page_titled("Notes", None);
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&page],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.load_page(page.id), Ok(Some(page.clone())));
        assert_eq!(store.load_index(), Ok(vec![StoredDocument::of_page(&page)]));
    }

    #[test]
    fn a_saved_whiteboard_loads_back_identical() {
        let mut store = MemoryPageStore::default();
        let mut board = Whiteboard::new("Trip ideas");
        board.place_document_card(DocumentId::new(), crate::CanvasPoint::new(10.0, 20.0));
        store
            .save_changes(&StoreChanges {
                saved_whiteboards: vec![SavedWhiteboard {
                    whiteboard: &board,
                    strokes_before: None,
                }],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.load_whiteboard(board.id), Ok(Some(board.clone())));
        assert_eq!(
            store.load_index(),
            Ok(vec![StoredDocument::of_whiteboard(&board)])
        );
        assert!(store.load_page(board.id).is_err());
    }

    #[test]
    fn an_unknown_page_loads_nothing() {
        let store = MemoryPageStore::default();
        assert_eq!(store.load_page(DocumentId::new()), Ok(None));
        assert_eq!(store.load_index(), Ok(vec![]));
    }

    #[test]
    fn removed_documents_are_gone() {
        let mut store = MemoryPageStore::default();
        let page = page_titled("Draft", None);
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&page],
                ..StoreChanges::default()
            })
            .unwrap();
        store
            .save_changes(&StoreChanges {
                removed_documents: vec![page.id, DocumentId::new()],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.load_page(page.id), Ok(None));
        assert_eq!(store.load_index(), Ok(vec![]));
    }

    #[test]
    fn documents_come_back_in_their_saved_order() {
        let mut store = MemoryPageStore::default();
        let [first, second, third] = [
            page_titled("First", None),
            page_titled("Second", None),
            page_titled("Third", None),
        ];
        let order = [third.id, first.id, second.id];
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&first, &second, &third],
                saved_whiteboards: vec![],
                removed_documents: vec![],
                orders: vec![(None, &order)],
                settings: None,
                workspace_name: None,
                favourites: None,
                saved_assets: Vec::new(),
                ..StoreChanges::default()
            })
            .unwrap();
        let ids: Vec<DocumentId> = store
            .load_index()
            .unwrap()
            .into_iter()
            .map(|document| document.id)
            .collect();
        assert_eq!(ids, order);
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            StoreError::NewerDatabase {
                found: 3,
                supported: 1,
                written_by: None,
            }
            .to_string(),
            "the workspace was saved by a newer version of Atelier (layout 3, this version reads up to 1)"
        );
        assert_eq!(
            StoreError::NewerDatabase {
                found: 3,
                supported: 1,
                written_by: Some("0.3.0".to_string()),
            }
            .to_string(),
            "the workspace was upgraded by Atelier 0.3.0, a newer version (layout 3, this version reads up to 1)"
        );
        assert_eq!(
            StoreError::OlderPrototypeDatabase {
                found: 1,
                supported: 2
            }
            .to_string(),
            "the workspace was saved by an older prototype of Atelier (layout 1, this version only reads 2): create a new workspace"
        );
    }
}
