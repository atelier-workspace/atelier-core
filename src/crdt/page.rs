//! A page as a Loro document: the order of its blocks, and one value per
//! block (ADR 0082).

use std::collections::{HashMap, HashSet};
use std::fmt;

use loro::{ExportMode, LoroDoc, LoroValue, ValueOrContainer};

use crate::block::{Block, BlockKind};
use crate::database::PagePropertiesValues;
use crate::page::{InvariantError, Page};

/// The Loro list holding the ids of the page's blocks, in order.
const BLOCK_ORDER: &str = "blocks";
/// The Loro map holding each block's value, by block id.
const BLOCK_VALUES: &str = "values";
/// The Loro map holding the page's own fields.
const PAGE: &str = "page";
/// The key of the page's own fields in [`PAGE`].
const PAGE_FIELDS: &str = "fields";
/// The key of the page's property values in [`PAGE`] (a row of a
/// database): one value for all of them, for now.
const PROPERTY_VALUES: &str = "properties";

/// The version written in front of every block value. Raised whenever the
/// saved shape of a block changes, like the page format.
const BLOCK_VALUE_FORMAT_VERSION: u16 = 1;
/// The version written in front of the page's own fields.
const PAGE_FIELDS_FORMAT_VERSION: u16 = 1;
/// The version written in front of the page's property values.
const PROPERTY_VALUES_FORMAT_VERSION: u16 = 1;

/// Why a page could not be read from, or written to, its Loro document.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CrdtError {
    /// Loro refused the bytes or the change (damaged or foreign bytes).
    Loro(String),
    /// The document holds no page: it was never written.
    NoPage,
    /// A value was written by a newer (or unknown) format version.
    UnknownFormat(u16),
    /// A value can't be read, or doesn't match its block.
    Damaged(String),
    /// The merged page breaks a rule that reading can't repair.
    InvalidPage(InvariantError),
}

impl fmt::Display for CrdtError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CrdtError::Loro(reason) => write!(formatter, "the sync data was refused: {reason}"),
            CrdtError::NoPage => write!(formatter, "the sync data holds no page"),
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
        }
    }
}

impl std::error::Error for CrdtError {}

fn loro_error(error: impl fmt::Display) -> CrdtError {
    CrdtError::Loro(error.to_string())
}

/// One device's copy of a page, as a Loro document.
///
/// The device writes its [`Page`] with [`PageCrdt::write_page`] and reads the
/// merged page with [`PageCrdt::read_page`]; [`PageCrdt::snapshot`] and
/// [`PageCrdt::merge`] carry changes between devices.
pub(crate) struct PageCrdt {
    document: LoroDoc,
}

impl PageCrdt {
    /// An empty document, written on the device `device_peer_id`.
    ///
    /// Every device of a workspace must have its own peer id: two devices
    /// writing with the same one would have their changes mixed up (ADR
    /// 0083 keeps it in the keychain, never in the database).
    pub(crate) fn new(device_peer_id: u64) -> Result<Self, CrdtError> {
        let document = LoroDoc::new();
        document.set_peer_id(device_peer_id).map_err(loro_error)?;
        Ok(PageCrdt { document })
    }

    /// The document saved by [`PageCrdt::snapshot`], opened on the device
    /// `device_peer_id`.
    pub(crate) fn from_snapshot(snapshot: &[u8], device_peer_id: u64) -> Result<Self, CrdtError> {
        let document = LoroDoc::from_snapshot(snapshot).map_err(loro_error)?;
        document.set_peer_id(device_peer_id).map_err(loro_error)?;
        Ok(PageCrdt { document })
    }

    /// The whole document, with its history: what is saved, and what a
    /// device that has nothing of it receives.
    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        self.document.commit();
        self.document
            .export(ExportMode::Snapshot)
            .map_err(loro_error)
    }

    /// Adds the changes of another device's snapshot (or update). Merging
    /// the same changes twice changes nothing.
    pub(crate) fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        self.document.import(changes).map_err(loro_error)?;
        Ok(())
    }

    /// Writes `page` into the document, as the changes from what the
    /// document holds: the blocks removed, added and moved, the values of
    /// the blocks that changed, and the page's own fields and property
    /// values if they changed.
    ///
    /// Returns those changes, to save or send ([`PageCrdt::merge`] adds
    /// them to another copy), or `None` when the document already held
    /// `page`: writing the same page twice adds nothing.
    pub(crate) fn write_page(&mut self, page: &Page) -> Result<Option<Vec<u8>>, CrdtError> {
        let version_before = self.document.oplog_vv();
        let page_map = self.document.get_map(PAGE);
        for (key, value) in [
            (PAGE_FIELDS, encode_page_fields(page)),
            (PROPERTY_VALUES, encode_property_values(&page.properties)),
        ] {
            if !holds_bytes(page_map.get(key), &value) {
                page_map.insert(key, value).map_err(loro_error)?;
            }
        }
        let target_order: Vec<String> = page.blocks.iter().map(key_of).collect();
        self.write_order(&target_order)?;
        let values = self.document.get_map(BLOCK_VALUES);
        for (block, key) in page.blocks.iter().zip(&target_order) {
            let value = encode_block(block);
            if !holds_bytes(values.get(key), &value) {
                values.insert(key, value).map_err(loro_error)?;
            }
        }
        self.document.commit();
        if self.document.oplog_vv() == version_before {
            return Ok(None);
        }
        self.document
            .export(ExportMode::updates(&version_before))
            .map(Some)
            .map_err(loro_error)
    }

    /// Changes the document's order of blocks into `target_order`, with as
    /// few moves as it can: a block moved by the user is one move, not a
    /// shift of every block in between. Fewer moves mean fewer surprises
    /// when another device moves blocks at the same time.
    ///
    /// A block removed from the order keeps its value: a device that edited
    /// it meanwhile still finds it (ADR 0082).
    fn write_order(&mut self, target_order: &[String]) -> Result<(), CrdtError> {
        let list = self.document.get_movable_list(BLOCK_ORDER);
        let mut current_order = self.block_order();
        if current_order == target_order {
            // The usual save: text typed, no block added, removed or moved.
            return Ok(());
        }

        let kept: HashSet<&String> = target_order.iter().collect();
        for index in (0..current_order.len()).rev() {
            if !kept.contains(&current_order[index]) {
                list.delete(index, 1).map_err(loro_error)?;
                current_order.remove(index);
            }
        }

        // The blocks that keep their order relative to each other (the
        // longest such run) stay where they are; only the others move.
        let current_index: HashMap<&String, usize> = current_order
            .iter()
            .enumerate()
            .map(|(index, key)| (key, index))
            .collect();
        let staying = longest_kept_run(target_order, &current_index);

        // Each block that moves, or is new, goes right after the block that
        // comes before it in the target order.
        let mut previous: Option<(&String, usize)> = None;
        for key in target_order {
            if staying.contains(key) {
                let index = index_of(&current_order, key, previous.map(|(_, index)| index + 1));
                previous = Some((key, index));
                continue;
            }
            let after = previous
                .map(|(previous_key, hint)| index_of(&current_order, previous_key, Some(hint)));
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

    /// The ids of the blocks, in order, as the document holds them.
    fn block_order(&self) -> Vec<String> {
        match self.document.get_movable_list(BLOCK_ORDER).get_value() {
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

    /// The page the document holds, after merging every change it has.
    ///
    /// A merge can leave what no single device wrote: a block deeper than
    /// the block above it allows (its parent was moved or deleted on
    /// another device), or the title away from the top. Reading repairs
    /// both, without writing the repair: every device computes the same
    /// one, and it is saved only if the user then edits the page (ADR
    /// 0082).
    pub(crate) fn read_page(&self) -> Result<Page, CrdtError> {
        let fields =
            binary_value(self.document.get_map(PAGE).get(PAGE_FIELDS)).ok_or(CrdtError::NoPage)?;
        let mut page = decode_page_fields(&fields)?;
        if let Some(property_values) =
            binary_value(self.document.get_map(PAGE).get(PROPERTY_VALUES))
        {
            page.properties = decode_property_values(&property_values)?;
        }
        let values = self.document.get_map(BLOCK_VALUES);
        let mut blocks = Vec::new();
        for key in self.block_order() {
            let value = binary_value(values.get(&key))
                .ok_or_else(|| CrdtError::Damaged(format!("the block {key} has no value")))?;
            let block = decode_block(&value)?;
            if key_of(&block) != key {
                return Err(CrdtError::Damaged(format!(
                    "the value of {key} is another block's"
                )));
            }
            blocks.push(block);
        }
        if let Some(title_index) = blocks
            .iter()
            .position(|block| block.kind == BlockKind::Title)
            && title_index > 0
        {
            let title = blocks.remove(title_index);
            blocks.insert(0, title);
        }
        page.blocks = blocks;
        page.normalize_depths();
        page.validate().map_err(CrdtError::InvalidPage)?;
        Ok(page)
    }
}

/// The key of a block in the Loro document: its id, as text.
fn key_of(block: &Block) -> String {
    block.id.0.to_string()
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
        .expect("a block placed earlier is in the order")
}

/// The blocks of `target_order` already in the document whose positions
/// there increase along the target order, the longest such run: they can
/// all stay where they are.
fn longest_kept_run<'a>(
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

/// Whether a Loro value holds exactly `bytes`, without copying them.
fn holds_bytes(value: Option<ValueOrContainer>, bytes: &[u8]) -> bool {
    match value {
        Some(ValueOrContainer::Value(LoroValue::Binary(held))) => held.as_slice() == bytes,
        _ => false,
    }
}

/// The bytes of a Loro value, if it holds bytes.
fn binary_value(value: Option<ValueOrContainer>) -> Option<Vec<u8>> {
    match value {
        Some(ValueOrContainer::Value(LoroValue::Binary(bytes))) => Some(bytes.to_vec()),
        _ => None,
    }
}

fn encode_block(block: &Block) -> Vec<u8> {
    let mut bytes = BLOCK_VALUE_FORMAT_VERSION.to_le_bytes().to_vec();
    bytes.extend(postcard::to_allocvec(block).expect("every part of a block can be encoded"));
    bytes
}

fn decode_block(bytes: &[u8]) -> Result<Block, CrdtError> {
    let encoded = versioned(bytes, BLOCK_VALUE_FORMAT_VERSION)?;
    postcard::from_bytes(encoded).map_err(|error| CrdtError::Damaged(error.to_string()))
}

/// The page's own fields: the page without its blocks. Its property values
/// are left out by the page's own encoding (`serde(skip)`) and written
/// apart ([`PROPERTY_VALUES`]).
fn encode_page_fields(page: &Page) -> Vec<u8> {
    let fields = Page {
        blocks: Vec::new(),
        ..page.clone()
    };
    let mut bytes = PAGE_FIELDS_FORMAT_VERSION.to_le_bytes().to_vec();
    bytes.extend(postcard::to_allocvec(&fields).expect("every part of a page can be encoded"));
    bytes
}

fn decode_page_fields(bytes: &[u8]) -> Result<Page, CrdtError> {
    let encoded = versioned(bytes, PAGE_FIELDS_FORMAT_VERSION)?;
    postcard::from_bytes(encoded).map_err(|error| CrdtError::Damaged(error.to_string()))
}

fn encode_property_values(property_values: &PagePropertiesValues) -> Vec<u8> {
    let mut bytes = PROPERTY_VALUES_FORMAT_VERSION.to_le_bytes().to_vec();
    bytes.extend(
        postcard::to_allocvec(property_values).expect("every property value can be encoded"),
    );
    bytes
}

fn decode_property_values(bytes: &[u8]) -> Result<PagePropertiesValues, CrdtError> {
    let encoded = versioned(bytes, PROPERTY_VALUES_FORMAT_VERSION)?;
    postcard::from_bytes(encoded).map_err(|error| CrdtError::Damaged(error.to_string()))
}

/// The bytes after the format version, if it is `expected`.
fn versioned(bytes: &[u8], expected: u16) -> Result<&[u8], CrdtError> {
    let (version, encoded) = bytes
        .split_first_chunk::<2>()
        .ok_or_else(|| CrdtError::Damaged("a value has no format version".into()))?;
    let version = u16::from_le_bytes(*version);
    if version != expected {
        return Err(CrdtError::UnknownFormat(version));
    }
    Ok(encoded)
}

#[cfg(test)]
mod tests;
