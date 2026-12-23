//! Storage: how pages are written to disk and read back (ADR 0003 and ADR
//! 0007 in the docs repository).
//!
//! - `format`: a page turned into bytes and back ([`encode_page`],
//!   [`decode_page`]), and its property values, with a format version so
//!   old saves stay readable; a whiteboard the same way
//!   ([`encode_whiteboard`], [`decode_whiteboard`]);
//! - `sqlite`: the database of a workspace ([`SqlitePageStore`]);
//! - `backup`: backups of a workspace, and restoring one
//!   ([`BackupFolder`], [`restore_backup`], ADR 0032);
//! - `folder`: a workspace on disk, encrypted and locked
//!   ([`open_workspace_folder`]);
//! - `page_versions`: the table of a page's versions (ADR 0079);
//! - `crdt_copies`: the Loro copy of every document, for sync (ADR 0082);
//! - `migrations`: upgrading a workspace saved by an older release
//!   ([`FIRST_RELEASED_SCHEMA_VERSION`], ADR 0037).

mod backup;
mod crdt_copies;
mod folder;
mod format;
mod library;
mod migrations;
mod page_versions;
mod sqlite;
mod sync_exchange;

pub use atelier::{
    Atelier, AtelierVault, KEPT_AFTER_DELETION, KeptWorkspace, LockedAtelier, NewAtelier,
    OpenedAtelier, WorkspacePlace, open_atelier,
};
pub use backup::{
    AUTOMATIC_BACKUP_INTERVAL, BACKUP_EXTENSION, BackupError, BackupFile, BackupFolder, BackupKind,
    BackupSource, BackupSummary, KEPT_DAYS, KEPT_MONTHS, KEPT_WEEKS, inspect_backup,
    restore_backup,
};
pub use folder::{
    DATABASE_FILE_NAME, FailedUpgrade, JoiningWorkspace, KEYS_FILE_NAME, LOCK_FILE_NAME,
    LockReason, LockedFolder, MissingDatabase, NewWorkspace, NewerWorkspace, OpenedFolder,
    OpenedWorkspace, PendingUpgrade, UpgradedWorkspace, open_workspace_folder,
};
pub use library::{
    WorkspaceContents, WorkspaceSummary, folder_with_phrase, remove_workspace_folder,
    workspace_summary, workspaces_in,
};

mod atelier;
mod atelier_file;
pub use atelier_file::ATELIER_FILE_EXTENSION;
pub(crate) use atelier_file::{
    FORMAT_NAME, FormatVersions, MANIFEST_PATH, Manifest, ManifestAsset, ManifestDocument,
    ManifestKind, asset_path, document_path,
};
pub use format::{
    PAGE_FORMAT_VERSION, PROPERTY_VALUES_FORMAT_VERSION, PageFormatError, STROKES_FORMAT_VERSION,
    WHITEBOARD_FORMAT_VERSION, decode_page, decode_property_values, decode_strokes,
    decode_whiteboard, encode_page, encode_property_values, encode_strokes, encode_whiteboard,
};
pub(crate) use format::{decode_page_repairing, decode_settings, encode_settings};
pub use migrations::FIRST_RELEASED_SCHEMA_VERSION;
pub use sqlite::{SCHEMA_VERSION, SqlitePageStore};
