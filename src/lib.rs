//! # atelier-core
//!
//! The core of Atelier. It holds everything that is not drawing: today the
//! page model and its editing rules; later storage, history and sync.
//!
//! A **page** is an ordered list of **blocks** (paragraphs, headings, list
//! items, to-dos…). Every editing operation (typing, Enter, Backspace,
//! Markdown shortcuts, "Turn into…") is a method of [`Page`] that returns where
//! the cursor goes next.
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
//! | `ids` | [`BlockId`] |
//! | `caret` | [`Caret`], a cursor position |
//! | `block` | [`Block`] and [`BlockKind`] |
//! | `page` | [`Page`]: creation, editing operations, invariants |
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
mod ids;
mod page;
mod text;

#[cfg(test)]
mod test_support;

pub use block::{Block, BlockKind};
pub use caret::Caret;
pub use ids::BlockId;
pub use page::{InvariantError, Page};
pub use text::{next_boundary, next_word_end, previous_boundary, previous_word_start};
