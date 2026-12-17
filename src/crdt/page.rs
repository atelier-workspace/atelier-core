//! A page as a Loro document: the order of its blocks, and one value per
//! block (ADR 0082).
//!
//! A database keeps each property and each view as a value of its own, in
//! their order; a row of a database keeps each of its property values as a
//! value of its own. Two devices changing two different ones keep both
//! changes. A database's rows are not here: their order is the workspace's
//! tree (`crdt::workspace`), and reading a database leaves them for the
//! caller to fill in.

use std::collections::HashSet;

use loro::LoroDoc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::block::{Block, BlockKind};
use crate::database::{
    Database, DatabaseParts, PagePropertiesValues, PageProperty, Property, View,
};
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
/// The key of the page's database settings in [`PAGE`]: whether it is a
/// database, and if so, its settings ([`DatabaseSettings`]).
const DATABASE: &str = "database";
/// The key of the edit order the page's next property value gets, in
/// [`PAGE`].
const NEXT_EDIT_ORDER: &str = "next_edit_order";
/// A database's property ids in column order, and each property's value.
const PROPERTY_ORDER: &str = "property_order";
const PROPERTY_DEFINITIONS: &str = "property_definitions";
/// A database's view ids in tab order, and each view's value.
const VIEW_ORDER: &str = "view_order";
const VIEW_DEFINITIONS: &str = "view_definitions";
/// The ids of the properties the page holds a value for, in the order the
/// values were first set, and each value (a row of a database).
const VALUE_ORDER: &str = "value_order";
const PROPERTY_VALUES: &str = "property_values";

/// The version written in front of every block value. Raised whenever the
/// saved shape of a block changes, like the page format.
const BLOCK_VALUE_FORMAT_VERSION: u16 = 1;
/// The version written in front of the page's own fields.
const PAGE_FIELDS_FORMAT_VERSION: u16 = 1;
/// The version written in front of each property value, each property, each
/// view, the database's settings and the next edit order.
const DATABASE_FORMAT_VERSION: u16 = 1;

/// A database's own settings, apart from its properties and views.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct DatabaseSettings {
    made_in_a_page: bool,
    locked: bool,
}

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
        let parts = page.database.as_ref().map(Database::parts);
        let settings = parts.as_ref().map(|parts| DatabaseSettings {
            made_in_a_page: parts.made_in_a_page,
            locked: parts.locked,
        });
        write_value(
            &page_map,
            DATABASE,
            encode_versioned(DATABASE_FORMAT_VERSION, &settings),
        )?;
        if let Some(parts) = &parts {
            write_items(
                document,
                PROPERTY_ORDER,
                PROPERTY_DEFINITIONS,
                &parts.properties,
                |property| property.id.0.to_string(),
            )?;
            write_items(
                document,
                VIEW_ORDER,
                VIEW_DEFINITIONS,
                &parts.views,
                |view| view.id.0.to_string(),
            )?;
        }
        write_value(
            &page_map,
            NEXT_EDIT_ORDER,
            encode_versioned(DATABASE_FORMAT_VERSION, &page.properties.next_edit_order()),
        )?;
        write_items(
            document,
            VALUE_ORDER,
            PROPERTY_VALUES,
            page.properties.entries(),
            |entry| entry.property.id.0.to_string(),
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
    /// A database comes back without its rows (see the module's doc).
    ///
    /// A merge can leave what no single device wrote: a block deeper than
    /// the block above it allows (its parent was moved or deleted on
    /// another device), or the title away from the top; in a database, a
    /// view naming a property deleted on another device (see
    /// `Database::from_merged_parts`). Reading repairs them, without
    /// writing the repair: every device computes the same one, and it is
    /// saved only if the user then edits the page (ADR 0082).
    pub(crate) fn read_page(&self) -> Result<Page, CrdtError> {
        let document = &self.sync.document;
        let page_map = document.get_map(PAGE);
        let fields = binary_value(page_map.get(PAGE_FIELDS)).ok_or(CrdtError::NoDocument)?;
        let mut page: Page = decode_versioned(&fields, PAGE_FIELDS_FORMAT_VERSION)?;
        let settings: Option<DatabaseSettings> = match binary_value(page_map.get(DATABASE)) {
            Some(bytes) => decode_versioned(&bytes, DATABASE_FORMAT_VERSION)?,
            None => None,
        };
        page.database = match settings {
            Some(settings) => {
                let parts = DatabaseParts {
                    properties: read_items(
                        document,
                        PROPERTY_ORDER,
                        PROPERTY_DEFINITIONS,
                        |property: &Property| property.id.0.to_string(),
                    )?,
                    views: read_items(document, VIEW_ORDER, VIEW_DEFINITIONS, |view: &View| {
                        view.id.0.to_string()
                    })?,
                    made_in_a_page: settings.made_in_a_page,
                    locked: settings.locked,
                };
                Some(Database::from_merged_parts(page.id, parts, Vec::new()))
            }
            None => None,
        };
        let entries: Vec<PageProperty> = read_items(
            document,
            VALUE_ORDER,
            PROPERTY_VALUES,
            |entry: &PageProperty| entry.property.id.0.to_string(),
        )?;
        let next_edit_order: u64 = match binary_value(page_map.get(NEXT_EDIT_ORDER)) {
            Some(bytes) => decode_versioned(&bytes, DATABASE_FORMAT_VERSION)?,
            None => 0,
        };
        // Two devices setting values each count from their own next edit
        // order: the merged page's is above every value it holds.
        let next_edit_order = entries
            .iter()
            .map(|entry| entry.edit_order + 1)
            .fold(next_edit_order, u64::max);
        page.properties = PagePropertiesValues::from_saved_parts(entries, next_edit_order);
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

/// The page's own fields: the page without its blocks and its database,
/// written apart. Its property values are left out by the page's own
/// encoding (`serde(skip)`) and written apart too ([`PROPERTY_VALUES`]).
fn encode_page_fields(page: &Page) -> Vec<u8> {
    let fields = Page {
        blocks: Vec::new(),
        database: None,
        ..page.clone()
    };
    encode_versioned(PAGE_FIELDS_FORMAT_VERSION, &fields)
}

/// Writes `items` as the order of their keys in `order_name` and one value
/// each in `values_name`, only what changed.
fn write_items<Item: Serialize>(
    document: &LoroDoc,
    order_name: &str,
    values_name: &str,
    items: &[Item],
    key_of: impl Fn(&Item) -> String,
) -> Result<(), CrdtError> {
    let keys: Vec<String> = items.iter().map(&key_of).collect();
    write_order(&document.get_movable_list(order_name), &keys)?;
    let values = document.get_map(values_name);
    for (item, key) in items.iter().zip(&keys) {
        write_value(
            &values,
            key,
            encode_versioned(DATABASE_FORMAT_VERSION, item),
        )?;
    }
    Ok(())
}

/// The items written by [`write_items`], in order. A key listed twice
/// (added on two devices) is read once, at its first place.
fn read_items<Item: DeserializeOwned>(
    document: &LoroDoc,
    order_name: &str,
    values_name: &str,
    key_of: impl Fn(&Item) -> String,
) -> Result<Vec<Item>, CrdtError> {
    let values = document.get_map(values_name);
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for key in order_of(&document.get_movable_list(order_name)) {
        if !seen.insert(key.clone()) {
            continue;
        }
        let value = binary_value(values.get(&key))
            .ok_or_else(|| CrdtError::Damaged(format!("{key} in {order_name} has no value")))?;
        let item: Item = decode_versioned(&value, DATABASE_FORMAT_VERSION)?;
        if key_of(&item) != key {
            return Err(CrdtError::Damaged(format!(
                "the value of {key} in {order_name} is another's"
            )));
        }
        items.push(item);
    }
    Ok(items)
}

#[cfg(test)]
mod tests;
