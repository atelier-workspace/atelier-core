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
//! This first step holds pages only. The page's own fields (icon, cover,
//! database…) are one value for now; ADR 0082 moves the tree, the title and
//! the icon to the workspace's document, and the database's schema to one
//! value per property and per view, in later steps.
//!
//! Nothing in the store uses this module yet: it is tested on its own until
//! the store writes Loro documents (the next step).

// Used only by the tests until the store writes Loro documents; the store
// will then use `page::PageCrdt` and this line goes.
#![cfg_attr(not(test), allow(dead_code))]

mod page;
