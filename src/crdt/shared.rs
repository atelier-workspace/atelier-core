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

    /// Which changes the document holds, to tell another device.
    pub(super) fn copy_version(&self) -> CopyVersion {
        self.document.commit();
        CopyVersion(self.document.oplog_vv())
    }

    /// Where the document is: what [`SyncDocument::changes_since`] starts
    /// from.
    pub(super) fn version(&self) -> VersionVector {
        self.document.oplog_vv()
    }

    /// The changes this document holds and `known` doesn't: what another
    /// device that is at `known` lacks. `None` if it lacks nothing.
    pub(super) fn changes_after(&self, known: &CopyVersion) -> Result<Option<Vec<u8>>, CrdtError> {
        self.document.commit();
        if known.0.includes_vv(&self.document.oplog_vv()) {
            return Ok(None);
        }
        self.document
            .export(ExportMode::updates(&known.0))
            .map(Some)
            .map_err(loro_error)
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

/// Which changes a device holds of one document: for each device that
/// wrote it, how many of its changes. Another device sends what is past it
/// ([`SyncDocument::changes_after`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CopyVersion(VersionVector);

impl CopyVersion {
    /// The version of a saved copy, read from its saved bytes (its
    /// snapshot, then its rows of changes) without opening it: much
    /// quicker than rebuilding the document.
    pub(crate) fn of_saved<'a>(
        saved: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, CrdtError> {
        let mut version = VersionVector::new();
        for bytes in saved {
            let meta = LoroDoc::decode_import_blob_meta(bytes, false).map_err(loro_error)?;
            version.merge(&meta.partial_end_vv);
        }
        Ok(CopyVersion(version))
    }

    /// The version as bytes, to send to another device.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        self.0.encode()
    }

    /// The version sent by another device; fails on bytes that aren't one.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, CrdtError> {
        VersionVector::decode(bytes)
            .map(CopyVersion)
            .map_err(loro_error)
    }

    /// Whether this version holds every change `other` holds.
    pub(crate) fn includes(&self, other: &CopyVersion) -> bool {
        self.0.includes_vv(&other.0)
    }
}

/// A document's Loro copy seen only as changes, whatever kind of document
/// it holds: what is sent to, and merged from, another device. Merging
/// writes nothing of this device's, so its peer id doesn't matter.
pub(crate) struct RawCopy(SyncDocument);

impl RawCopy {
    /// A copy with no changes: a document this device doesn't have yet.
    pub(crate) fn empty() -> Result<Self, CrdtError> {
        // Never writes: any valid peer id will do.
        SyncDocument::new(0).map(RawCopy)
    }

    /// The saved copy: its snapshot, then its rows of changes in order.
    pub(crate) fn open<'a>(
        snapshot: &[u8],
        updates: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, CrdtError> {
        let mut copy = SyncDocument::from_snapshot(snapshot, 0)?;
        for changes in updates {
            copy.merge(changes)?;
        }
        Ok(RawCopy(copy))
    }

    /// Which changes the copy holds.
    #[cfg(test)]
    pub(crate) fn version(&self) -> CopyVersion {
        self.0.copy_version()
    }

    /// The changes another device at `known` lacks, `None` if none.
    pub(crate) fn changes_after(&self, known: &CopyVersion) -> Result<Option<Vec<u8>>, CrdtError> {
        self.0.changes_after(known)
    }

    /// Merges another device's changes, and says what this copy gained.
    pub(crate) fn merge(&mut self, changes: &[u8]) -> Result<Merged, CrdtError> {
        let before = self.0.copy_version();
        let status = self.0.document.import(changes).map_err(loro_error)?;
        if status.pending.is_some() {
            return Ok(Merged::MissingEarlierChanges);
        }
        Ok(match self.0.changes_after(&before)? {
            Some(gained) => Merged::Gained(gained),
            None => Merged::Nothing,
        })
    }

    /// The whole copy, to save as its snapshot.
    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        self.0.snapshot()
    }
}

/// What merging another device's changes into a [`RawCopy`] did.
#[derive(Debug, PartialEq)]
pub(crate) enum Merged {
    /// Every change was already here.
    Nothing,
    /// The changes that were new here, to save as one row.
    Gained(Vec<u8>),
    /// Some changes build on others this copy lacks: the other device
    /// read this one's version before this one lost the document (deleted
    /// for good meanwhile). The copy must not be saved: it would lose them.
    /// Once this device's version says it lacks them, they are sent again.
    MissingEarlierChanges,
}

/// The ids of `list`, in order, each once.
///
/// Two devices may place the same id in the list at the same time (both
/// moved the same block into the same page): the merged list holds it
/// twice. The first place is kept, the same on every device; the next
/// [`write_order`] removes the other.
pub(super) fn order_of(list: &LoroMovableList) -> Vec<String> {
    let mut seen = HashSet::new();
    list_items(list)
        .into_iter()
        .filter(|key| seen.insert(key.clone()))
        .collect()
}

/// The ids of `list` as it holds them, an id placed twice included.
fn list_items(list: &LoroMovableList) -> Vec<String> {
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
    let mut current_order = list_items(list);
    if current_order == target_order {
        // The usual save: nothing added, removed or moved.
        return Ok(());
    }

    // Removed ids go, and an id placed twice keeps its first place.
    let kept: HashSet<&String> = target_order.iter().collect();
    let mut seen: HashSet<String> = HashSet::new();
    let unwanted: Vec<usize> = current_order
        .iter()
        .enumerate()
        .filter(|(_, key)| !kept.contains(key) || !seen.insert((*key).clone()))
        .map(|(index, _)| index)
        .collect();
    for index in unwanted.into_iter().rev() {
        list.delete(index, 1).map_err(loro_error)?;
        current_order.remove(index);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    #[test]
    fn an_id_two_devices_placed_at_once_is_read_once_and_written_once() {
        let mac = LoroDoc::new();
        mac.set_peer_id(1).unwrap();
        write_order(&mac.get_movable_list("order"), &keys(&["a", "b"])).unwrap();
        let tablet = LoroDoc::from_snapshot(&mac.export(ExportMode::Snapshot).unwrap()).unwrap();
        tablet.set_peer_id(2).unwrap();

        // Both put "c" in the list, in two places.
        write_order(&mac.get_movable_list("order"), &keys(&["a", "b", "c"])).unwrap();
        write_order(&tablet.get_movable_list("order"), &keys(&["a", "c", "b"])).unwrap();
        mac.import(&tablet.export(ExportMode::all_updates()).unwrap())
            .unwrap();
        let list = mac.get_movable_list("order");
        assert_eq!(list_items(&list).len(), 4, "the merged list holds it twice");

        let read = order_of(&list);
        assert_eq!(read.len(), 3);
        write_order(&list, &read).unwrap();
        assert_eq!(list_items(&list), read);
    }
}
