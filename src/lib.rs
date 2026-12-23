//! # atelier-core
//!
//! The core of Atelier. It holds everything that is not drawing: the
//! workspace and its documents (pages, databases, whiteboards), their
//! editing rules, undo, saving it all to an encrypted database on disk,
//! search, backups, export and import; later sync.
//!
//! A **workspace** ([`Workspace`]) holds every document of a user, as a
//! tree: pages, databases and whiteboards, each able to contain others. It keeps a light index of all pages in memory
//! and loads page contents only when they are opened.
//!
//! A **page** is an ordered list of **blocks** (paragraphs, headings, list
//! items, to-dos, sub-pages…). Every editing operation (typing, Enter,
//! Backspace, Markdown shortcuts, "Turn into…") is a method of [`Page`] that
//! returns where the cursor goes next.
//!
//! ## Place in the architecture
//!
//! The apps (`atelier-desktop` today, mobile later) call this library when the
//! user acts, and only draw the result. Keeping the rules here means:
//!
//! - they are tested without opening a window;
//! - every app behaves exactly the same;
//! - each operation can later become a CRDT operation for sync (see
//!   `architecture/sync.md` in the `atelier-docs` repository).
//!
//! ## Modules
//!
//! | Module | Content |
//! |---|---|
//! | `ids` | [`BlockId`], [`DocumentId`], [`WorkspaceId`], [`PropertyId`], [`SelectOptionId`], [`ViewId`] |
//! | `caret` | [`Caret`], a cursor position |
//! | `block` | [`Block`] and [`BlockKind`] |
//! | `database` | [`Database`]: its data ([`DataSource`]: properties, [`Property`], [`PropertyType`]); the values of each page ([`PagePropertiesValues`], [`PropertyValue`]); its views ([`View`], [`ViewLayout`]); matching a page that enters a database |
//! | `dates` | [`CalendarDate`], [`TimeOfDay`]: dates in the text, typed with `@` |
//! | `page` | [`Page`]: creation, editing operations, invariants |
//! | `whiteboard` | [`Whiteboard`]: an infinite canvas holding elements ([`WhiteboardElement`]: cards of documents, shapes, arrows…) and strokes (ADR 0025, 0067, 0068) |
//! | `workspace` | [`Workspace`], [`DocumentInfo`], [`PageStore`]: the tree of pages; undo and redo ([`EditKind`], [`PageCaret`], [`Actor`]); the settings ([`WorkspaceSettings`]); the versions behind it ([`WorkspaceVersions`]) |
//! | `storage` | Saving documents: [`encode_page`], [`decode_page`], [`encode_whiteboard`], [`decode_whiteboard`] (versioned formats), [`SqlitePageStore`] (the database), [`open_workspace_folder`] (a workspace on disk), [`BackupFolder`] and [`restore_backup`] (backups, ADR 0032) |
//! | `crdt` | Documents as Loro documents, for sync (ADR 0082): pages written and read back, merged by block. Not used by the store yet |
//! | `crypto` | Encryption: [`WorkspaceKey`], [`RecoveryPhrase`], [`KeysFile`], [`KeyVault`] |
//! | `export` | Exporting documents to Markdown (databases also as CSV) or HTML, images and files decrypted (ADR 0032): [`ExportJob`] |
//! | `import` | Importing other apps' exports (ADR 0024): [`ExportFiles`] (the archives), [`read_page_export`] (HTML page exports) into an [`ImportedTree`] |
//! | `search` | Finding documents by title and content (ADR 0027): [`SearchFilter`], [`SearchResult`], [`Excerpt`]; [`Workspace::search`] puts them together |
//! | `markdown`, `clipboard` | Blocks as Markdown and on the clipboard: [`encode_blocks`], [`decode_blocks`] |
//! | `text_table` | [`TextTable`]: the simple tables of pages and whiteboards (ADR 0074) |
//! | `text` | Cursor movement inside text ([`previous_boundary`]…) |
//!
//! ## Text positions
//!
//! Every `offset` in this crate is a byte offset in UTF-8 text, and always
//! falls on a character boundary: `"é"` is 2 bytes, `"👍🏽"` is 8. The helpers
//! of the `text` module compute safe positions.

#![warn(missing_docs)]

mod block;
mod caret;
mod clipboard;
mod crdt;
mod crypto;
mod database;
mod dates;
mod export;
mod ids;
mod import;
mod internal_link;
mod markdown;
mod page;
mod search;
mod storage;
mod text;
mod text_table;
mod whiteboard;
mod workspace;

#[cfg(test)]
mod test_support;

pub use block::{
    Block, BlockFont, BlockKind, BlockMedia, EmbedAlign, EmbedFrame, INLINE_OBJECT_CHARACTER,
    TextMark, TextStyle,
};
pub use caret::Caret;
pub use clipboard::{decode_blocks, decode_board_clip, encode_blocks, encode_board_clip};
/// Wipes a secret from memory when dropped: for the crates that carry one.
pub use zeroize::Zeroizing;

pub use crypto::{
    DeviceSyncSecret, InsecureFileKeyVault, KEY_LENGTH, KEYS_FORMAT_VERSION, KeyError, KeyVault,
    KeysFile, MemoryKeyVault, NotSealedWithTheseKeys, PACKET_NONCE_LENGTH, PAIRING_CODE_DIGITS,
    PROOF_LENGTH, PairingMessage, PairingNonce, RECOVERY_PHRASE_WORD_COUNT, RecoveryPhrase,
    SyncKeys, SystemKeyVault, WorkspaceKey, new_pairing_nonce, pairing_code, pairing_commitment,
};
pub use database::{
    BoardColumn, CardSize, ColumnWidth, Currency, DataSource, Database, DatabaseError, DateTarget,
    FIRST_VIEW_NAME, Filter, FilterCondition, MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, NumberFormat,
    NumberStyle, OptionColor, PageOpening, PagePropertiesValues, PageProperty, Property,
    PropertyType, PropertyValue, RowContent, RowLimit, SelectOption, Sort, SortDirection,
    StatusGroup, StatusOption, View, ViewLayout, ViewsEditor, can_group_by, comparable_text,
};
pub use dates::{
    CalendarDate, CalendarMonth, CalendarWeek, Reminder, TextDate, TimeOfDay, WEEKS_SHOWN,
};
pub use export::{
    BoardSvgText, ExportError, ExportFormat, ExportJob, ExportProgress, ExportReport, board_svg,
};
pub use ids::{
    AssetId, BlockId, DevicePeerId, DocumentId, ElementId, PropertyId, SceneId, SelectOptionId,
    ViewId, WorkspaceId,
};
pub use import::{
    ExportFiles, IMPORT_SYMBOLS, ImportError, ImportedBlock, ImportedColumn, ImportedCover,
    ImportedDatabase, ImportedDocument, ImportedIcon, ImportedKind, ImportedLayout, ImportedNote,
    ImportedPage, ImportedProperty, ImportedRow, ImportedTree, ImportedView, closest_symbol,
    read_database_content, read_page_content, read_page_export,
};
pub use internal_link::{
    block_address, document_address, is_internal_address, linked_block, linked_document,
};
pub use markdown::{blocks_from_markdown, blocks_to_markdown, blocks_to_markdown_with_titles};
pub use page::{
    BlockPlace, COVER_POSITION_MAX, CoverPattern, ImageAddressError, InvariantError,
    MAX_IMAGE_ADDRESS_BYTES, Page, PageCover, PageIcon, ViewBlock, check_image_address,
    image_address_in_text, is_openable_address,
};
pub use search::{
    BlockMatch, CONTENT_SEARCH_MIN_CHARACTERS, Excerpt, SearchFilter, SearchResult, SearchableText,
    excerpt, first_match, search_words,
};
pub use storage::{
    ATELIER_FILE_EXTENSION, AUTOMATIC_BACKUP_INTERVAL, Atelier, AtelierVault, BACKUP_EXTENSION,
    BackupError, BackupFile, BackupFolder, BackupKind, BackupSource, BackupSummary,
    DATABASE_FILE_NAME, FIRST_RELEASED_SCHEMA_VERSION, FailedUpgrade, JoiningWorkspace,
    KEPT_AFTER_DELETION, KEPT_DAYS, KEPT_MONTHS, KEPT_WEEKS, KEYS_FILE_NAME, KeptWorkspace,
    LOCK_FILE_NAME, LockReason, LockedAtelier, LockedFolder, MissingDatabase, NewAtelier,
    NewWorkspace, NewerWorkspace, OpenedAtelier, OpenedFolder, OpenedWorkspace,
    PAGE_FORMAT_VERSION, PROPERTY_VALUES_FORMAT_VERSION, PageFormatError, PendingUpgrade,
    SCHEMA_VERSION, STROKES_FORMAT_VERSION, SqlitePageStore, UpgradedWorkspace,
    WHITEBOARD_FORMAT_VERSION, WorkspaceContents, WorkspacePlace, WorkspaceSummary, decode_page,
    decode_property_values, decode_strokes, decode_whiteboard, encode_page, encode_property_values,
    encode_strokes, encode_whiteboard, folder_with_phrase, inspect_backup, open_atelier,
    open_workspace_folder, remove_workspace_folder, restore_backup, workspace_summary,
    workspaces_in,
};
pub use text::{next_boundary, next_word_end, previous_boundary, previous_word_start};
pub use text_table::{MAX_TABLE_SIDE, NEW_TABLE_SIZE, TextTable};
pub use whiteboard::{
    ArrowHead, ArrowRecord, BoardClip, BoardText, BoardTextSize, BrushPoint, CARD_SPACING,
    CanvasOffset, CanvasPoint, CanvasRect, CanvasSize, Connector, ConnectorEnd, ConnectorRoute,
    ConnectorTip, DATABASE_PREVIEW_SIZE, DOCUMENT_CARD_SIZE, DOCUMENT_PREVIEW_SIZE, DocumentCard,
    DocumentConnection, DocumentDisplay, Drawn, ElementKind, ElementRecord, ElementRecordKind,
    ElementSide, EngineState, FILE_CARD_SIZE, FULL_PRESSURE_FORCE, GRID_STEP, HeldTip,
    INK_OVERHANG, INK_SHARE_ON_ELEMENT, INKING_ENGINE_EDGE, LayerMove, MIN_ELEMENT_SIZE, MaskStep,
    NearbyAnchor, PILL_SIZE, PenTilt, RefinedStroke, ResizeHandle, SECTION_SIZE,
    SECTION_TITLE_HEIGHT, SHAPE_SIZE, SIBLING_GAP, STICKY_NOTE_SIZE, Scene, SceneName, Shape,
    ShapeForm, ShapeOutline, Stroke, StrokeColor, StrokeKind, StrokePoint, StrokeTool,
    StrokeTransform, Strokes, TABLE_CELL_SIZE, TEXT_SIZE, TILE_SIZE, Tile, TileId,
    UNITS_PER_CANVAS_UNIT, Wave, Whiteboard, WhiteboardElement, WhiteboardError, arrowhead,
    classify_stroke, path_middle, polygon_contains, recognise_shape, refine_stroke, wave_path,
};
pub use workspace::{
    Actor, AssetError, AssetReader, CloseError, CopyDifference, DataSourceState, DocumentFacts,
    DocumentInfo, DocumentKind, EditKind, FormerKey, HistoryError, ImageKind, ImportDestination,
    ImportJob, ImportProgress, ImportReport, ImportedPageNotes, ItemCounts, KeyringChange,
    KeyringContents, KeyringWorkspace, LinkDirection, LinkedPage, MANY_ROWS_TO_COPY,
    MAX_DEVICE_NAME_CHARS, MAX_FILE_BYTES, MAX_IMAGE_BYTES, MemoryPageStore, NewKey, PageCaret,
    PageDeletion, PagePlace, PageStore, PastedRows, PendingAsset, ReceivedChanges, ReportedNote,
    SYNC_PACKET_FORMAT_VERSION, SavedWhiteboard, StoreChanges, StoreError, StoredDocument,
    SyncChanges, SyncCopyCheck, SyncCopyDifference, SyncDevice, SyncDeviceChange, SyncDeviceId,
    SyncMessage, SyncPacketError, SyncVersions, TidyUp, UpcomingReminder, VersionId,
    VersionSummary, ViewSource, ViewStart, ViewsOwner, WebCover, Workspace, WorkspaceError,
    WorkspaceSettings, WorkspaceUpgrade, WorkspaceVersions, image_size,
};
