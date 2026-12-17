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
//! - `whiteboard`: [`WhiteboardCrdt`], with the repairs a merge may need;
//! - `workspace`: [`WorkspaceCrdt`], the tree of the documents (a Loro
//!   movable tree), what the sidebar shows of each, the workspace's name,
//!   settings and favourites.
//!
//! A document's own fields (icon, cover, database, scenes…) and a page's
//! property values are one value each for now; ADR 0082 moves the
//! database's schema and a row's values to one value per property and per
//! view in a later step.
//!
//! The store writes a Loro copy of every document it saves
//! (`storage::crdt_copies`), but doesn't read it yet.

mod page;
mod shared;
mod whiteboard;
#[cfg_attr(not(test), allow(dead_code))]
mod workspace;

pub(crate) use page::PageCrdt;
pub(crate) use shared::CrdtError;
pub(crate) use whiteboard::WhiteboardCrdt;
#[allow(unused_imports)]
pub(crate) use workspace::{TreeDocument, WorkspaceChanges, WorkspaceCrdt, WorkspaceTree};
