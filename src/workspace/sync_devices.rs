//! The devices of a workspace (ADR 0087): each one that syncs it, by the
//! id it proves itself with, under the name its owner gave it.
//!
//! The list is part of the workspace's own document, so it syncs like
//! the rest: a name changed on one device, or a device removed, reaches
//! every device. A device removed is refused by every device that knows
//! it; it keeps what it already had.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::{StoreChanges, StoreError, Workspace};

/// The longest name a device can have, in characters.
pub const MAX_DEVICE_NAME_CHARS: usize = 60;

/// A device of the workspace, as it proves itself to the others: the
/// public half of its sync secret (`DeviceSyncSecret`), 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SyncDeviceId(pub [u8; 32]);

impl SyncDeviceId {
    /// The id as text: its bytes in lowercase hexadecimal (how the
    /// workspace's document keeps it).
    pub fn to_hex(self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The id written by [`SyncDeviceId::to_hex`], `None` if it isn't one.
    pub fn from_hex(text: &str) -> Option<Self> {
        if text.len() != 64 || !text.is_ascii() {
            return None;
        }
        let mut bytes = [0; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
        }
        Some(SyncDeviceId(bytes))
    }
}

impl fmt::Debug for SyncDeviceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SyncDeviceId({})", &self.to_hex()[..10])
    }
}

/// A device of the workspace, as every device knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncDevice {
    /// The id it proves itself with.
    pub id: SyncDeviceId,
    /// Its name ("MacBook Pro"), empty until it gave itself one.
    pub name: String,
    /// Whether it was removed: no device syncs with it any more.
    pub removed: bool,
    /// When it was last connected to this device (seconds since 1970,
    /// UTC), `None` if never: kept on this device only.
    pub last_seen: Option<u64>,
}

/// A change of the list of devices, written into the workspace's document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncDeviceChange {
    /// The device is called this now.
    Named(SyncDeviceId, String),
    /// The device is removed, for good.
    Removed(SyncDeviceId),
}

/// `name` as a device name: trimmed, on one line, at most
/// [`MAX_DEVICE_NAME_CHARS`] characters.
fn tidy_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_DEVICE_NAME_CHARS)
        .collect()
}

impl Workspace {
    /// The devices of the workspace, by name (unnamed ones last), removed
    /// ones included. Empty for a workspace that doesn't sync.
    ///
    /// # Errors
    ///
    /// Like the store, if the workspace's document can't be read.
    pub fn sync_devices(&self) -> Result<Vec<SyncDevice>, StoreError> {
        let mut devices = self.store.load_sync_devices()?;
        let last_seen: std::collections::HashMap<SyncDeviceId, u64> =
            self.store.load_sync_last_seen()?.into_iter().collect();
        for device in &mut devices {
            device.last_seen = last_seen.get(&device.id).copied();
        }
        devices.sort_by(|first, second| {
            (first.name.is_empty(), first.name.to_lowercase(), first.id).cmp(&(
                second.name.is_empty(),
                second.name.to_lowercase(),
                second.id,
            ))
        });
        Ok(devices)
    }

    /// Whether the device `id` was removed: it isn't synced with.
    ///
    /// # Errors
    ///
    /// Like [`Workspace::sync_devices`].
    pub fn is_sync_device_removed(&self, id: SyncDeviceId) -> Result<bool, StoreError> {
        Ok(self
            .store
            .load_sync_devices()?
            .iter()
            .any(|device| device.id == id && device.removed))
    }

    /// Names the device `id` (this one, at the start of sync, or when the
    /// user renames it), and saves it at once. Does nothing if it already
    /// has that name, or if the name is empty once tidied. Returns whether
    /// something was written.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReadOnly`] for a read-only workspace, or like the
    /// store if it can't write.
    pub fn name_sync_device(&mut self, id: SyncDeviceId, name: &str) -> Result<bool, StoreError> {
        let name = tidy_name(name);
        if name.is_empty() {
            return Ok(false);
        }
        let devices = self.store.load_sync_devices()?;
        if devices
            .iter()
            .any(|device| device.id == id && device.name == name)
        {
            return Ok(false);
        }
        self.write_device_change(SyncDeviceChange::Named(id, name))?;
        Ok(true)
    }

    /// Removes the device `id` from the workspace, and saves it at once:
    /// every device stops syncing with it. It can't be undone: the device
    /// can only come back by joining again, as a new device.
    ///
    /// # Errors
    ///
    /// Like [`Workspace::name_sync_device`].
    pub fn remove_sync_device(&mut self, id: SyncDeviceId) -> Result<(), StoreError> {
        if self.is_sync_device_removed(id)? {
            return Ok(());
        }
        self.write_device_change(SyncDeviceChange::Removed(id))
    }

    /// Keeps that the device `id` was connected to at `seen_at` (seconds
    /// since 1970, UTC): when it connects, and when it goes. Kept on this
    /// device only, never synced.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReadOnly`] for a read-only workspace, or like the
    /// store if it can't write.
    pub fn sync_device_seen(&mut self, id: SyncDeviceId, seen_at: u64) -> Result<(), StoreError> {
        if self.is_read_only() {
            return Err(StoreError::ReadOnly);
        }
        self.store.save_sync_last_seen(id, seen_at)
    }

    fn write_device_change(&mut self, change: SyncDeviceChange) -> Result<(), StoreError> {
        if self.is_read_only() {
            return Err(StoreError::ReadOnly);
        }
        self.store.save_changes(&StoreChanges {
            sync_devices: &[change],
            ..Default::default()
        })?;
        self.revision += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_goes_to_text_and_back() {
        let id = SyncDeviceId([0xab; 32]);
        assert_eq!(SyncDeviceId::from_hex(&id.to_hex()), Some(id));
        assert_eq!(SyncDeviceId::from_hex("ab"), None);
        assert_eq!(SyncDeviceId::from_hex(&"zz".repeat(32)), None);
    }

    #[test]
    fn a_name_is_tidied() {
        assert_eq!(tidy_name("  Mac\nBook   Pro "), "Mac Book Pro");
        assert_eq!(tidy_name(&"a".repeat(100)).chars().count(), 60);
        assert_eq!(tidy_name("   "), "");
    }
}
