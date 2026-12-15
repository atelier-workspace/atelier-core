//! The rules every workspace respects, and how to check them.
//!
//! The workspace operations are written to preserve these rules; the tests
//! call [`Workspace::validate`] after every operation to prove it.

use std::fmt;

use super::{DocumentKind, Workspace, sub_pages_of};
use crate::ids::DocumentId;
use crate::page::{InvariantError, PageCover};
use crate::whiteboard::WhiteboardError;

/// A broken workspace invariant, reported by [`Workspace::validate`].
///
/// If this ever shows up outside a test, there is a bug in a workspace
/// operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceError {
    /// A loaded page breaks one of its own rules.
    InvalidPage(DocumentId, InvariantError),
    /// A loaded whiteboard breaks one of its own rules.
    InvalidWhiteboard(DocumentId, WhiteboardError),
    /// A loaded page or whiteboard disagrees with its index entry (id,
    /// kind, parent, title, icon, sub-documents…).
    PageOutOfSync(DocumentId),
    /// This id is listed (as a top-level document, a parent or a child) or
    /// mentioned, but isn't in the index: a page deleted for good takes its
    /// mentions with it.
    MissingDocument(DocumentId),
    /// This document isn't listed exactly once where it belongs: among the
    /// top-level documents if it has no parent, among its parent's children
    /// otherwise.
    MisplacedDocument(DocumentId),
    /// Following the parents of this document never reaches the top level.
    Cycle(DocumentId),
    /// This document has unsaved changes but is not loaded: they would be
    /// lost.
    UnsavedNotLoaded(DocumentId),
    /// The property values of this page are kept twice: in the loaded page
    /// and among the values of unloaded rows. One of them would go stale.
    PropertyValuesKeptTwice(DocumentId),
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkspaceError::InvalidPage(page_id, error) => {
                write!(formatter, "page {} is invalid: {error}", page_id.0)
            }
            WorkspaceError::InvalidWhiteboard(whiteboard_id, error) => {
                write!(
                    formatter,
                    "whiteboard {} is invalid: {error}",
                    whiteboard_id.0
                )
            }
            WorkspaceError::PageOutOfSync(page_id) => {
                write!(formatter, "page {} disagrees with the index", page_id.0)
            }
            WorkspaceError::MissingDocument(document_id) => {
                write!(formatter, "document {} is not in the index", document_id.0)
            }
            WorkspaceError::MisplacedDocument(document_id) => write!(
                formatter,
                "document {} is not listed exactly once by its parent",
                document_id.0
            ),
            WorkspaceError::Cycle(document_id) => {
                write!(formatter, "document {} is its own ancestor", document_id.0)
            }
            WorkspaceError::UnsavedNotLoaded(document_id) => write!(
                formatter,
                "document {} has unsaved changes but is not loaded",
                document_id.0
            ),
            WorkspaceError::PropertyValuesKeptTwice(document_id) => write!(
                formatter,
                "the property values of page {} are kept twice",
                document_id.0
            ),
        }
    }
}

impl std::error::Error for WorkspaceError {}

impl Workspace {
    /// Checks every invariant of the workspace (see [`Workspace`]) and
    /// returns the first broken rule, if any.
    ///
    /// Pages that are not loaded are only checked through the index: their
    /// contents were checked when they were loaded.
    pub fn validate(&self) -> Result<(), WorkspaceError> {
        for root_id in &self.root_documents {
            let info = self
                .index
                .get(root_id)
                .ok_or(WorkspaceError::MissingDocument(*root_id))?;
            if info.parent.is_some() || info.trashed_at.is_some() {
                return Err(WorkspaceError::MisplacedDocument(*root_id));
            }
        }

        for (document_id, info) in &self.index {
            for child_id in &info.children {
                let child = self
                    .index
                    .get(child_id)
                    .ok_or(WorkspaceError::MissingDocument(*child_id))?;
                if child.parent != Some(*document_id) || child.trashed_at.is_some() {
                    return Err(WorkspaceError::MisplacedDocument(*child_id));
                }
            }

            if let Some(missing) = info
                .mentions
                .iter()
                .find(|mentioned| !self.index.contains_key(mentioned))
            {
                return Err(WorkspaceError::MissingDocument(*missing));
            }

            // A trashed document is listed nowhere, and its parent may be
            // gone (deleted for good while it was in the trash).
            if info.trashed_at.is_some() {
                let listed_at_top = self.root_documents.contains(document_id);
                let listed_in_parent = info
                    .parent
                    .and_then(|parent_id| self.index.get(&parent_id))
                    .is_some_and(|parent| parent.children.contains(document_id));
                if info.id != *document_id || listed_at_top || listed_in_parent {
                    return Err(WorkspaceError::MisplacedDocument(*document_id));
                }
                continue;
            }

            let listings = match info.parent {
                None => &self.root_documents,
                Some(parent_id) => {
                    &self
                        .index
                        .get(&parent_id)
                        .ok_or(WorkspaceError::MissingDocument(parent_id))?
                        .children
                }
            };
            let times_listed = listings
                .iter()
                .filter(|&&listed_id| listed_id == *document_id)
                .count();
            if info.id != *document_id || times_listed != 1 {
                return Err(WorkspaceError::MisplacedDocument(*document_id));
            }

            if self.ancestors(*document_id).len() >= self.index.len() {
                return Err(WorkspaceError::Cycle(*document_id));
            }
        }

        for document_id in &self.unsaved_documents {
            if !self.is_loaded(*document_id) {
                return Err(WorkspaceError::UnsavedNotLoaded(*document_id));
            }
        }

        for (page_id, page) in &self.loaded_pages {
            page.validate()
                .map_err(|error| WorkspaceError::InvalidPage(*page_id, error))?;
            let info = self
                .index
                .get(page_id)
                .ok_or(WorkspaceError::MissingDocument(*page_id))?;
            if self.unloaded_property_values.contains_key(page_id) {
                return Err(WorkspaceError::PropertyValuesKeptTwice(*page_id));
            }
            let agrees_with_index = page.id == *page_id
                && DocumentKind::of_page(page) == info.kind
                && page.parent == info.parent
                && page.title() == info.title
                && page.icon == info.icon
                && page.trashed_at == info.trashed_at
                && page.mentioned_pages() == info.mentions
                && page.reminders() == info.reminders
                && page.cover.and_then(PageCover::image) == info.cover
                && sub_pages_of(page) == info.children;
            if !agrees_with_index {
                return Err(WorkspaceError::PageOutOfSync(*page_id));
            }
        }

        for (whiteboard_id, whiteboard) in &self.loaded_whiteboards {
            whiteboard
                .validate()
                .map_err(|error| WorkspaceError::InvalidWhiteboard(*whiteboard_id, error))?;
            let info = self
                .index
                .get(whiteboard_id)
                .ok_or(WorkspaceError::MissingDocument(*whiteboard_id))?;
            let agrees_with_index = whiteboard.id == *whiteboard_id
                && info.kind == DocumentKind::Whiteboard
                && whiteboard.parent == info.parent
                && whiteboard.title == info.title
                && whiteboard.icon == info.icon
                && whiteboard.trashed_at == info.trashed_at
                && whiteboard.linked_documents() == info.mentions
                && whiteboard.assets() == info.block_assets
                && whiteboard.document_connections() == info.connections
                && whiteboard.scene_names() == info.scenes
                && whiteboard.sub_documents() == info.children
                && !self.loaded_pages.contains_key(whiteboard_id);
            if !agrees_with_index {
                return Err(WorkspaceError::PageOutOfSync(*whiteboard_id));
            }
        }
        Ok(())
    }
}
