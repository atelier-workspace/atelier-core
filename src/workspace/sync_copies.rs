//! Checking the sync copies against the saved documents.
//!
//! The store writes a Loro copy of every document next to its saved
//! content (ADR 0082): pages and databases since layout 19, whiteboards
//! since layout 20. It is the copy sync will send and merge. Until the app
//! reads it, a check compares the two, so a copy that would not give back
//! the saved document is found before it matters. The app runs it when it
//! quits, for a short time, starting each time at another document, and
//! writes what it finds in its log.
//!
//! The check reports which document differs and in what, never the text
//! itself.

use std::time::{Duration, Instant};

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::crypto::KeyVault;
use crate::ids::{DevicePeerId, DocumentId};
use crate::page::Page;
use crate::whiteboard::{Strokes, Whiteboard};

use super::{StoreError, Workspace};

/// What a check of the sync copies found (see
/// [`Workspace::check_sync_copies`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncCopyCheck {
    /// How many documents were compared with their copy.
    pub checked: usize,
    /// How the workspace's own copy (its tree of documents, what the
    /// sidebar shows of each, its name, settings and favourites) differs
    /// from the saved index; `None` if it gives it back. Checked first,
    /// at every check.
    pub workspace: Option<CopyDifference>,
    /// The documents whose copy doesn't give them back, in the order
    /// checked.
    pub differences: Vec<SyncCopyDifference>,
}

/// One document whose sync copy doesn't give it back.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncCopyDifference {
    /// The page, database or whiteboard.
    pub document: DocumentId,
    /// What differs.
    pub difference: CopyDifference,
}

/// How a sync copy differs from the saved document. Says where, never
/// what the text is, so it can go to the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyDifference {
    /// The document has no copy.
    Missing,
    /// The copy can't be read; the reason, as the store gives it.
    Unreadable(String),
    /// A page's blocks differ.
    Blocks(ItemCounts),
    /// A whiteboard's elements differ.
    Elements(ItemCounts),
    /// The same blocks or elements, the same content, in another order.
    Order,
    /// A whiteboard's strokes differ (their order within a tile doesn't
    /// count: it isn't seen).
    Strokes(ItemCounts),
    /// The workspace's documents differ (kind, title, icon, cover, Bin
    /// date, parent); the order under each parent is [`CopyDifference::Order`].
    Documents(ItemCounts),
    /// The workspace's favourites differ.
    Favourites,
    /// The property values differ (a row of a database).
    PropertyValues,
    /// The document's own fields differ (title, icon, cover, database,
    /// scenes, place…), or the workspace's name or settings.
    Fields,
}

/// How many items (blocks, elements, strokes) differ between a saved
/// document and its copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemCounts {
    /// Items of the saved document that the copy lacks.
    pub only_saved: usize,
    /// Items of the copy that the saved document lacks.
    pub only_in_copy: usize,
    /// Items in both whose content differs.
    pub changed: usize,
}

impl ItemCounts {
    /// How `copy` differs from `saved`, items matched by `id_of`; `None`
    /// if they hold the same items (in any order).
    pub(crate) fn between<Item: PartialEq, Id: Eq + Hash>(
        saved: &[Item],
        copy: &[Item],
        id_of: impl Fn(&Item) -> Id,
    ) -> Option<ItemCounts> {
        let copy_by_id: HashMap<Id, &Item> = copy.iter().map(|item| (id_of(item), item)).collect();
        let saved_ids: HashSet<Id> = saved.iter().map(&id_of).collect();
        let counts = ItemCounts {
            only_saved: saved
                .iter()
                .filter(|item| !copy_by_id.contains_key(&id_of(item)))
                .count(),
            only_in_copy: copy
                .iter()
                .filter(|item| !saved_ids.contains(&id_of(item)))
                .count(),
            changed: saved
                .iter()
                .filter(|item| {
                    copy_by_id
                        .get(&id_of(item))
                        .is_some_and(|copied| *copied != *item)
                })
                .count(),
        };
        (counts != ItemCounts::default()).then_some(counts)
    }
}

/// How `copy` differs from `saved`, `None` if it gives it back exactly.
/// The first difference found is reported, in the order of
/// [`CopyDifference`]'s variants.
pub(crate) fn compare_copy(saved: &Page, copy: &Page) -> Option<CopyDifference> {
    if saved == copy {
        return None;
    }
    if let Some(counts) = ItemCounts::between(&saved.blocks, &copy.blocks, |block| block.id) {
        return Some(CopyDifference::Blocks(counts));
    }
    if saved.blocks != copy.blocks {
        return Some(CopyDifference::Order);
    }
    if saved.properties != copy.properties {
        return Some(CopyDifference::PropertyValues);
    }
    Some(CopyDifference::Fields)
}

/// How the copy of a whiteboard differs from the saved one, like
/// [`compare_copy`]. The order of the strokes within a tile is left out:
/// the copy gives them back in a fixed order.
pub(crate) fn compare_whiteboard_copy(
    saved: &Whiteboard,
    copy: &Whiteboard,
) -> Option<CopyDifference> {
    let saved = Whiteboard {
        strokes: Strokes::from_strokes(saved.strokes.iter().map(|stroke| (**stroke).clone())),
        ..saved.clone()
    };
    if saved == *copy {
        return None;
    }
    if let Some(counts) = ItemCounts::between(&saved.elements, &copy.elements, |element| element.id)
    {
        return Some(CopyDifference::Elements(counts));
    }
    if saved.elements != copy.elements {
        return Some(CopyDifference::Order);
    }
    if saved.strokes != copy.strokes {
        let saved_strokes: Vec<_> = saved.strokes.iter().collect();
        let copy_strokes: Vec<_> = copy.strokes.iter().collect();
        return Some(CopyDifference::Strokes(
            ItemCounts::between(&saved_strokes, &copy_strokes, |stroke| stroke.id)
                .unwrap_or_default(),
        ));
    }
    Some(CopyDifference::Fields)
}

impl Workspace {
    /// Compares the saved documents with their sync copies, for at most
    /// `time_limit`, starting at a document drawn at random: checks run at
    /// each quit end up covering the whole workspace.
    ///
    /// Compares what is **saved**: unsaved changes are left out. Reads
    /// only; a store without copies (in memory) checks nothing.
    pub fn check_sync_copies(&self, time_limit: Duration) -> Result<SyncCopyCheck, StoreError> {
        self.store.check_sync_copies(Instant::now() + time_limit)
    }

    /// Writes the sync copies with this device's peer id from now on (ADR
    /// 0083 §3): the one `vault` keeps for this workspace, drawn and kept
    /// there the first time. Called by the app once the workspace is open,
    /// before the first change is saved; until then, and if this fails,
    /// the copies are written with a peer id drawn for this opening, which
    /// is as safe.
    ///
    /// Returns the peer id, `Ok(None)` for a workspace that doesn't know
    /// its id (in memory, nothing to keep).
    ///
    /// # Errors
    ///
    /// [`StoreError::Key`] if the vault can't read or keep the peer id (no
    /// keychain, access refused, a damaged entry), and like the store if
    /// it can't read the workspace's id.
    pub fn use_this_device_peer_id(
        &mut self,
        vault: &mut dyn KeyVault,
    ) -> Result<Option<DevicePeerId>, StoreError> {
        let Some(workspace_id) = self.store.stored_workspace_id()? else {
            return Ok(None);
        };
        let peer_id = vault
            .device_peer_id(workspace_id)
            .map_err(StoreError::Key)?;
        self.store.write_copies_as(peer_id);
        Ok(Some(peer_id))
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
            Some(CopyDifference::Blocks(ItemCounts {
                only_saved: 1,
                only_in_copy: 2,
                changed: 1,
            }))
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
    fn another_icon_is_a_fields_difference() {
        let saved = page_with(&["Tomatoes"]);
        let mut copy = saved.clone();
        copy.icon = Some(PageIcon::Emoji("🌱".into()));
        assert_eq!(compare_copy(&saved, &copy), Some(CopyDifference::Fields));
    }
}
