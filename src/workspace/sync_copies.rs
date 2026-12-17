//! Checking the sync copies against the saved pages.
//!
//! Since layout 19, the store writes a Loro copy of every page and
//! database next to its saved content (ADR 0082): the copy sync will send
//! and merge. Until the app reads it, a check compares the two, so a copy
//! that would not give back the saved page is found before it matters.
//! The app runs it when it quits, for a short time, starting each time at
//! another page, and writes what it finds in its log.
//!
//! The check reports which page differs and in what, never the text
//! itself.

use std::time::{Duration, Instant};

use crate::ids::DocumentId;
use crate::page::Page;

use super::{StoreError, Workspace};

/// What a check of the sync copies found (see
/// [`Workspace::check_sync_copies`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncCopyCheck {
    /// How many pages and databases were compared with their copy.
    pub checked: usize,
    /// The pages whose copy doesn't give them back, in the order checked.
    pub differences: Vec<SyncCopyDifference>,
}

/// One page whose sync copy doesn't give it back.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncCopyDifference {
    /// The page (or database).
    pub document: DocumentId,
    /// What differs.
    pub difference: CopyDifference,
}

/// How a sync copy differs from the saved page. Says where, never what
/// the text is, so it can go to the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyDifference {
    /// The page has no copy.
    Missing,
    /// The copy can't be read; the reason, as the store gives it.
    Unreadable(String),
    /// The blocks differ: how many are only in the saved page, only in
    /// the copy, and in both but not the same.
    Blocks {
        /// Blocks of the saved page that the copy lacks.
        only_saved: usize,
        /// Blocks of the copy that the saved page lacks.
        only_in_copy: usize,
        /// Blocks in both whose content differs.
        changed: usize,
    },
    /// The same blocks, the same content, in another order.
    Order,
    /// The page's own fields differ (icon, cover, database, place…).
    PageFields,
    /// The property values differ (a row of a database).
    PropertyValues,
}

/// How `copy` differs from `saved`, `None` if it gives it back exactly.
/// The first difference found is reported, in the order of
/// [`CopyDifference`]'s variants.
pub(crate) fn compare_copy(saved: &Page, copy: &Page) -> Option<CopyDifference> {
    if saved == copy {
        return None;
    }
    let saved_ids: Vec<_> = saved.blocks.iter().map(|block| block.id).collect();
    let copy_ids: Vec<_> = copy.blocks.iter().map(|block| block.id).collect();
    let only_saved = saved_ids.iter().filter(|id| !copy_ids.contains(id)).count();
    let only_in_copy = copy_ids.iter().filter(|id| !saved_ids.contains(id)).count();
    let changed = saved
        .blocks
        .iter()
        .filter(|block| {
            copy.blocks
                .iter()
                .find(|copied| copied.id == block.id)
                .is_some_and(|copied| copied != *block)
        })
        .count();
    if only_saved > 0 || only_in_copy > 0 || changed > 0 {
        return Some(CopyDifference::Blocks {
            only_saved,
            only_in_copy,
            changed,
        });
    }
    if saved_ids != copy_ids {
        return Some(CopyDifference::Order);
    }
    if saved.properties != copy.properties {
        return Some(CopyDifference::PropertyValues);
    }
    Some(CopyDifference::PageFields)
}

impl Workspace {
    /// Compares the saved pages and databases with their sync copies, for
    /// at most `time_limit`, starting at a page drawn at random: checks
    /// run at each quit end up covering the whole workspace. Whiteboards
    /// have no copy yet and aren't checked.
    ///
    /// Compares what is **saved**: unsaved changes are left out. Reads
    /// only; a store without copies (in memory) checks nothing.
    pub fn check_sync_copies(&self, time_limit: Duration) -> Result<SyncCopyCheck, StoreError> {
        self.store.check_sync_copies(Instant::now() + time_limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind};
    use crate::database::{Property, PropertyType, PropertyValue};
    use crate::page::PageIcon;

    fn page_with(texts: &[&str]) -> Page {
        let mut blocks = vec![Block::new(BlockKind::Title, "Garden")];
        blocks.extend(
            texts
                .iter()
                .map(|text| Block::new(BlockKind::Paragraph, *text)),
        );
        Page::from_blocks(blocks)
    }

    #[test]
    fn a_copy_equal_to_the_page_differs_in_nothing() {
        let page = page_with(&["Tomatoes"]);
        assert_eq!(compare_copy(&page, &page.clone()), None);
    }

    #[test]
    fn edited_added_and_missing_blocks_are_counted() {
        let saved = page_with(&["Tomatoes", "Basil", "Mint"]);
        let mut copy = saved.clone();
        copy.blocks[1].text = "Cherry tomatoes".into();
        copy.blocks.remove(2);
        copy.blocks.push(Block::new(BlockKind::Paragraph, "Chives"));
        copy.blocks.push(Block::new(BlockKind::Paragraph, "Dill"));

        assert_eq!(
            compare_copy(&saved, &copy),
            Some(CopyDifference::Blocks {
                only_saved: 1,
                only_in_copy: 2,
                changed: 1,
            })
        );
    }

    #[test]
    fn the_same_blocks_in_another_order_are_an_order_difference() {
        let saved = page_with(&["Tomatoes", "Basil"]);
        let mut copy = saved.clone();
        copy.blocks.swap(1, 2);
        assert_eq!(compare_copy(&saved, &copy), Some(CopyDifference::Order));
    }

    #[test]
    fn other_property_values_are_reported() {
        let saved = page_with(&["Sow in March"]);
        let mut copy = saved.clone();
        copy.properties.set(
            &Property::new("Status", PropertyType::Text),
            PropertyValue::Text("Sown".into()),
        );
        assert_eq!(
            compare_copy(&saved, &copy),
            Some(CopyDifference::PropertyValues)
        );
    }

    #[test]
    fn another_icon_is_a_page_fields_difference() {
        let saved = page_with(&["Tomatoes"]);
        let mut copy = saved.clone();
        copy.icon = Some(PageIcon::Emoji("🌱".into()));
        assert_eq!(
            compare_copy(&saved, &copy),
            Some(CopyDifference::PageFields)
        );
    }
}
