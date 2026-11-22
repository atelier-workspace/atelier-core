//! Storage: how pages are written to disk and read back (ADR 0003 and ADR
//! 0007 in the docs repository).
//!
//! - `format`: a page turned into bytes and back ([`encode_page`],
//!   [`decode_page`]), and its property values, with a format version so
//!   old saves stay readable;
//! - `sqlite`: the database of a workspace ([`SqlitePageStore`]);
//! - `folder`: a workspace on disk, encrypted and locked
//!   ([`open_workspace_folder`]).

mod folder;
mod format;
mod sqlite;

pub use folder::{
    DATABASE_FILE_NAME, KEYS_FILE_NAME, LOCK_FILE_NAME, LockReason, LockedFolder, MissingDatabase,
    OpenedFolder, open_workspace_folder,
};

pub use format::{
    PAGE_FORMAT_VERSION, PROPERTY_VALUES_FORMAT_VERSION, PageFormatError, decode_page,
    decode_property_values, encode_page, encode_property_values,
};
pub(crate) use format::{decode_settings, encode_settings};
pub use sqlite::{SCHEMA_VERSION, SqlitePageStore};
