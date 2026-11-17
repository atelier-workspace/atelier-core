//! Storage: how pages are written to disk and read back (ADR 0003 and ADR
//! 0007 in the docs repository).
//!
//! - `format`: a page turned into bytes and back ([`encode_page`],
//!   [`decode_page`]), with a format version so old saves stay readable.
//!
//! The encrypted SQLite database (a `PageStore`) comes next.

mod format;

pub use format::{PAGE_FORMAT_VERSION, PageFormatError, decode_page, encode_page};
