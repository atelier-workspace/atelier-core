//! A whiteboard as a Loro document: the order of its elements, one value
//! per element and per stroke, and its own fields (ADR 0082).
//!
//! What covers what is each element's and stroke's `layer`, inside its
//! value: the order of the elements is the one of the board's
//! sub-documents in the sidebar. Strokes have no order: they are read back
//! sorted (`Strokes::from_strokes`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use loro::LoroMap;

use crate::ids::ElementId;
use crate::whiteboard::{
    ConnectorEnd, ElementKind, Stroke, Strokes, Whiteboard, WhiteboardElement,
};

use super::shared::{
    CrdtError, SyncDocument, binary_value, decode_versioned, encode_versioned, loro_error,
    order_of, write_order, write_value,
};

/// The Loro list holding the ids of the board's elements, in order.
const ELEMENT_ORDER: &str = "elements";
/// The Loro map holding each element's value, by element id.
const ELEMENT_VALUES: &str = "element_values";
/// The Loro map holding each stroke's value, by stroke id.
const STROKE_VALUES: &str = "strokes";
/// The Loro map holding the board's own fields.
const BOARD: &str = "board";
/// The key of the board's own fields in [`BOARD`]: title, icon, place,
/// scenes… one value for now.
const BOARD_FIELDS: &str = "fields";

/// The version written in front of every element value.
const ELEMENT_VALUE_FORMAT_VERSION: u16 = 1;
/// The version written in front of every stroke value.
const STROKE_VALUE_FORMAT_VERSION: u16 = 2;
/// The stroke values of strokes format 1 (ADR 0068), still read: a copy
/// written by Atelier 0.1.0, or by a peer that hasn't upgraded, holds them.
const STROKE_VALUE_FORMAT_VERSION_1: u16 = 1;
/// The version written in front of the board's own fields.
const BOARD_FIELDS_FORMAT_VERSION: u16 = 1;

/// One device's copy of a whiteboard, as a Loro document.
///
/// Like [`PageCrdt`](super::PageCrdt): the device writes its
/// [`Whiteboard`] with [`WhiteboardCrdt::write_whiteboard`] and reads the
/// merged one with [`WhiteboardCrdt::read_whiteboard`].
pub(crate) struct WhiteboardCrdt {
    sync: SyncDocument,
}

impl WhiteboardCrdt {
    /// An empty document, written on the device `device_peer_id`.
    pub(crate) fn new(device_peer_id: u64) -> Result<Self, CrdtError> {
        Ok(WhiteboardCrdt {
            sync: SyncDocument::new(device_peer_id)?,
        })
    }

    /// The document saved by [`WhiteboardCrdt::snapshot`], opened on the
    /// device `device_peer_id`.
    pub(crate) fn from_snapshot(snapshot: &[u8], device_peer_id: u64) -> Result<Self, CrdtError> {
        Ok(WhiteboardCrdt {
            sync: SyncDocument::from_snapshot(snapshot, device_peer_id)?,
        })
    }

    /// The whole document, with its history.
    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        self.sync.snapshot()
    }

    /// Adds the changes of another device's snapshot (or update).
    pub(crate) fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        self.sync.merge(changes)
    }

    /// Writes `board` into the document, as the changes from what the
    /// document holds, and returns them (`None` if there are none).
    ///
    /// `strokes_before` are the strokes the document was last written
    /// with, when known: only the tiles that changed since are compared,
    /// so drawing one stroke on a board of thousands stays quick. `None`
    /// compares every stroke.
    ///
    /// A stroke taken out is deleted from its map: if another device
    /// changed it meanwhile, the later of the two wins.
    pub(crate) fn write_whiteboard(
        &mut self,
        board: &Whiteboard,
        strokes_before: Option<&Strokes>,
    ) -> Result<Option<Vec<u8>>, CrdtError> {
        let version_before = self.sync.version();
        let document = &self.sync.document;
        write_value(
            &document.get_map(BOARD),
            BOARD_FIELDS,
            encode_board_fields(board),
        )?;

        let target_order: Vec<String> = board
            .elements
            .iter()
            .map(|element| key_of(element.id))
            .collect();
        write_order(&document.get_movable_list(ELEMENT_ORDER), &target_order)?;
        let element_values = document.get_map(ELEMENT_VALUES);
        for (element, key) in board.elements.iter().zip(&target_order) {
            write_value(
                &element_values,
                key,
                encode_versioned(ELEMENT_VALUE_FORMAT_VERSION, element),
            )?;
        }

        write_strokes(&document.get_map(STROKE_VALUES), board, strokes_before)?;
        self.sync.changes_since(&version_before)
    }

    /// The whiteboard the document holds, after merging every change it
    /// has.
    ///
    /// A merge can leave what no single device wrote. Reading repairs it
    /// as the board does when the user takes elements out
    /// (`Whiteboard::remove`), without writing the repair:
    ///
    /// - an arrow held by an element taken out on another device is freed
    ///   at the centre of where that element last was; one that held two
    ///   elements and lost both goes;
    /// - scenes forget what is gone, and a scene left empty goes;
    /// - a document placed twice (two devices placed the same one) keeps
    ///   its first card.
    pub(crate) fn read_whiteboard(&self) -> Result<Whiteboard, CrdtError> {
        let document = &self.sync.document;
        let fields =
            binary_value(document.get_map(BOARD).get(BOARD_FIELDS)).ok_or(CrdtError::NoDocument)?;
        let mut board: Whiteboard = decode_versioned(&fields, BOARD_FIELDS_FORMAT_VERSION)?;

        let element_values = document.get_map(ELEMENT_VALUES);
        let mut documents_placed = HashSet::new();
        for key in order_of(&document.get_movable_list(ELEMENT_ORDER)) {
            let element = element_at(&element_values, &key)?
                .ok_or_else(|| CrdtError::Damaged(format!("the element {key} has no value")))?;
            if let Some(placed) = element.document()
                && !documents_placed.insert(placed)
            {
                continue;
            }
            board.elements.push(element);
        }

        let mut strokes = Vec::new();
        let loro::LoroValue::Map(stroke_values) = document.get_map(STROKE_VALUES).get_value()
        else {
            return Err(CrdtError::Damaged("the strokes are not a map".into()));
        };
        for (key, value) in stroke_values.iter() {
            let loro::LoroValue::Binary(bytes) = value else {
                return Err(CrdtError::Damaged(format!("the stroke {key} has no value")));
            };
            let stroke = decode_stroke_value(bytes)?;
            if key_of(stroke.id) != *key {
                return Err(CrdtError::Damaged(format!(
                    "the value of {key} is another stroke's"
                )));
            }
            strokes.push(stroke);
        }
        board.strokes = Strokes::from_strokes(strokes);

        free_arrows_of_missing_elements(&mut board, &element_values)?;
        let present: HashSet<ElementId> = board
            .elements
            .iter()
            .map(|element| element.id)
            .chain(board.strokes.iter().map(|stroke| stroke.id))
            .collect();
        for scene in &mut board.scenes {
            scene.elements.retain(|id| present.contains(id));
        }
        board.scenes.retain(|scene| !scene.elements.is_empty());

        board.validate().map_err(CrdtError::InvalidWhiteboard)?;
        Ok(board)
    }
}

/// Writes the strokes of `board` into `strokes_map`: those of the tiles
/// changed since `strokes_before`, or all of them, and deletes the ones
/// taken out.
fn write_strokes(
    strokes_map: &LoroMap,
    board: &Whiteboard,
    strokes_before: Option<&Strokes>,
) -> Result<(), CrdtError> {
    let (written, possibly_removed): (Vec<Arc<Stroke>>, Vec<String>) = match strokes_before {
        Some(before) => {
            let changes = board.strokes.changes_since(before);
            let changed_tiles: HashSet<_> = changes.iter().map(|(tile_id, _)| *tile_id).collect();
            let written = changes
                .iter()
                .filter_map(|(_, tile)| tile.as_ref())
                .flat_map(|tile| tile.iter().cloned())
                .collect();
            let before_ids = before
                .tiles()
                .filter(|(tile_id, _)| changed_tiles.contains(tile_id))
                .flat_map(|(_, tile)| tile.iter().map(|stroke| key_of(stroke.id)))
                .collect();
            (written, before_ids)
        }
        None => (
            board.strokes.iter().cloned().collect(),
            strokes_map.keys().map(|key| key.to_string()).collect(),
        ),
    };
    let mut kept = HashSet::new();
    for stroke in written {
        let key = key_of(stroke.id);
        write_value(
            strokes_map,
            &key,
            encode_versioned(STROKE_VALUE_FORMAT_VERSION, stroke.as_ref()),
        )?;
        kept.insert(key);
    }
    for key in possibly_removed {
        // A stroke moved to another tile is not deleted: landing in a tile
        // changes that tile, so the stroke was written above.
        if !kept.contains(&key) {
            strokes_map.delete(&key).map_err(loro_error)?;
        }
    }
    Ok(())
}

/// Frees the arrow ends held by elements that are no longer on the board,
/// at the centre of where each last was (its value stays in
/// `element_values`); an arrow that held two elements and lost both goes.
fn free_arrows_of_missing_elements(
    board: &mut Whiteboard,
    element_values: &LoroMap,
) -> Result<(), CrdtError> {
    let holders: HashSet<ElementId> = board
        .elements
        .iter()
        .filter(|element| element.connector().is_none())
        .map(|element| element.id)
        .collect();
    let mut last_places = HashMap::new();
    let mut gone = HashSet::new();
    for element in &mut board.elements {
        let ElementKind::Connector(connector) = &mut element.kind else {
            continue;
        };
        let was_held = connector.start.element().is_some() && connector.end.element().is_some();
        for end in [&mut connector.start, &mut connector.end] {
            let Some(holder) = end.element() else {
                continue;
            };
            if holders.contains(&holder) {
                continue;
            }
            let last_place = match last_places.get(&holder) {
                Some(place) => *place,
                None => {
                    let place = element_at(element_values, &key_of(holder))?
                        .map(|missing| missing.frame.centre());
                    last_places.insert(holder, place);
                    place
                }
            };
            match last_place {
                Some(place) => *end = ConnectorEnd::Free(place),
                // Never written here: nowhere to leave the end.
                None => {
                    gone.insert(element.id);
                }
            }
        }
        let holds_nothing =
            connector.start.element().is_none() && connector.end.element().is_none();
        if was_held && holds_nothing {
            gone.insert(element.id);
        }
    }
    board.elements.retain(|element| !gone.contains(&element.id));
    Ok(())
}

/// The element whose value is at `key`, `None` if there is none.
fn element_at(element_values: &LoroMap, key: &str) -> Result<Option<WhiteboardElement>, CrdtError> {
    let Some(value) = binary_value(element_values.get(key)) else {
        return Ok(None);
    };
    let element: WhiteboardElement = decode_versioned(&value, ELEMENT_VALUE_FORMAT_VERSION)?;
    if key_of(element.id) != key {
        return Err(CrdtError::Damaged(format!(
            "the value of {key} is another element's"
        )));
    }
    Ok(Some(element))
}

/// The key of an element or a stroke in the Loro document: its id, as
/// text.
fn key_of(id: ElementId) -> String {
    id.0.to_string()
}

/// The board's own fields: the board without its elements and strokes
/// (strokes are left out by its own encoding, `serde(skip)`).
fn encode_board_fields(board: &Whiteboard) -> Vec<u8> {
    let fields = Whiteboard {
        elements: Vec::new(),
        strokes: Strokes::default(),
        ..board.clone()
    };
    encode_versioned(BOARD_FIELDS_FORMAT_VERSION, &fields)
}

/// A stroke's value in a copy: today's format, or format 1, read as a
/// stroke of today (ADR 0093).
fn decode_stroke_value(bytes: &[u8]) -> Result<Stroke, CrdtError> {
    if bytes.starts_with(&STROKE_VALUE_FORMAT_VERSION_1.to_le_bytes()) {
        let old: crate::whiteboard::StrokeV1 =
            decode_versioned(bytes, STROKE_VALUE_FORMAT_VERSION_1)?;
        return Ok(Stroke::from(old));
    }
    decode_versioned(bytes, STROKE_VALUE_FORMAT_VERSION)
}

#[cfg(test)]
mod tests;
