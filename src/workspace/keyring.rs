//! What the keyring of an atelier holds (ADR 0110): its workspaces, each
//! with its key and the devices that hold it, and its recovery phrase.
//!
//! The keyring is kept as a workspace without documents: it is encrypted,
//! saved, merged and synced like one. This list is part of its own
//! document, one field per key of a map, so a workspace added on a device
//! and one renamed on another both stay. Only
//! [`Atelier`](crate::Atelier) reads and writes it.

use std::collections::{BTreeMap, BTreeSet};

use super::{StoreChanges, StoreError, SyncDeviceId, Workspace};
use crate::crypto::{RecoveryPhrase, WorkspaceKey};
use crate::ids::WorkspaceId;

/// A workspace of an atelier, as every device of it knows it.
#[derive(Clone, Debug)]
pub struct KeyringWorkspace {
    /// The workspace.
    pub id: WorkspaceId,
    /// Its key. `None` for an entry only half received.
    pub key: Option<WorkspaceKey>,
    /// Its name, empty if it has none.
    pub name: String,
    /// When it was deleted from every device (seconds since 1970, UTC),
    /// `None` if it wasn't or was put back.
    pub deleted_at: Option<u64>,
    /// The devices that said whether they hold it: `true` for one that
    /// does, `false` for one it was offloaded from. One that never said
    /// hasn't downloaded it yet.
    pub devices: BTreeMap<SyncDeviceId, bool>,
}

/// Everything the keyring holds beside the list of devices
/// ([`Workspace::sync_devices`]).
#[derive(Debug, Default)]
pub struct KeyringContents {
    /// The workspaces, oldest first, deleted ones included.
    pub workspaces: Vec<KeyringWorkspace>,
    /// The atelier's recovery phrase, to show it again.
    pub phrase: Option<RecoveryPhrase>,
    /// The keys the atelier had before its recovery phrase was changed.
    pub former_keys: Vec<FormerKey>,
}

/// A key the atelier had before its recovery phrase was changed: a device
/// that still has it is given the new one, if it was of the atelier then.
/// Whoever has the former phrase alone gets nothing.
#[derive(Clone, Debug)]
pub struct FormerKey {
    /// The key.
    pub key: WorkspaceKey,
    /// The devices of the atelier when it was replaced.
    pub devices: BTreeSet<SyncDeviceId>,
}

/// A change of the keyring, written into its document.
#[derive(Debug)]
pub enum KeyringChange {
    /// The workspace is part of the atelier, with this key.
    Key(WorkspaceId, WorkspaceKey),
    /// It is called this now.
    Named(WorkspaceId, String),
    /// It was deleted then, or put back (`None`).
    Deleted(WorkspaceId, Option<u64>),
    /// The device holds it (`Some(true)`), it was offloaded from it
    /// (`Some(false)`), or it is to be downloaded there (`None`).
    Held(WorkspaceId, SyncDeviceId, Option<bool>),
    /// The atelier's recovery phrase.
    Phrase(RecoveryPhrase),
    /// A key the atelier no longer has.
    Former(FormerKey),
}

impl Workspace {
    /// What this keyring holds; nothing for an ordinary workspace.
    pub(crate) fn keyring_contents(&self) -> Result<KeyringContents, StoreError> {
        self.store.load_keyring()
    }

    /// Writes `changes` into this keyring, saved at once.
    pub(crate) fn change_keyring(&mut self, changes: &[KeyringChange]) -> Result<(), StoreError> {
        if changes.is_empty() {
            return Ok(());
        }
        if self.is_read_only() {
            return Err(StoreError::ReadOnly);
        }
        self.store.save_changes(&StoreChanges {
            keyring: changes,
            ..Default::default()
        })?;
        self.revision += 1;
        Ok(())
    }
}
