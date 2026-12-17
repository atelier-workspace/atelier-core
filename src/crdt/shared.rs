//! What every document's Loro copy shares: its errors, the Loro document
//! itself, an ordered list of ids moved with as few moves as it can, and
//! values written with a format version.

use std::collections::{HashMap, HashSet};
use std::fmt;

use loro::{
    ExportMode, LoroDoc, LoroMap, LoroMovableList, LoroValue, ValueOrContainer, VersionVector,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::page::InvariantError;
use crate::whiteboard::WhiteboardError;

/// Why a document could not be read from, or written to, its Loro copy.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CrdtError {
    /// Loro refused the bytes or the change (damaged or foreign bytes).
    Loro(String),
    /// The copy holds no document: it was never written.
    NoDocument,
    /// A value was written by a newer (or unknown) format version.
    UnknownFormat(u16),
    /// A value can't be read, or doesn't match its key.
    Damaged(String),
    /// The merged page breaks a rule that reading can't repair.
    InvalidPage(InvariantError),
    /// The merged whiteboard breaks a rule that reading can't repair.
    InvalidWhiteboard(WhiteboardError),
}

impl fmt::Display for CrdtError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CrdtError::Loro(reason) => write!(formatter, "the sync data was refused: {reason}"),
            CrdtError::NoDocument => write!(formatter, "the sync data holds no document"),
            CrdtError::UnknownFormat(version) => {
                write!(
                    formatter,
                    "the sync data is in an unknown format ({version})"
                )
            }
            CrdtError::Damaged(reason) => write!(formatter, "the sync data is damaged: {reason}"),
            CrdtError::InvalidPage(broken_rule) => {
                write!(formatter, "the merged page breaks a rule: {broken_rule:?}")
            }
            CrdtError::InvalidWhiteboard(broken_rule) => {
                write!(
                    formatter,
                    "the merged whiteboard breaks a rule: {broken_rule}"
                )
            }
        }
    }
}

impl std::error::Error for CrdtError {}

pub(super) fn loro_error(error: impl fmt::Display) -> CrdtError {
    CrdtError::Loro(error.to_string())
}

/// One device's Loro document of an Atelier document: what the page and
/// whiteboard copies are built on.
pub(super) struct SyncDocument {
    pub(super) document: LoroDoc,
}

impl SyncDocument {
    /// An empty document, written on the device `device_peer_id`.
    ///
    /// Every device of a workspace must have its own peer id: two devices
    /// writing with the same one would have their changes mixed up (ADR
    /// 0083 keeps it in the keychain, never in the database).
    pub(super) fn new(device_peer_id: u64) -> Result<Self, CrdtError> {
        let document = LoroDoc::new();
        document.set_peer_id(device_peer_id).map_err(loro_error)?;
        Ok(SyncDocument { document })
    }

    /// The document saved by [`SyncDocument::snapshot`], opened on the
    /// device `device_peer_id`.
    pub(super) fn from_snapshot(snapshot: &[u8], device_peer_id: u64) -> Result<Self, CrdtError> {
        let document = LoroDoc::from_snapshot(snapshot).map_err(loro_error)?;
        document.set_peer_id(device_peer_id).map_err(loro_error)?;
        Ok(SyncDocument { document })
    }

    /// The whole document, with its history: what is saved, and what a
    /// device that has nothing of it receives.
    pub(super) fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        self.document.commit();
        self.document
            .export(ExportMode::Snapshot)
            .map_err(loro_error)
    }

    /// Adds the changes of another device's snapshot (or update). Merging
    /// the same changes twice changes nothing.
    pub(super) fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        self.document.import(changes).map_err(loro_error)?;
        Ok(())
    }

    /// Where the document is: what [`SyncDocument::changes_since`] starts
    /// from.
    pub(super) fn version(&self) -> VersionVector {
        self.document.oplog_vv()
    }

    /// Commits what was written, and returns the changes made since
    /// `version_before`, or `None` if nothing was.
    pub(super) fn changes_since(
        &self,
        version_before: &VersionVector,
    ) -> Result<Option<Vec<u8>>, CrdtError> {
        self.document.commit();
        if self.document.oplog_vv() == *version_before {
            return Ok(None);
        }
        self.document
            .export(ExportMode::updates(version_before))
            .map(Some)
            .map_err(loro_error)
    }
}

/// The ids of `list`, in order.
pub(super) fn order_of(list: &LoroMovableList) -> Vec<String> {
    match list.get_value() {
        LoroValue::List(keys) => keys
            .iter()
            .filter_map(|key| match key {
                LoroValue::String(key) => Some(key.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Changes the order of ids in `list` into `target_order`, with as few
/// moves as it can: an item moved by the user is one move, not a shift of
/// every item in between. Fewer moves mean fewer surprises when another
/// device moves items at the same time.
///
/// An id removed from the order keeps its value (in its own map): a
/// device that edited it meanwhile still finds it (ADR 0082).
pub(super) fn write_order(
    list: &LoroMovableList,
    target_order: &[String],
) -> Result<(), CrdtError> {
    let mut current_order = order_of(list);
    if current_order == target_order {
        // The usual save: nothing added, removed or moved.
        return Ok(());
    }

    let kept: HashSet<&String> = target_order.iter().collect();
    for index in (0..current_order.len()).rev() {
        if !kept.contains(&current_order[index]) {
            list.delete(index, 1).map_err(loro_error)?;
            current_order.remove(index);
        }
    }

    // The ids that keep their order relative to each other (the longest
    // such run) stay where they are; only the others move.
    let current_index: HashMap<&String, usize> = current_order
        .iter()
        .enumerate()
        .map(|(index, key)| (key, index))
        .collect();
    let staying = longest_kept_run(target_order, &current_index);

    // Each id that moves, or is new, goes right after the id that comes
    // before it in the target order.
    let mut previous: Option<(&String, usize)> = None;
    for key in target_order {
        if staying.contains(key) {
            let index = index_of(&current_order, key, previous.map(|(_, index)| index + 1));
            previous = Some((key, index));
            continue;
        }
        let after =
            previous.map(|(previous_key, hint)| index_of(&current_order, previous_key, Some(hint)));
        let placed_at = match current_order.iter().position(|existing| existing == key) {
            Some(from) => {
                let to = match after {
                    None => 0,
                    Some(previous_index) if from < previous_index => previous_index,
                    Some(previous_index) => previous_index + 1,
                };
                if from != to {
                    list.mov(from, to).map_err(loro_error)?;
                    let moved = current_order.remove(from);
                    current_order.insert(to, moved);
                }
                to
            }
            None => {
                let at = after.map_or(0, |previous_index| previous_index + 1);
                list.insert(at, key.as_str()).map_err(loro_error)?;
                current_order.insert(at, key.clone());
                at
            }
        };
        previous = Some((key, placed_at));
    }
    Ok(())
}

/// Where `key` is in `order`, looking first at `hint` (usually right).
fn index_of(order: &[String], key: &String, hint: Option<usize>) -> usize {
    if let Some(hint) = hint
        && order.get(hint) == Some(key)
    {
        return hint;
    }
    order
        .iter()
        .position(|existing| existing == key)
        .expect("an id placed earlier is in the order")
}

/// The ids of `target_order` already in the list whose positions there
/// increase along the target order, the longest such run: they can all
/// stay where they are.
pub(super) fn longest_kept_run<'a>(
    target_order: &'a [String],
    current_index: &HashMap<&String, usize>,
) -> HashSet<&'a String> {
    let existing: Vec<(&String, usize)> = target_order
        .iter()
        .filter_map(|key| current_index.get(key).map(|&index| (key, index)))
        .collect();
    // Longest increasing subsequence of the positions, by patience sorting:
    // `tails[length - 1]` is the run of that length ending lowest, and
    // `came_from` links each element to the one before it in its run.
    let mut tails: Vec<usize> = Vec::new();
    let mut came_from: Vec<Option<usize>> = vec![None; existing.len()];
    for (element, &(_, position)) in existing.iter().enumerate() {
        let length = tails.partition_point(|&tail| existing[tail].1 < position);
        came_from[element] = length.checked_sub(1).map(|before| tails[before]);
        if length == tails.len() {
            tails.push(element);
        } else {
            tails[length] = element;
        }
    }
    let mut staying = HashSet::new();
    let mut element = tails.last().copied();
    while let Some(index) = element {
        staying.insert(existing[index].0);
        element = came_from[index];
    }
    staying
}

/// Sets `key` of `map` to `value`, unless it already holds exactly that:
/// a value written again unchanged adds nothing to the history.
pub(super) fn write_value(map: &LoroMap, key: &str, value: Vec<u8>) -> Result<(), CrdtError> {
    if !holds_bytes(map.get(key), &value) {
        map.insert(key, value).map_err(loro_error)?;
    }
    Ok(())
}

/// Whether a Loro value holds exactly `bytes`, without copying them.
fn holds_bytes(value: Option<ValueOrContainer>, bytes: &[u8]) -> bool {
    match value {
        Some(ValueOrContainer::Value(LoroValue::Binary(held))) => held.as_slice() == bytes,
        _ => false,
    }
}

/// The bytes of a Loro value, if it holds bytes.
pub(super) fn binary_value(value: Option<ValueOrContainer>) -> Option<Vec<u8>> {
    match value {
        Some(ValueOrContainer::Value(LoroValue::Binary(bytes))) => Some(bytes.to_vec()),
        _ => None,
    }
}

/// `value` as bytes: `version` (two bytes, little-endian), then postcard.
pub(super) fn encode_versioned(version: u16, value: &impl Serialize) -> Vec<u8> {
    let mut bytes = version.to_le_bytes().to_vec();
    bytes.extend(postcard::to_allocvec(value).expect("every part of a document can be encoded"));
    bytes
}

/// The value of [`encode_versioned`]'s bytes, refused if they were written
/// with another version than `expected`.
pub(super) fn decode_versioned<T: DeserializeOwned>(
    bytes: &[u8],
    expected: u16,
) -> Result<T, CrdtError> {
    let (version, encoded) = bytes
        .split_first_chunk::<2>()
        .ok_or_else(|| CrdtError::Damaged("a value has no format version".into()))?;
    let version = u16::from_le_bytes(*version);
    if version != expected {
        return Err(CrdtError::UnknownFormat(version));
    }
    postcard::from_bytes(encoded).map_err(|error| CrdtError::Damaged(error.to_string()))
}
