//! Documents as Loro documents, for sync (ADR 0082).
//!
//! Sync merges the changes of several devices. To do so, each document is
//! kept as a Loro document (a CRDT) next to the model the editor works on:
//! the store compares the [`Page`] with what it last wrote and turns the
//! difference into Loro changes, and reads the [`Page`] back after changes
//! from other devices.
//!
//! Merging is done **by block** (ADR 0081): a page is an ordered list of
//! block ids plus one whole value per block. Two devices changing two
//! different blocks keep both changes; two changing the same block keep one
//! whole version of it, the same on every device.
//!
//! A whiteboard is merged **by element and by stroke** the same way: an
//! ordered list of element ids, one value per element, one per stroke.
//!
//! - `shared`: the Loro document, ordered ids, versioned values, errors;
//! - `page`: [`PageCrdt`], pages and databases;
//! - `whiteboard`: `WhiteboardCrdt`, with the repairs a merge may need.
//!
//! A document's own fields (icon, cover, database, scenes…) and a page's
//! property values are one value each for now; ADR 0082 moves the tree,
//! the title and the icon to the workspace's document, and the database's
//! schema and a row's values to one value per property and per view, in
//! later steps.
//!
//! The store writes a Loro copy of every page it saves
//! (`storage::page_crdts`), but doesn't read it yet.

mod page;
mod shared;
// Used only by the tests until the store writes whiteboard copies (the
// next commit).
#[cfg_attr(not(test), allow(dead_code))]
mod whiteboard;

pub(crate) use page::PageCrdt;
pub(crate) use shared::CrdtError;
