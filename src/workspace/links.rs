//! How a document is listed by its parent, whatever their kinds (ADR
//! 0025): a page lists a sub-document by a page block, a database lists its
//! rows, a whiteboard places a card for it, and the top level lists it in
//! the workspace's own list.
//!
//! The tree's operations (moving, copying, the Bin, deleting) go through
//! these helpers, so each one handles every kind of parent and child in a
//! single place. Like every change, they go through
//! [`Workspace::edit_page`] or [`Workspace::edit_whiteboard`], so they are
//! saved and undone with the operation.

use super::{DocumentKind, Workspace};
use crate::block::{Block, BlockKind};
use crate::ids::DocumentId;
use crate::page::PageIcon;
use crate::whiteboard::CanvasPoint;

/// The page block that listed a document in its parent, taken out when the
/// document moves: put back where it lands, it keeps its id. The card of a
/// document leaving a whiteboard is never kept: the coordinates of another
/// board mean nothing there.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ParentLink(Block);

/// Where a document goes among its new siblings: next to one of them (the
/// id, and whether it goes after it), or last.
pub(super) type Neighbor = Option<(DocumentId, bool)>;

impl Workspace {
    /// The kind of a document, `None` if there is no such document.
    pub(super) fn kind_of(&self, document_id: DocumentId) -> Option<DocumentKind> {
        self.info(document_id).map(|info| info.kind)
    }

    /// Sets the parent of a document, whatever its kind. `None` if there is
    /// no such document (or it can't be read).
    pub(super) fn set_parent(
        &mut self,
        document_id: DocumentId,
        parent: Option<DocumentId>,
    ) -> Option<()> {
        match self.kind_of(document_id)? {
            DocumentKind::Page | DocumentKind::Database => {
                self.edit_page(document_id, |page| page.parent = parent)
            }
            DocumentKind::Whiteboard => {
                self.edit_whiteboard(document_id, |whiteboard| whiteboard.parent = parent)
            }
        }
    }

    /// Sets when a document went to the Bin (`None`: it isn't there),
    /// whatever its kind. `None` if there is no such document (or it can't
    /// be read).
    pub(super) fn set_trashed_at(
        &mut self,
        document_id: DocumentId,
        trashed_at: Option<u64>,
    ) -> Option<()> {
        match self.kind_of(document_id)? {
            DocumentKind::Page | DocumentKind::Database => {
                self.edit_page(document_id, |page| page.trashed_at = trashed_at)
            }
            DocumentKind::Whiteboard => self.edit_whiteboard(document_id, |whiteboard| {
                whiteboard.trashed_at = trashed_at;
            }),
        }
    }

    /// Sets the icon of a document, whatever its kind (`None`: no icon of
    /// its own). Returns `None`, with nothing changed, if there is no such
    /// document (or it can't be read).
    ///
    /// ```
    /// use atelier_core::{PageIcon, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// workspace.set_document_icon(board, Some(PageIcon::emoji("🗺️")));
    /// assert_eq!(workspace.info(board).unwrap().icon, Some(PageIcon::emoji("🗺️")));
    /// ```
    pub fn set_document_icon(
        &mut self,
        document_id: DocumentId,
        icon: Option<PageIcon>,
    ) -> Option<()> {
        if self.is_read_only() {
            return None;
        }
        match self.kind_of(document_id)? {
            DocumentKind::Page | DocumentKind::Database => {
                self.edit_page(document_id, |page| page.icon = icon)
            }
            DocumentKind::Whiteboard => {
                self.edit_whiteboard(document_id, |whiteboard| whiteboard.icon = icon)
            }
        }
    }

    /// Takes `child` out of its parent `parent_id`'s content and returns
    /// the page block that listed it there. Nothing for a card (which goes,
    /// with what depends on it, see `Whiteboard::remove`) and for a database
    /// row (its row goes; its values stay with the page).
    pub(super) fn take_link(
        &mut self,
        parent_id: DocumentId,
        child: DocumentId,
    ) -> Option<ParentLink> {
        match self.kind_of(parent_id)? {
            DocumentKind::Page => self
                .edit_page(parent_id, |parent| parent.take_page_block(child))
                .flatten()
                .map(ParentLink),
            DocumentKind::Database => {
                self.edit_page(parent_id, |parent| {
                    if let Some(database) = &mut parent.database {
                        database.source_mut().remove_row(child);
                    }
                });
                None
            }
            DocumentKind::Whiteboard => {
                self.edit_whiteboard(parent_id, |whiteboard| {
                    whiteboard.remove_document_card(child);
                });
                None
            }
        }
    }

    /// Lists `child` in the page or whiteboard `parent_id`, next to
    /// `neighbor` (or last), with the page block it had (`link`) if it had
    /// one. Otherwise a new page block, or a new card at the board's free
    /// position (see [`Whiteboard::free_position`]).
    ///
    /// Databases are left out: a database lists its rows by itself (see
    /// `Workspace::move_page_into_database`).
    ///
    /// [`Whiteboard::free_position`]: crate::Whiteboard::free_position
    pub(super) fn attach_link(
        &mut self,
        parent_id: DocumentId,
        child: DocumentId,
        link: Option<ParentLink>,
        neighbor: Neighbor,
    ) -> Option<()> {
        match self.kind_of(parent_id)? {
            DocumentKind::Page => {
                let page_block = match link {
                    Some(ParentLink(page_block)) => page_block,
                    None => Block::new(BlockKind::Page { page: child }, ""),
                };
                self.edit_page(parent_id, |parent| {
                    parent.insert_page_block(page_block, neighbor);
                })
            }
            DocumentKind::Whiteboard => self.edit_whiteboard(parent_id, |whiteboard| {
                let position = whiteboard.free_position();
                whiteboard.insert_document_card(child, position, neighbor);
            }),
            DocumentKind::Database => None,
        }
    }

    /// Lists `child` at the end of the top-level documents.
    pub(super) fn attach_at_top_level(&mut self, child: DocumentId, index: Option<usize>) {
        self.remember_root_documents_before_change();
        let index = index.unwrap_or(self.root_documents.len());
        self.root_documents.insert(index, child);
        self.root_order_changed = true;
    }

    /// Takes `child` out of the top-level documents.
    pub(super) fn take_from_top_level(&mut self, child: DocumentId) {
        self.remember_root_documents_before_change();
        self.root_documents.retain(|&root_id| root_id != child);
        self.root_order_changed = true;
    }

    /// Moves the card of `document` on the whiteboard `whiteboard_id` to
    /// `position`: dragging a card on the canvas. The card keeps its place
    /// in the order of the cards, which is also the order of the board's
    /// sub-documents in the sidebar: dragging on the canvas never reorders
    /// the sidebar. Returns whether it moved; `false`, with nothing changed,
    /// when the document has no card there.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, DocumentKind, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// let kyoto = workspace
    ///     .create_on_whiteboard(board, DocumentKind::Page, "Kyoto", CanvasPoint::new(0.0, 0.0))
    ///     .unwrap();
    ///
    /// assert!(workspace.move_whiteboard_card(board, kyoto, CanvasPoint::new(120.0, 40.0)));
    /// let card = &workspace.whiteboard(board).unwrap().elements[0];
    /// assert_eq!(card.frame.origin, CanvasPoint::new(120.0, 40.0));
    /// ```
    pub fn move_whiteboard_card(
        &mut self,
        whiteboard_id: DocumentId,
        document: DocumentId,
        position: CanvasPoint,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !position.is_finite() {
            return false;
        }
        let has_card = self
            .info(whiteboard_id)
            .is_some_and(|info| info.children.contains(&document));
        if !has_card {
            return false;
        }
        self.edit_whiteboard(whiteboard_id, |whiteboard| {
            let index = whiteboard.card_of(document)?;
            whiteboard.elements[index].frame.origin = position;
            Some(())
        })
        .flatten()
        .is_some()
    }
}
