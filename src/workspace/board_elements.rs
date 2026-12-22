//! What a whiteboard's elements need from the rest of the workspace (ADR
//! 0067): links to documents that live elsewhere, documents shown by their
//! content, removing and pasting cards with their documents, and the pages
//! joined by an arrow.
//!
//! Everything else (moving, resizing, colours, scenes…) only changes the
//! board: the apps do it with [`Workspace::edit_whiteboard`] and the
//! methods of [`Whiteboard`](crate::Whiteboard).

use std::collections::HashMap;

use super::{DocumentKind, Workspace};
use crate::ids::{DocumentId, ElementId};
use crate::whiteboard::{
    BoardClip, CanvasOffset, CanvasPoint, CanvasRect, DATABASE_PREVIEW_SIZE, DOCUMENT_CARD_SIZE,
    DOCUMENT_PREVIEW_SIZE, DocumentCard, DocumentDisplay, ElementKind, WhiteboardElement,
};
use crate::workspace::PagePlace;

/// Another document joined to a document by an arrow of a whiteboard: a
/// line of its "Linked pages".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedPage {
    /// The other document.
    pub document: DocumentId,
    /// The whiteboard the arrow is on.
    pub whiteboard: DocumentId,
    /// The arrow.
    pub connector: ElementId,
    /// Which way it goes.
    pub direction: LinkDirection,
    /// The arrow's label (may be empty).
    pub label: String,
}

/// Which way an arrow goes, seen from one of the documents it joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkDirection {
    /// From this document to the other one.
    To,
    /// From the other one to this document.
    From,
    /// Both ways, or a plain line.
    Both,
}

impl Workspace {
    /// Whether `document_id` is a whiteboard whose elements can change: in
    /// the tree, in a workspace that isn't read-only.
    fn is_changeable_whiteboard(&self, document_id: DocumentId) -> bool {
        !self.is_read_only()
            && self.kind_of(document_id) == Some(DocumentKind::Whiteboard)
            && !self.is_in_trash(document_id)
    }

    /// Puts a link to `document` on a whiteboard, its card's corner at
    /// `position`, in front of everything: the document stays where it is
    /// in the tree, and the board joins its backlinks. Returns the new
    /// element's id.
    ///
    /// Returns `None`, and changes nothing, if the board can't change, the
    /// document is unknown, in the Bin or the board itself, or `position`
    /// isn't a point of the canvas.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// let kyoto = workspace.create_page("Kyoto");
    /// workspace.place_link_on_whiteboard(board, kyoto, CanvasPoint::default()).unwrap();
    /// assert_eq!(workspace.info(kyoto).unwrap().parent, None);
    /// assert_eq!(workspace.backlinks(kyoto), [board]);
    /// ```
    pub fn place_link_on_whiteboard(
        &mut self,
        whiteboard_id: DocumentId,
        document: DocumentId,
        position: CanvasPoint,
    ) -> Option<ElementId> {
        let can_be_linked = document != whiteboard_id
            && self.info(document).is_some()
            && !self.is_in_trash(document);
        if !self.is_changeable_whiteboard(whiteboard_id) || !can_be_linked || !position.is_finite()
        {
            return None;
        }
        self.edit_whiteboard(whiteboard_id, |board| {
            board.add_element(WhiteboardElement::new(
                ElementKind::Link(DocumentCard::new(document)),
                CanvasRect::new(position, DOCUMENT_CARD_SIZE),
            ))
        })
    }

    /// Shows a document of a whiteboard as a card or by its content, at the
    /// usual size for it. A database shown by its content for the first
    /// time gets copies of its views, which then live their own life (ADR
    /// 0023).
    ///
    /// Returns whether it is now shown that way: `false`, with nothing
    /// changed, if the element shows no document, its document is gone, or
    /// for the content of a whiteboard (a board is never drawn in a board).
    pub fn show_on_whiteboard(
        &mut self,
        whiteboard_id: DocumentId,
        element_id: ElementId,
        display: DocumentDisplay,
    ) -> bool {
        if !self.is_changeable_whiteboard(whiteboard_id) {
            return false;
        }
        let Some(card) = self
            .open_whiteboard(whiteboard_id)
            .and_then(|board| board.element(element_id))
            .and_then(WhiteboardElement::document_card)
        else {
            return false;
        };
        if card.display == display {
            return true;
        }
        let document = card.document;
        let has_no_view = card.views.is_empty();
        let (size, new_views) = match (display, self.kind_of(document)) {
            (DocumentDisplay::Card, _) => (DOCUMENT_CARD_SIZE, None),
            (DocumentDisplay::Content, Some(DocumentKind::Page)) => (DOCUMENT_PREVIEW_SIZE, None),
            (DocumentDisplay::Content, Some(DocumentKind::Database)) => {
                let Some(database) = self.open_database(document) else {
                    return false;
                };
                let copies = database
                    .views()
                    .iter()
                    .map(crate::database::View::copy_with_new_id)
                    .collect::<Vec<_>>();
                (DATABASE_PREVIEW_SIZE, has_no_view.then_some(copies))
            }
            (DocumentDisplay::Content, Some(DocumentKind::Whiteboard) | None) => return false,
        };
        self.edit_whiteboard(whiteboard_id, |board| {
            board.change_element(element_id, |element| {
                element.frame.size = size;
                if let Some(card) = element.document_card_mut() {
                    card.display = display;
                    if let Some(views) = new_views {
                        card.views = views;
                    }
                }
            })
        })
        .flatten()
        .is_some()
    }

    /// Removes elements and strokes from a whiteboard: the sub-documents
    /// among them go to the Bin, as when they are deleted anywhere else;
    /// links go without touching their document. Sections leave what they
    /// hold. Returns whether something went.
    pub fn remove_from_whiteboard(
        &mut self,
        whiteboard_id: DocumentId,
        elements: &[ElementId],
    ) -> bool {
        if !self.is_changeable_whiteboard(whiteboard_id) {
            return false;
        }
        let Some(board) = self.open_whiteboard(whiteboard_id) else {
            return false;
        };
        if !elements.iter().any(|&id| board.holds(id)) {
            return false;
        }
        let sub_documents: Vec<DocumentId> = elements
            .iter()
            .filter_map(|&id| board.element(id)?.document())
            .collect();
        // All at once on the board first: an arrow between two of them goes
        // with them, whatever the order the documents leave in.
        self.edit_whiteboard(whiteboard_id, |board| board.remove(elements));
        for document in sub_documents {
            self.move_to_trash(document);
        }
        true
    }

    /// Pastes what was copied from a whiteboard
    /// ([`Whiteboard::copy`](crate::Whiteboard::copy)) on this one, moved by
    /// `offset`, in front of everything. Returns the new elements and
    /// strokes, back to front; empty if nothing could be pasted.
    ///
    /// The document of a pasted card is copied with its sub-documents: it
    /// has one place in the tree. If it went to the Bin since (it was cut),
    /// it comes back here instead. A document this workspace doesn't know
    /// (copied from another one) is left out, its links too.
    ///
    /// ```
    /// use atelier_core::{CanvasOffset, CanvasPoint, DocumentKind, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// let kyoto = workspace
    ///     .create_on_whiteboard(board, DocumentKind::Page, "Kyoto", CanvasPoint::default())
    ///     .unwrap();
    /// let card = workspace.whiteboard(board).unwrap().elements[0].id;
    /// let clip = workspace.whiteboard(board).unwrap().copy(&[card]);
    /// workspace.paste_on_whiteboard(board, &clip, CanvasOffset::new(24.0, 24.0));
    /// assert_eq!(workspace.info(board).unwrap().children.len(), 2);
    /// ```
    pub fn paste_on_whiteboard(
        &mut self,
        whiteboard_id: DocumentId,
        clip: &BoardClip,
        offset: CanvasOffset,
    ) -> Vec<ElementId> {
        let lands_on_the_canvas = clip
            .bounds()
            .is_some_and(|bounds| bounds.moved_by(offset).is_drawable());
        if !self.is_changeable_whiteboard(whiteboard_id) || !lands_on_the_canvas {
            return Vec::new();
        }
        // Which document each card will show. The copies are placed on the
        // board by the copy itself: `Whiteboard::paste` then gives them
        // their own card, as it was copied.
        let mut shown: HashMap<ElementId, DocumentId> = HashMap::new();
        for element in &clip.elements {
            let document = match &element.kind {
                ElementKind::Document(card) => {
                    self.document_for_a_pasted_card(whiteboard_id, card.document)
                }
                ElementKind::Link(card) => {
                    let can_be_linked = card.document != whiteboard_id
                        && self.info(card.document).is_some()
                        && !self.is_in_trash(card.document);
                    can_be_linked.then_some(card.document)
                }
                _ => None,
            };
            if let Some(document) = document {
                shown.insert(element.id, document);
            }
        }
        self.edit_whiteboard(whiteboard_id, |board| {
            board.paste(clip, offset, |element| shown.get(&element.id).copied())
        })
        .unwrap_or_default()
    }

    /// The document a pasted card of `document` shows, already a
    /// sub-document of the whiteboard: the document itself if it was in the
    /// Bin, else a copy of it.
    fn document_for_a_pasted_card(
        &mut self,
        whiteboard_id: DocumentId,
        document: DocumentId,
    ) -> Option<DocumentId> {
        if self.info(document)?.trashed_at.is_none() {
            return self.copy_page(document, PagePlace::Inside(whiteboard_id));
        }
        // Checked as if it were out of the Bin: a board can't come back
        // inside itself.
        if document == whiteboard_id || self.ancestors(whiteboard_id).contains(&document) {
            return None;
        }
        self.restore(document)?;
        if self.info(document)?.parent != Some(whiteboard_id) {
            self.move_page_onto_whiteboard(document, whiteboard_id, CanvasPoint::default())
                .then_some(())?;
        }
        Some(document)
    }

    /// The documents joined to `document` by an arrow of a whiteboard: its
    /// "Linked pages", by title. Boards and documents in the Bin are left
    /// out. Read from the index: no board is loaded.
    ///
    /// ```
    /// use atelier_core::{
    ///     CanvasPoint, CanvasRect, Connector, ConnectorEnd, ConnectorRoute, DocumentKind,
    ///     ElementKind, LinkDirection, WhiteboardElement, Workspace,
    /// };
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// let mut place = |title| {
    ///     workspace
    ///         .create_on_whiteboard(board, DocumentKind::Page, title, CanvasPoint::default())
    ///         .unwrap()
    /// };
    /// let (kyoto, osaka) = (place("Kyoto"), place("Osaka"));
    /// workspace.edit_whiteboard(board, |board| {
    ///     let held = |index: usize| ConnectorEnd::Attached {
    ///         element: board.elements[index].id,
    ///         side: None,
    ///     };
    ///     let arrow = Connector::new(held(0), held(1), ConnectorRoute::Elbow, true);
    ///     board.add_element(WhiteboardElement::new(
    ///         ElementKind::Connector(arrow),
    ///         CanvasRect::default(),
    ///     ));
    /// });
    /// let linked = workspace.linked_pages(osaka);
    /// assert_eq!(linked[0].document, kyoto);
    /// assert_eq!(linked[0].direction, LinkDirection::From);
    /// ```
    pub fn linked_pages(&self, document: DocumentId) -> Vec<LinkedPage> {
        let mut linked: Vec<LinkedPage> = self
            .index
            .values()
            .filter(|info| !info.connections.is_empty())
            .flat_map(|info| {
                info.connections.iter().filter_map(|connection| {
                    let (other, direction) = if connection.from == document {
                        (connection.to, LinkDirection::To)
                    } else if connection.to == document {
                        (connection.from, LinkDirection::From)
                    } else {
                        return None;
                    };
                    Some(LinkedPage {
                        document: other,
                        whiteboard: info.id,
                        connector: connection.connector,
                        direction: if connection.goes_both_ways {
                            LinkDirection::Both
                        } else {
                            direction
                        },
                        label: connection.label.clone(),
                    })
                })
            })
            .filter(|linked| {
                !self.is_in_trash(linked.whiteboard) && !self.is_in_trash(linked.document)
            })
            .collect();
        linked.sort_by_cached_key(|linked| {
            let title = |document| self.info(document).map(|info| info.title.to_lowercase());
            (
                title(linked.document),
                title(linked.whiteboard),
                linked.connector,
            )
        });
        linked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{BlockKind, TextStyle};
    use crate::caret::Caret;
    use crate::database::{OptionColor, PropertyType};
    use crate::whiteboard::{Connector, ConnectorEnd, ConnectorRoute, Shape, ShapeForm};
    use crate::workspace::{EditKind, PageCaret, ViewsOwner};

    fn caret_in(page: DocumentId) -> PageCaret {
        PageCaret {
            page,
            caret: Caret::new(0, 0),
        }
    }

    /// A board "Trip" with the pages "Kyoto" and "Osaka" side by side, and
    /// an arrow from the first to the second, labelled "then".
    fn trip() -> (Workspace, DocumentId, [DocumentId; 2], ElementId) {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Trip");
        let cities = ["Kyoto", "Osaka"].map(|title| {
            let place = workspace.whiteboard(board).unwrap().free_position();
            workspace
                .create_on_whiteboard(board, DocumentKind::Page, title, place)
                .unwrap()
        });
        let arrow = workspace
            .edit_whiteboard(board, |board| {
                let held = |index: usize| ConnectorEnd::Attached {
                    element: board.elements[index].id,
                    side: None,
                };
                let mut arrow = Connector::new(held(0), held(1), ConnectorRoute::Elbow, true);
                arrow.label = "then".to_string();
                board.add_element(WhiteboardElement::new(
                    ElementKind::Connector(arrow),
                    CanvasRect::default(),
                ))
            })
            .unwrap();
        (workspace, board, cities, arrow)
    }

    fn card_of(workspace: &Workspace, board: DocumentId, document: DocumentId) -> ElementId {
        let board = workspace.whiteboard(board).unwrap();
        board.elements[board.card_of(document).unwrap()].id
    }

    #[test]
    fn two_pages_joined_by_an_arrow_know_each_other() {
        let (mut workspace, board, [kyoto, osaka], arrow) = trip();
        let from_kyoto = LinkedPage {
            document: osaka,
            whiteboard: board,
            connector: arrow,
            direction: LinkDirection::To,
            label: "then".to_string(),
        };
        assert_eq!(workspace.linked_pages(kyoto), [from_kyoto]);
        assert_eq!(
            workspace.linked_pages(osaka)[0].direction,
            LinkDirection::From
        );
        // Neither the Bin nor a removed arrow links anything.
        workspace.move_to_trash(board);
        assert!(workspace.linked_pages(kyoto).is_empty());
        workspace.restore(board);
        assert_eq!(workspace.linked_pages(kyoto).len(), 1);
        workspace.remove_from_whiteboard(board, &[arrow]);
        assert!(workspace.linked_pages(kyoto).is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_card_reordered_in_the_sidebar_keeps_its_arrow() {
        let (mut workspace, board, [kyoto, osaka], _) = trip();
        assert!(workspace.move_page(kyoto, PagePlace::After(osaka)));
        assert_eq!(workspace.info(board).unwrap().children, [osaka, kyoto]);
        assert_eq!(workspace.linked_pages(kyoto).len(), 1);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn removing_cards_sends_their_pages_to_the_bin_and_undo_brings_everything_back() {
        let (mut workspace, board, [kyoto, osaka], arrow) = trip();
        let before = workspace.whiteboard(board).unwrap().clone();
        workspace.start_undo_step(caret_in(board), EditKind::Other);
        let cards = [kyoto, osaka].map(|city| card_of(&workspace, board, city));
        assert!(workspace.remove_from_whiteboard(board, &cards));
        assert!(workspace.is_in_trash(kyoto) && workspace.is_in_trash(osaka));
        let emptied = workspace.whiteboard(board).unwrap();
        assert!(emptied.element(arrow).is_none(), "it joined nothing left");
        assert_eq!(workspace.validate(), Ok(()));

        workspace.undo(caret_in(board));
        assert_eq!(workspace.whiteboard(board), Some(&before));
        assert!(!workspace.is_in_trash(kyoto));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn an_arrow_without_a_label_goes_with_a_card_however_it_leaves_the_board() {
        let unlabel = |workspace: &mut Workspace, board, arrow| {
            workspace.edit_whiteboard(board, |board| {
                board.change_element(arrow, |arrow| arrow.set_text(""));
            });
        };
        type Leaving = fn(&mut Workspace, DocumentId, DocumentId, ElementId);
        let leavings: [Leaving; 3] = [
            |workspace, board, _, card| {
                workspace.remove_from_whiteboard(board, &[card]);
            },
            |workspace, _, kyoto, _| {
                workspace.move_to_trash(kyoto);
            },
            |workspace, board, kyoto, _| {
                workspace.move_page(kyoto, PagePlace::Before(board));
            },
        ];
        for leave in leavings {
            for labelled in [false, true] {
                let (mut workspace, board, [kyoto, _], arrow) = trip();
                if !labelled {
                    unlabel(&mut workspace, board, arrow);
                }
                let before = workspace.whiteboard(board).unwrap().clone();
                let card = card_of(&workspace, board, kyoto);
                workspace.start_undo_step(caret_in(board), EditKind::Other);
                leave(&mut workspace, board, kyoto, card);
                let left = workspace.whiteboard(board).unwrap();
                assert!(left.card_of(kyoto).is_none());
                assert_eq!(left.element(arrow).is_some(), labelled);
                assert_eq!(workspace.validate(), Ok(()));

                // One undo brings back the card and its arrow.
                workspace.undo(caret_in(board));
                assert_eq!(workspace.whiteboard(board), Some(&before));
                assert_eq!(workspace.linked_pages(kyoto).len(), 1);
                assert_eq!(workspace.validate(), Ok(()));
            }
        }
    }

    #[test]
    fn a_link_leaves_its_document_where_it_is_and_goes_with_it() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Trip");
        let notes = workspace.create_page("Notes");
        let here = CanvasPoint::default();
        let link = workspace
            .place_link_on_whiteboard(board, notes, here)
            .unwrap();
        assert_eq!(workspace.place_link_on_whiteboard(board, board, here), None);
        assert_eq!(workspace.backlinks(notes), [board]);
        assert_eq!(workspace.info(notes).unwrap().parent, None);

        workspace.start_undo_step(caret_in(board), EditKind::Other);
        workspace.remove_from_whiteboard(board, &[link]);
        assert!(!workspace.is_in_trash(notes));
        workspace.undo(caret_in(board));

        // Deleted for good, the document takes its links with it.
        workspace.delete_page(notes);
        assert!(workspace.whiteboard(board).unwrap().elements.is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn duplicated_cards_open_copies_and_keep_their_arrow() {
        let (mut workspace, board, [kyoto, osaka], arrow) = trip();
        let mut ids = [kyoto, osaka]
            .map(|city| card_of(&workspace, board, city))
            .to_vec();
        ids.push(arrow);
        let clip = workspace.whiteboard(board).unwrap().copy(&ids);
        let offset = CanvasOffset::new(0.0, 120.0);
        let pasted = workspace.paste_on_whiteboard(board, &clip, offset);
        assert_eq!(pasted.len(), 3);
        let children = workspace.info(board).unwrap().children.clone();
        assert_eq!(children.len(), 4);
        assert_eq!(workspace.info(children[2]).unwrap().title, "Kyoto (copy)");
        let copy = workspace.whiteboard(board).unwrap();
        let place = |document| copy.elements[copy.card_of(document).unwrap()].frame.origin;
        assert_eq!(place(children[2]), place(kyoto).moved_by(offset));
        let linked = workspace.linked_pages(children[2]);
        assert_eq!(linked[0].document, children[3]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_cut_card_pasted_on_another_board_brings_its_page_there() {
        let (mut workspace, board, [kyoto, _], _) = trip();
        let other = workspace.create_whiteboard("Other");
        let card = card_of(&workspace, board, kyoto);
        let clip = workspace.whiteboard(board).unwrap().copy(&[card]);
        workspace.remove_from_whiteboard(board, &[card]);
        let pasted = workspace.paste_on_whiteboard(other, &clip, CanvasOffset::default());
        assert_eq!(pasted.len(), 1);
        assert_eq!(workspace.info(other).unwrap().children, [kyoto]);
        assert!(!workspace.is_in_trash(kyoto));
        assert_eq!(workspace.info(kyoto).unwrap().title, "Kyoto");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_clip_of_another_workspace_pastes_all_but_its_documents() {
        let (workspace, board, [kyoto, _], _) = trip();
        let mut source = workspace.whiteboard(board).unwrap().clone();
        let square = source.add_element(WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::Pill)),
            CanvasRect::new(CanvasPoint::default(), DOCUMENT_CARD_SIZE),
        ));
        let clip = source.copy(&[card_of(&workspace, board, kyoto), square]);

        let mut elsewhere = Workspace::new();
        let board = elsewhere.create_whiteboard("Elsewhere");
        let pasted = elsewhere.paste_on_whiteboard(board, &clip, CanvasOffset::default());
        assert_eq!(pasted.len(), 1);
        assert_eq!(elsewhere.validate(), Ok(()));
    }

    #[test]
    fn a_database_shown_on_a_board_has_views_of_its_own() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Plan");
        let books = workspace.create_database("Books");
        workspace
            .add_property(books, "Author", PropertyType::Text)
            .unwrap();
        let link = workspace
            .place_link_on_whiteboard(board, books, CanvasPoint::default())
            .unwrap();
        assert!(workspace.show_on_whiteboard(board, link, DocumentDisplay::Content));
        let owner = ViewsOwner::Element {
            whiteboard: board,
            element: link,
            database: books,
        };
        let view = workspace.views(owner).unwrap()[0].id;
        workspace
            .edit_views(owner, |views| views.rename_view(view, "On the board"))
            .unwrap();
        assert_eq!(workspace.views(owner).unwrap()[0].name, "On the board");
        let own = workspace.views(ViewsOwner::Database(books)).unwrap();
        assert_ne!(own[0].name, "On the board");

        // Back to a card and to its content again: the views are kept.
        workspace.show_on_whiteboard(board, link, DocumentDisplay::Card);
        workspace.show_on_whiteboard(board, link, DocumentDisplay::Content);
        assert_eq!(workspace.views(owner).unwrap()[0].id, view);
        assert!(workspace.push_view_to_data_source(owner, view).is_ok());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_whiteboard_is_never_shown_by_its_content() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Plan");
        let other = workspace.create_whiteboard("Other");
        let link = workspace
            .place_link_on_whiteboard(board, other, CanvasPoint::default())
            .unwrap();
        assert!(!workspace.show_on_whiteboard(board, link, DocumentDisplay::Content));
    }

    #[test]
    fn a_boards_scenes_are_named_without_loading_it() {
        let (mut workspace, board, ..) = trip();
        let scene = workspace
            .edit_whiteboard(board, |board| {
                let card = board.elements[0].id;
                board.create_scene(&[card])
            })
            .flatten()
            .unwrap();
        workspace.edit_whiteboard(board, |board| board.rename_scene(scene, "Arrival"));
        let scenes = &workspace.info(board).unwrap().scenes;
        assert_eq!((scenes[0].id, scenes[0].name.as_str()), (scene, "Arrival"));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_copied_with_its_board_leads_to_the_scene_of_the_copy() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let board = workspace.create_whiteboard("Map");
        assert!(workspace.move_page(board, PagePlace::Inside(trip)));
        workspace
            .create_on_whiteboard(board, DocumentKind::Page, "Kyoto", CanvasPoint::default())
            .unwrap();
        let scene = workspace
            .edit_whiteboard(board, |board| {
                let card = board.elements[0].id;
                board.create_scene(&[card])
            })
            .flatten()
            .unwrap();
        workspace.edit_page(trip, |page| {
            page.insert_block_after(0, BlockKind::Paragraph);
            page.insert_scene(Caret::new(1, 0), board, scene)
        });
        let copy = workspace.copy_page(trip, PagePlace::After(trip)).unwrap();
        let copied_board = workspace.info(copy).unwrap().children[0];
        assert_ne!(copied_board, board);
        let style = workspace.page(copy).unwrap().blocks[1].marks[0]
            .style
            .clone();
        let TextStyle::Scene { whiteboard, scene } = style else {
            panic!("the scene is copied");
        };
        assert_eq!(whiteboard, copied_board);
        let scenes = &workspace.info(copied_board).unwrap().scenes;
        assert_eq!(scenes[0].id, scene);
    }

    #[test]
    fn a_copied_board_shares_no_id_with_the_original() {
        let (mut workspace, board, ..) = trip();
        workspace.edit_whiteboard(board, |board| {
            let ids: Vec<_> = board.elements.iter().map(|element| element.id).collect();
            board.set_color(&ids, OptionColor::Red);
            board.create_scene(&ids);
        });
        let copy = workspace.copy_page(board, PagePlace::After(board)).unwrap();
        let ids = |id| -> Vec<ElementId> {
            let board: &crate::Whiteboard = workspace.whiteboard(id).unwrap();
            board.elements.iter().map(|element| element.id).collect()
        };
        assert!(ids(copy).iter().all(|id| !ids(board).contains(id)));
        let copied = workspace.whiteboard(copy).unwrap();
        assert_eq!(copied.scenes[0].elements, ids(copy));
        assert_eq!(copied.document_connections().len(), 1);
        assert_eq!(workspace.validate(), Ok(()));
    }
}
