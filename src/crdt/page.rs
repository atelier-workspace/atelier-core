//! A page as a Loro document: the order of its blocks, and one value per
//! block (ADR 0082).

use crate::block::{Block, BlockKind};
use crate::page::Page;

use super::shared::{
    CrdtError, SyncDocument, binary_value, decode_versioned, encode_versioned, order_of,
    write_order, write_value,
};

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

/// One device's copy of a page, as a Loro document.
///
/// The device writes its [`Page`] with [`PageCrdt::write_page`] and reads the
/// merged page with [`PageCrdt::read_page`]; [`PageCrdt::snapshot`] and
/// [`PageCrdt::merge`] carry changes between devices.
pub(crate) struct PageCrdt {
    sync: SyncDocument,
}

impl PageCrdt {
    /// An empty document, written on the device `device_peer_id` (see
    /// `SyncDocument::new`).
    pub(crate) fn new(device_peer_id: u64) -> Result<Self, CrdtError> {
        Ok(PageCrdt {
            sync: SyncDocument::new(device_peer_id)?,
        })
    }

    /// The document saved by [`PageCrdt::snapshot`], opened on the device
    /// `device_peer_id`.
    pub(crate) fn from_snapshot(snapshot: &[u8], device_peer_id: u64) -> Result<Self, CrdtError> {
        Ok(PageCrdt {
            sync: SyncDocument::from_snapshot(snapshot, device_peer_id)?,
        })
    }

    /// The whole document, with its history: what is saved, and what a
    /// device that has nothing of it receives.
    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        self.sync.snapshot()
    }

    /// Adds the changes of another device's snapshot (or update). Merging
    /// the same changes twice changes nothing.
    pub(crate) fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        self.sync.merge(changes)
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
        let version_before = self.sync.version();
        let document = &self.sync.document;
        let page_map = document.get_map(PAGE);
        write_value(&page_map, PAGE_FIELDS, encode_page_fields(page))?;
        write_value(
            &page_map,
            PROPERTY_VALUES,
            encode_versioned(PROPERTY_VALUES_FORMAT_VERSION, &page.properties),
        )?;
        let target_order: Vec<String> = page.blocks.iter().map(key_of).collect();
        write_order(&document.get_movable_list(BLOCK_ORDER), &target_order)?;
        let values = document.get_map(BLOCK_VALUES);
        for (block, key) in page.blocks.iter().zip(&target_order) {
            write_value(
                &values,
                key,
                encode_versioned(BLOCK_VALUE_FORMAT_VERSION, block),
            )?;
        }
        self.sync.changes_since(&version_before)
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
        let document = &self.sync.document;
        let page_map = document.get_map(PAGE);
        let fields = binary_value(page_map.get(PAGE_FIELDS)).ok_or(CrdtError::NoDocument)?;
        let mut page: Page = decode_versioned(&fields, PAGE_FIELDS_FORMAT_VERSION)?;
        if let Some(property_values) = binary_value(page_map.get(PROPERTY_VALUES)) {
            page.properties = decode_versioned(&property_values, PROPERTY_VALUES_FORMAT_VERSION)?;
        }
        let values = document.get_map(BLOCK_VALUES);
        let mut blocks = Vec::new();
        for key in order_of(&document.get_movable_list(BLOCK_ORDER)) {
            let value = binary_value(values.get(&key))
                .ok_or_else(|| CrdtError::Damaged(format!("the block {key} has no value")))?;
            let block: Block = decode_versioned(&value, BLOCK_VALUE_FORMAT_VERSION)?;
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

/// The page's own fields: the page without its blocks. Its property values
/// are left out by the page's own encoding (`serde(skip)`) and written
/// apart ([`PROPERTY_VALUES`]).
fn encode_page_fields(page: &Page) -> Vec<u8> {
    let fields = Page {
        blocks: Vec::new(),
        ..page.clone()
    };
    encode_versioned(PAGE_FIELDS_FORMAT_VERSION, &fields)
}

#[cfg(test)]
mod tests;
