//! Exchanging changes with another device of the workspace (ADR 0082,
//! ADR 0083 §6): what each device tells the other it holds, and the
//! changes it then sends.
//!
//! Two devices catch up in three moves:
//!
//! 1. each tells the other its [`SyncVersions`]: which changes it holds of
//!    each document ([`Workspace::sync_versions`]);
//! 2. each sends the [`SyncChanges`] the other lacks
//!    ([`Workspace::changes_for`]);
//! 3. each merges what it received ([`Workspace::receive_changes`]).
//!
//! Both are plain data: how they travel (and how they are encrypted on the
//! way) is up to the transport. Only what is **saved** is exchanged:
//! [`Workspace::changes_for`] saves first.
//!
//! The images and files (assets) travel apart, since they never change:
//! once documents are merged, a device asks for the assets they use and
//! it lacks ([`Workspace::missing_assets`]); the other reads them off the
//! interface's thread ([`Workspace::assets_for`]); the device keeps each
//! one it asked for ([`Workspace::receive_asset`]).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::assets::{MAX_FILE_BYTES, PendingAsset};
use super::importing::place_cards;
use super::{DocumentKind, StoreChanges, StoreError, Workspace, sub_pages_of, trash};
use crate::block::BlockKind;
use crate::ids::{AssetId, DocumentId, WorkspaceId};
use crate::page::Page;

/// Which changes one device holds of each document of the workspace: what
/// another device sends changes after.
///
/// A document this device doesn't have is absent: the other device sends
/// all of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncVersions {
    /// Each document's version as Loro encodes it, the workspace's own
    /// document (its tree, name, settings and favourites) under the nil id.
    pub(crate) documents: BTreeMap<DocumentId, Vec<u8>>,
}

impl SyncVersions {
    /// How many documents it gives a version of, the workspace's own
    /// document included.
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    /// Whether it gives no version: a device that has nothing yet.
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }
}

/// The changes one device sends another: for each document, the Loro
/// changes the other lacks. Merging the same changes twice changes
/// nothing, so a set received twice, or one that crossed another on the
/// way, is harmless.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncChanges {
    /// Each document's changes, the workspace's own document (under the
    /// nil id) first: it says where the others go.
    pub(crate) documents: Vec<(DocumentId, Vec<u8>)>,
}

impl SyncChanges {
    /// Whether there is nothing to send: the other device lacks nothing.
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// How many documents changed.
    pub fn document_count(&self) -> usize {
        self.documents.len()
    }

    /// The documents these changes are for, in order, leaving out the
    /// workspace's own document: what the app lists as exchanged.
    pub fn document_ids(&self) -> Vec<DocumentId> {
        self.documents
            .iter()
            .map(|(document_id, _)| *document_id)
            .filter(|document_id| !document_id.0.is_nil())
            .collect()
    }

    /// How many bytes of changes there are, to show progress.
    pub fn byte_count(&self) -> usize {
        self.documents
            .iter()
            .map(|(_, changes)| changes.len())
            .sum()
    }
}

/// What changes received from another device did to the saved workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceivedChanges {
    /// The documents saved again with the merged changes: the app shows
    /// them again if it shows them.
    pub saved_documents: Vec<DocumentId>,
    /// The documents the other device deleted for good.
    pub removed_documents: Vec<DocumentId>,
    /// Whether the sidebar's order, the workspace's name, its settings or
    /// its favourites changed.
    pub workspace_changed: bool,
}

impl ReceivedChanges {
    /// Whether nothing changed: everything received was already here.
    pub fn is_empty(&self) -> bool {
        self.saved_documents.is_empty()
            && self.removed_documents.is_empty()
            && !self.workspace_changed
    }
}

impl Workspace {
    /// Which changes this device holds of each saved document: what it
    /// tells another device, so that device sends only what it lacks.
    /// Unsaved changes are left out: they go with the next exchange.
    ///
    /// A store without copies (in memory) holds none.
    ///
    /// # Errors
    ///
    /// Like the store, if it can't be read.
    pub fn sync_versions(&self) -> Result<SyncVersions, StoreError> {
        self.store.sync_versions()
    }

    /// The changes another device at `known` (its
    /// [`Workspace::sync_versions`]) lacks: saves first, so the latest
    /// edits go too.
    ///
    /// # Errors
    ///
    /// If the save fails, or like the store if it can't be read. A copy
    /// that can't be read is left out: the check at quit reports it.
    pub fn changes_for(&mut self, known: &SyncVersions) -> Result<SyncChanges, StoreError> {
        self.save_changes()?;
        self.store.sync_changes_since(known)
    }

    /// Merges the changes another device sent (its
    /// [`Workspace::changes_for`]): saves first, then merges them into the
    /// sync copies and saves every document they changed, in one go.
    /// Documents open in memory are read again; the app shows those it
    /// shows again ([`ReceivedChanges::saved_documents`]).
    ///
    /// The undo steps that would put back a document the other device
    /// changed are forgotten: undoing them would undo its changes too.
    ///
    /// A merge can break a rule that holds between documents: a page block
    /// for a page moved elsewhere, a mention of a page deleted for good.
    /// They are repaired here, and the repairs saved, like any edit: every
    /// device then holds them.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReadOnly`] for a read-only workspace; if the save
    /// fails; [`StoreError::DamagedPage`] if the changes can't be merged
    /// (nothing is merged then). After a merge, like the store if it can't
    /// be read, and [`StoreError::InconsistentIndex`] if the merged
    /// workspace breaks a rule no repair fixes.
    pub fn receive_changes(
        &mut self,
        changes: &SyncChanges,
    ) -> Result<ReceivedChanges, StoreError> {
        if self.is_read_only() {
            return Err(StoreError::ReadOnly);
        }
        self.save_changes()?;
        let received = self
            .store
            .apply_sync_changes(changes, trash::seconds_since_1970())?;
        if received.is_empty() {
            return Ok(received);
        }
        let changed: HashSet<DocumentId> = received
            .saved_documents
            .iter()
            .chain(&received.removed_documents)
            .copied()
            .collect();
        // The pages that may list a document that moved or went: its
        // parents before and after.
        let mut parents: HashSet<DocumentId> = changed
            .iter()
            .filter_map(|document_id| self.index.get(document_id)?.parent)
            .collect();
        let loaded_before: Vec<DocumentId> = self
            .loaded_pages
            .keys()
            .chain(self.loaded_whiteboards.keys())
            .copied()
            .collect();

        self.read_index()?;
        for document_id in &changed {
            self.loaded_pages.remove(document_id);
            self.loaded_whiteboards.remove(document_id);
            self.saved_strokes.remove(document_id);
        }
        // Read again when next shown, from what was just saved.
        self.unloaded_property_values.clear();
        self.databases_with_all_values.clear();
        self.recently_used
            .retain(|document_id| self.index.contains_key(document_id));
        self.pages_in_view
            .retain(|document_id| self.index.contains_key(document_id));
        self.history
            .forget_steps_touching(&changed, received.workspace_changed);
        for document_id in loaded_before {
            if changed.contains(&document_id) && self.index.contains_key(&document_id) {
                self.load(document_id);
            }
        }

        parents.extend(
            changed
                .iter()
                .filter_map(|document_id| self.index.get(document_id)?.parent),
        );
        parents.extend(&received.saved_documents);
        // The repairs are part of no undo step: undoing one would break
        // the rule again.
        let history = std::mem::take(&mut self.history);
        self.repair_links_after_merge(&parents);
        self.history = history;
        self.revision += 1;
        self.validate().map_err(StoreError::InconsistentIndex)?;
        self.save_changes()?;
        if self.document_count() > 0 && self.store.is_waiting_for_its_pages()? {
            self.store.set_waiting_for_its_pages(false)?;
        }
        Ok(received)
    }

    /// The assets the documents use that this device doesn't hold: those
    /// to ask another device for, once its changes are merged. Saves
    /// first, so a document just changed counts.
    ///
    /// # Errors
    ///
    /// If the save fails, or like the store if it can't be read.
    pub fn missing_assets(&mut self) -> Result<Vec<AssetId>, StoreError> {
        self.save_changes()?;
        let used: HashSet<AssetId> = self.used_assets().into_iter().collect();
        let mut missing = Vec::new();
        for asset_id in used {
            if !self.store.has_asset(asset_id)? {
                missing.push(asset_id);
            }
        }
        missing.sort_by_key(|asset_id| asset_id.0);
        Ok(missing)
    }

    /// The assets of `wanted` this device holds and some document uses,
    /// ready to read off the interface's thread ([`PendingAsset::read`]):
    /// what another device asked for. Instant: nothing is read yet.
    pub fn assets_for(&mut self, wanted: &[AssetId]) -> Vec<PendingAsset> {
        let used: HashSet<AssetId> = self.used_assets().into_iter().collect();
        wanted
            .iter()
            .filter(|asset_id| used.contains(asset_id))
            .map(|asset_id| self.pending_asset(*asset_id))
            .collect()
    }

    /// Keeps an asset another device sent: only one some document uses
    /// and this device lacks ([`Workspace::missing_assets`]), so a device
    /// can't fill the workspace with anything else. Returns whether it was
    /// kept; the app then draws the documents that use it again.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReadOnly`] for a read-only workspace, or like the
    /// store if it can't write.
    pub fn receive_asset(&mut self, asset_id: AssetId, bytes: &[u8]) -> Result<bool, StoreError> {
        if self.is_read_only() {
            return Err(StoreError::ReadOnly);
        }
        if bytes.len() > MAX_FILE_BYTES
            || !self.used_assets().contains(&asset_id)
            || self.store.has_asset(asset_id)?
        {
            return Ok(false);
        }
        self.store.save_changes(&StoreChanges {
            saved_assets: vec![(asset_id, bytes)],
            ..Default::default()
        })?;
        self.revision += 1;
        Ok(true)
    }

    /// How many times this device saved changes of its own since the
    /// workspace opened: taken with [`Workspace::changes_for`], it says
    /// later which of them another device has
    /// ([`Workspace::changes_shared`]).
    pub fn own_saves(&self) -> u64 {
        self.own_saves
    }

    /// Another device merged every change saved until [`own_saves`] said
    /// `own_saves`.
    ///
    /// [`own_saves`]: Workspace::own_saves
    ///
    /// # Errors
    ///
    /// Like the store, if it can't write.
    pub fn changes_shared(&mut self, own_saves: u64) -> Result<(), StoreError> {
        if own_saves == self.own_saves && !self.is_read_only() && self.has_unshared_changes()? {
            self.set_unshared_changes(false)?;
        }
        Ok(())
    }

    /// Whether some change saved here never reached another device: if the
    /// workspace is deleted elsewhere, this copy is kept (ADR 0106 §8).
    ///
    /// # Errors
    ///
    /// Like the store, if it can't be read.
    pub fn has_unshared_changes(&self) -> Result<bool, StoreError> {
        self.store.has_unshared_changes()
    }

    pub(crate) fn set_unshared_changes(&mut self, unshared: bool) -> Result<(), StoreError> {
        self.store.set_unshared_changes(unshared)?;
        self.is_marked_unshared = unshared;
        Ok(())
    }

    /// Makes this copy another workspace, `workspace_id`.
    pub(crate) fn become_workspace(&mut self, workspace_id: WorkspaceId) -> Result<(), StoreError> {
        self.store.become_workspace(workspace_id)
    }

    /// Whether the device whose [`Workspace::sync_versions`] are `known`,
    /// and that lacks the assets `missing`, holds all this one does: this
    /// copy can go (ADR 0106 §5).
    ///
    /// # Errors
    ///
    /// Like [`Workspace::changes_for`].
    pub fn is_held_by(
        &mut self,
        known: &SyncVersions,
        missing: &[AssetId],
    ) -> Result<bool, StoreError> {
        if !self.changes_for(known)?.is_empty() {
            return Ok(false);
        }
        for asset_id in missing {
            if self.store.has_asset(*asset_id)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether this workspace was joined from another device and none of
    /// its documents arrived yet (ADR 0086): the app waits for them
    /// instead of giving it the welcome pages, which would go to every
    /// device.
    ///
    /// # Errors
    ///
    /// Like the store, if it can't be read.
    pub fn is_waiting_for_its_pages(&self) -> Result<bool, StoreError> {
        self.store.is_waiting_for_its_pages()
    }

    /// Repairs what a merge may break between documents: a mention or a
    /// link of a document that is gone; a page block, a row or a card of a
    /// document that is now elsewhere, or none for one that is now here.
    /// Only the parents in `parents` are looked at: those a merge touched.
    fn repair_links_after_merge(&mut self, parents: &HashSet<DocumentId>) {
        let gone: Vec<DocumentId> = self
            .index
            .values()
            .flat_map(|info| &info.mentions)
            .filter(|mentioned| !self.index.contains_key(mentioned))
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if !gone.is_empty() {
            self.remove_mentions_of(&gone);
        }
        for &parent_id in parents {
            let Some(info) = self.index.get(&parent_id) else {
                continue;
            };
            let kind = info.kind;
            // The children the tree places here, in its order.
            let children = info.children.clone();
            match kind {
                DocumentKind::Page => {
                    if !self.load(parent_id) {
                        continue;
                    }
                    let page = &self.loaded_pages[&parent_id];
                    if sub_pages_of(page) != children {
                        self.edit_page(parent_id, |page| {
                            match_page_blocks(page, &children);
                        });
                    }
                }
                DocumentKind::Whiteboard => {
                    if !self.load(parent_id) {
                        continue;
                    }
                    let cards = self.loaded_whiteboards[&parent_id].sub_documents();
                    if cards != children {
                        self.edit_whiteboard(parent_id, |board| {
                            let gone: Vec<DocumentId> = cards
                                .iter()
                                .filter(|card| !children.contains(card))
                                .copied()
                                .collect();
                            board.remove_document_cards(&gone);
                            let missing: Vec<DocumentId> = children
                                .iter()
                                .filter(|child| !cards.contains(child))
                                .copied()
                                .collect();
                            place_cards(board, &missing);
                        });
                    }
                }
                // Its rows are read from the tree when it is saved.
                DocumentKind::Database => {}
            }
        }
    }
}

/// Gives `page` one page block for each of `children` and none other:
/// those of documents now elsewhere (or twice) go, those of documents now
/// here are added at the end. The page blocks' order is the page's: the
/// workspace then lists the children in it.
fn match_page_blocks(page: &mut Page, children: &[DocumentId]) {
    let mut kept = HashSet::new();
    let unwanted: Vec<usize> = page
        .blocks
        .iter()
        .enumerate()
        .filter_map(|(block_index, block)| {
            let sub_page = block.kind.linked_page()?;
            let wanted = children.contains(&sub_page) && kept.insert(sub_page);
            (!wanted).then_some(block_index)
        })
        .collect();
    for block_index in unwanted.into_iter().rev() {
        page.blocks.remove(block_index);
    }
    page.normalize_depths();
    for child in children {
        if !kept.contains(child) {
            page.append_page_block(*child);
        }
    }
    debug_assert!(matches!(page.blocks[0].kind, BlockKind::Title));
}

#[cfg(test)]
mod tests;
