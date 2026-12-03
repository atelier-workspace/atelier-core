//! Whiteboards: an infinite canvas holding cards (ADR 0025).
//!
//! A whiteboard is a document of its own, next to pages and databases: it
//! has a title, an icon and a place in the workspace's tree. Its children
//! are the sub-pages, sub-databases and sub-whiteboards placed on it as
//! cards, the way a page's children are its page blocks.
//!
//! This first version only holds cards for sub-documents. Text cards,
//! links to any document and strokes drawn with a stylus come later; the
//! strokes will be saved in tiles, apart from the cards.

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::DocumentId;
use crate::page::PageIcon;

/// How far apart, in canvas units, cards are placed when no place on the
/// canvas was chosen (a document moved onto the board from the sidebar,
/// or restored from the Bin): each new card goes this far to the right of
/// the frontmost one.
pub const CARD_SPACING: f32 = 280.0;

/// Size, in canvas units, of the patches a whiteboard is cut into to find
/// its centre (see [`Whiteboard::centre`]): four of them, two by two, make
/// about a window at 100 %.
pub const CENTRE_PATCH_SIZE: CanvasOffset = CanvasOffset { x: 600.0, y: 400.0 };

/// A point on a whiteboard's canvas, in canvas units: the board's own
/// coordinates, whatever the zoom. `x` grows to the right, `y` downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasPoint {
    /// Distance from the canvas's origin, to the right.
    pub x: f32,
    /// Distance from the canvas's origin, downwards.
    pub y: f32,
}

impl CanvasPoint {
    /// The point at `x`, `y`.
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Whether both coordinates are ordinary numbers (neither infinite nor
    /// "not a number"): a card can only be drawn at such a point.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    /// This point moved by `offset`: where a card goes when the selected
    /// cards are dragged together.
    ///
    /// ```
    /// use atelier_core::{CanvasOffset, CanvasPoint};
    ///
    /// let corner = CanvasPoint::new(10.0, 20.0);
    /// assert_eq!(
    ///     corner.moved_by(CanvasOffset::new(5.0, -20.0)),
    ///     CanvasPoint::new(15.0, 0.0)
    /// );
    /// ```
    pub fn moved_by(self, offset: CanvasOffset) -> Self {
        Self::new(self.x + offset.x, self.y + offset.y)
    }
}

/// A distance on a whiteboard's canvas, in canvas units: how far cards move
/// when they are dragged. Apart from [`CanvasPoint`], since a distance is
/// not a place: it can't be drawn, only added to a place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CanvasOffset {
    /// Distance to the right (to the left when negative).
    pub x: f32,
    /// Distance downwards (upwards when negative).
    pub y: f32,
}

impl CanvasOffset {
    /// The distance of `x` to the right and `y` downwards.
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Whether both distances are ordinary numbers (neither infinite nor
    /// "not a number").
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// What a card on a whiteboard shows.
///
/// Saved by its variant number: a new kind of card goes **last** (see the
/// `storage::format` module).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WhiteboardCardKind {
    /// A sub-page, sub-database or sub-whiteboard: a card that opens it
    /// when clicked. This card is what makes the document a child of the
    /// whiteboard.
    Document {
        /// The document the card opens.
        document: DocumentId,
    },
}

/// One thing placed on a whiteboard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WhiteboardCard {
    /// Where the card's top-left corner is, on the canvas.
    pub position: CanvasPoint,
    /// What the card shows.
    pub kind: WhiteboardCardKind,
}

impl WhiteboardCard {
    /// The document this card opens, if it opens one.
    pub fn document(&self) -> Option<DocumentId> {
        match self.kind {
            WhiteboardCardKind::Document { document } => Some(document),
        }
    }
}

/// A whiteboard: a title, and cards placed on an infinite canvas.
///
/// # Invariants
///
/// Checked by [`Whiteboard::validate`]:
///
/// - the title holds no line break;
/// - a document has at most one card on the board (it has one place in
///   the tree), and the board has no card of its own;
/// - every card is at a finite position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Whiteboard {
    /// Stable identifier of this whiteboard in its workspace.
    pub id: DocumentId,
    /// The document that contains this whiteboard, `None` at the top level.
    pub parent: Option<DocumentId>,
    /// Its title, as typed (may be empty: the apps show "Untitled").
    pub title: String,
    /// Icon shown before the title, in the sidebar and on cards.
    pub icon: Option<PageIcon>,
    /// When it was moved to the Bin (seconds since 1970, UTC), `None` if
    /// it isn't there (ADR 0011).
    pub trashed_at: Option<u64>,
    /// The cards on the canvas, back to front: a card drawn later covers
    /// the ones before it.
    pub cards: Vec<WhiteboardCard>,
}

impl Whiteboard {
    /// Creates an empty top-level whiteboard with a fresh id.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            id: DocumentId::new(),
            parent: None,
            title: title.into(),
            icon: None,
            trashed_at: None,
            cards: Vec::new(),
        }
    }

    /// The documents placed on the board, back to front: the whiteboard's
    /// children in the workspace's tree.
    pub fn sub_documents(&self) -> Vec<DocumentId> {
        self.cards
            .iter()
            .filter_map(WhiteboardCard::document)
            .collect()
    }

    /// The index of the card opening `document`, `None` if the board has
    /// none.
    pub fn card_of(&self, document: DocumentId) -> Option<usize> {
        self.cards
            .iter()
            .position(|card| card.document() == Some(document))
    }

    /// Places a card for `document` at `position`, in front of the other
    /// cards, and returns its index. A document already on the board keeps
    /// its card, which moves there and comes to the front.
    pub fn place_document_card(&mut self, document: DocumentId, position: CanvasPoint) -> usize {
        if let Some(index) = self.card_of(document) {
            self.cards.remove(index);
        }
        self.cards.push(WhiteboardCard {
            position,
            kind: WhiteboardCardKind::Document { document },
        });
        self.cards.len() - 1
    }

    /// Where a card goes when no place was chosen: to the right of the
    /// frontmost card, or at the canvas's origin on an empty board.
    pub fn free_position(&self) -> CanvasPoint {
        match self.cards.last() {
            Some(front_card) => {
                CanvasPoint::new(front_card.position.x + CARD_SPACING, front_card.position.y)
            }
            None => CanvasPoint::default(),
        }
    }

    /// The board's centre: the middle of the part of the canvas holding the
    /// most cards, where the apps bring the view back so nobody gets lost.
    /// Cards are `card_size` (it depends on how the app draws them); their
    /// middles count.
    ///
    /// The canvas is cut into patches of [`CENTRE_PATCH_SIZE`]; the square
    /// of two by two patches holding the most cards wins (on a tie, the one
    /// found first, going through the cards back to front), and its centre
    /// is the average of the middles of its cards. A few cards far away
    /// don't pull it into the void, unlike an average of every card. An
    /// empty board's centre is the canvas's origin. Each card is looked at
    /// a few times only, so a busy board costs little.
    pub fn centre(&self, card_size: CanvasOffset) -> CanvasPoint {
        let middles: Vec<CanvasPoint> = self
            .cards
            .iter()
            .map(|card| {
                card.position
                    .moved_by(CanvasOffset::new(card_size.x / 2.0, card_size.y / 2.0))
            })
            .filter(|middle| middle.is_finite())
            .collect();
        let patch_of = |middle: CanvasPoint| {
            (
                (middle.x / CENTRE_PATCH_SIZE.x).floor() as i64,
                (middle.y / CENTRE_PATCH_SIZE.y).floor() as i64,
            )
        };
        let mut cards_per_patch: HashMap<(i64, i64), usize> = HashMap::new();
        for middle in &middles {
            *cards_per_patch.entry(patch_of(*middle)).or_insert(0) += 1;
        }
        let cards_in_square = |(left, top): (i64, i64)| -> usize {
            [(0, 0), (1, 0), (0, 1), (1, 1)]
                .iter()
                .map(|(right, down)| cards_per_patch.get(&(left + right, top + down)))
                .map(|count| count.copied().unwrap_or(0))
                .sum()
        };
        // The squares worth trying are the four that hold each card.
        let mut busiest: Option<((i64, i64), usize)> = None;
        for middle in &middles {
            let (column, row) = patch_of(*middle);
            for square in [
                (column - 1, row - 1),
                (column, row - 1),
                (column - 1, row),
                (column, row),
            ] {
                let count = cards_in_square(square);
                if busiest.is_none_or(|(_, best_count)| count > best_count) {
                    busiest = Some((square, count));
                }
            }
        }
        let Some(((left, top), _)) = busiest else {
            return CanvasPoint::default();
        };
        let in_square: Vec<&CanvasPoint> = middles
            .iter()
            .filter(|middle| {
                let (column, row) = patch_of(**middle);
                (left..=left + 1).contains(&column) && (top..=top + 1).contains(&row)
            })
            .collect();
        let count = in_square.len() as f32;
        CanvasPoint::new(
            in_square.iter().map(|middle| middle.x).sum::<f32>() / count,
            in_square.iter().map(|middle| middle.y).sum::<f32>() / count,
        )
    }

    /// Puts a card for `document` next to the card of `neighbor` in the
    /// order of the cards (the id, and whether it goes after it, in front
    /// of it), or in front of every card without a neighbor (or with a
    /// neighbor that isn't on the board). A document already on the board
    /// keeps a single card. Its place on the canvas is `position`.
    pub fn insert_document_card(
        &mut self,
        document: DocumentId,
        position: CanvasPoint,
        neighbor: Option<(DocumentId, bool)>,
    ) {
        self.remove_document_card(document);
        let index = neighbor
            .and_then(|(neighbor_document, goes_after)| {
                let neighbor_index = self.card_of(neighbor_document)?;
                Some(if goes_after {
                    neighbor_index + 1
                } else {
                    neighbor_index
                })
            })
            .unwrap_or(self.cards.len());
        self.cards.insert(
            index,
            WhiteboardCard {
                position,
                kind: WhiteboardCardKind::Document { document },
            },
        );
    }

    /// Removes the card opening `document`, and returns the index it had,
    /// `None` if the board had none.
    pub fn remove_document_card(&mut self, document: DocumentId) -> Option<usize> {
        let index = self.card_of(document)?;
        self.cards.remove(index);
        Some(index)
    }

    /// Checks every rule of a whiteboard (see [`Whiteboard`]) and returns
    /// the first one broken, if any.
    pub fn validate(&self) -> Result<(), WhiteboardError> {
        if self.title.contains(['\n', '\r']) {
            return Err(WhiteboardError::LineBreakInTitle);
        }
        let mut documents_seen = Vec::with_capacity(self.cards.len());
        for (index, card) in self.cards.iter().enumerate() {
            if !card.position.is_finite() {
                return Err(WhiteboardError::CardOutOfTheCanvas(index));
            }
            if let Some(document) = card.document() {
                if document == self.id {
                    return Err(WhiteboardError::CardOfItself(index));
                }
                if documents_seen.contains(&document) {
                    return Err(WhiteboardError::DocumentPlacedTwice(document));
                }
                documents_seen.push(document);
            }
        }
        Ok(())
    }
}

/// A broken whiteboard rule, reported by [`Whiteboard::validate`]. Outside
/// the tests, it means damaged data or a bug in an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteboardError {
    /// The title holds a line break.
    LineBreakInTitle,
    /// Two cards open the same document.
    DocumentPlacedTwice(DocumentId),
    /// The card at this index opens the whiteboard itself.
    CardOfItself(usize),
    /// The card at this index is at an infinite or undefined position.
    CardOutOfTheCanvas(usize),
}

impl fmt::Display for WhiteboardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WhiteboardError::LineBreakInTitle => {
                write!(formatter, "the title holds a line break")
            }
            WhiteboardError::DocumentPlacedTwice(document) => write!(
                formatter,
                "document {} has two cards on the board",
                document.0
            ),
            WhiteboardError::CardOfItself(index) => {
                write!(formatter, "card {index} opens the whiteboard itself")
            }
            WhiteboardError::CardOutOfTheCanvas(index) => {
                write!(formatter, "card {index} is at no position on the canvas")
            }
        }
    }
}

impl std::error::Error for WhiteboardError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_whiteboard_is_empty_and_valid() {
        let board = Whiteboard::new("Trip ideas");
        assert_eq!(board.title, "Trip ideas");
        assert!(board.cards.is_empty());
        assert!(board.sub_documents().is_empty());
        assert_eq!(board.validate(), Ok(()));
    }

    /// A board with a card for a new document at each of `positions`.
    fn board_with_cards_at(positions: &[(f32, f32)]) -> Whiteboard {
        let mut board = Whiteboard::new("Moodboard");
        for (x, y) in positions {
            board.place_document_card(DocumentId::new(), CanvasPoint::new(*x, *y));
        }
        board
    }

    const CARD: CanvasOffset = CanvasOffset { x: 240.0, y: 56.0 };

    #[test]
    fn an_empty_board_is_centred_on_the_origin() {
        assert_eq!(
            Whiteboard::new("Empty").centre(CARD),
            CanvasPoint::default()
        );
    }

    #[test]
    fn a_single_card_is_the_centre() {
        let board = board_with_cards_at(&[(1000.0, -500.0)]);
        assert_eq!(board.centre(CARD), CanvasPoint::new(1120.0, -472.0));
    }

    #[test]
    fn a_group_of_cards_is_centred_on_its_middle() {
        let board = board_with_cards_at(&[(0.0, 0.0), (300.0, 0.0), (0.0, 100.0), (300.0, 100.0)]);
        assert_eq!(board.centre(CARD), CanvasPoint::new(270.0, 78.0));
    }

    #[test]
    fn a_far_away_card_does_not_pull_the_centre_into_the_void() {
        let board = board_with_cards_at(&[
            (0.0, 0.0),
            (300.0, 0.0),
            (0.0, 100.0),
            (300.0, 100.0),
            (50_000.0, 30_000.0),
        ]);
        assert_eq!(board.centre(CARD), CanvasPoint::new(270.0, 78.0));
    }

    #[test]
    fn the_busier_of_two_groups_holds_the_centre() {
        let board = board_with_cards_at(&[
            // Two cards on the left...
            (-5000.0, 0.0),
            (-4700.0, 0.0),
            // ...three on the right.
            (5000.0, 0.0),
            (5300.0, 0.0),
            (5000.0, 100.0),
        ]);
        let centre = board.centre(CARD);
        assert!(centre.x > 5000.0, "{centre:?}");
    }

    #[test]
    fn a_group_split_across_patches_still_counts_as_one() {
        // Cards on both sides of a patch's edge, on negative coordinates.
        let board = board_with_cards_at(&[(-150.0, -30.0), (40.0, -30.0), (-150.0, 30.0)]);
        let centre = board.centre(CARD);
        // Middles at (-30, -2), (160, -2) and (-30, 58).
        assert!((centre.x - 100.0 / 3.0).abs() < 0.01, "{centre:?}");
        assert!((centre.y - 18.0).abs() < 0.01, "{centre:?}");
    }

    #[test]
    fn placed_documents_are_the_sub_documents_back_to_front() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        let budget = DocumentId::new();
        board.place_document_card(kyoto, CanvasPoint::new(0.0, 0.0));
        board.place_document_card(budget, CanvasPoint::new(300.0, 40.0));
        assert_eq!(board.sub_documents(), [kyoto, budget]);
        assert_eq!(board.card_of(budget), Some(1));
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn placing_a_document_again_moves_its_card_to_the_front() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        let budget = DocumentId::new();
        board.place_document_card(kyoto, CanvasPoint::new(0.0, 0.0));
        board.place_document_card(budget, CanvasPoint::new(300.0, 40.0));

        let index = board.place_document_card(kyoto, CanvasPoint::new(-50.0, 120.0));

        assert_eq!(index, 1);
        assert_eq!(board.sub_documents(), [budget, kyoto]);
        assert_eq!(board.cards[1].position, CanvasPoint::new(-50.0, 120.0));
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn removing_a_card_gives_its_index() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        board.place_document_card(kyoto, CanvasPoint::default());
        assert_eq!(board.remove_document_card(kyoto), Some(0));
        assert_eq!(board.remove_document_card(kyoto), None);
        assert!(board.cards.is_empty());
    }

    #[test]
    fn a_free_position_is_right_of_the_front_card() {
        let mut board = Whiteboard::new("Trip ideas");
        assert_eq!(board.free_position(), CanvasPoint::default());
        board.place_document_card(DocumentId::new(), CanvasPoint::new(10.0, 20.0));
        assert_eq!(
            board.free_position(),
            CanvasPoint::new(10.0 + CARD_SPACING, 20.0)
        );
    }

    #[test]
    fn a_card_is_inserted_before_or_after_its_neighbor() {
        let mut board = Whiteboard::new("Trip ideas");
        let [kyoto, osaka, nara] = [DocumentId::new(), DocumentId::new(), DocumentId::new()];
        board.place_document_card(kyoto, CanvasPoint::default());
        board.place_document_card(osaka, CanvasPoint::default());

        board.insert_document_card(nara, CanvasPoint::default(), Some((osaka, false)));
        assert_eq!(board.sub_documents(), [kyoto, nara, osaka]);

        board.insert_document_card(nara, CanvasPoint::default(), Some((osaka, true)));
        assert_eq!(board.sub_documents(), [kyoto, osaka, nara]);

        board.insert_document_card(kyoto, CanvasPoint::default(), None);
        assert_eq!(board.sub_documents(), [osaka, nara, kyoto]);
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn validate_refuses_a_document_placed_twice() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        let card = WhiteboardCard {
            position: CanvasPoint::default(),
            kind: WhiteboardCardKind::Document { document: kyoto },
        };
        board.cards = vec![card.clone(), card];
        assert_eq!(
            board.validate(),
            Err(WhiteboardError::DocumentPlacedTwice(kyoto))
        );
    }

    #[test]
    fn validate_refuses_a_card_of_the_board_itself() {
        let mut board = Whiteboard::new("Trip ideas");
        board.cards.push(WhiteboardCard {
            position: CanvasPoint::default(),
            kind: WhiteboardCardKind::Document { document: board.id },
        });
        assert_eq!(board.validate(), Err(WhiteboardError::CardOfItself(0)));
    }

    #[test]
    fn validate_refuses_a_card_at_no_position() {
        let mut board = Whiteboard::new("Trip ideas");
        board.place_document_card(DocumentId::new(), CanvasPoint::new(f32::NAN, 0.0));
        assert_eq!(
            board.validate(),
            Err(WhiteboardError::CardOutOfTheCanvas(0))
        );
    }

    #[test]
    fn validate_refuses_a_line_break_in_the_title() {
        let board = Whiteboard::new("Trip\nideas");
        assert_eq!(board.validate(), Err(WhiteboardError::LineBreakInTitle));
    }
}
