//! Where this computer keeps the keys of its workspaces: the "this
//! computer" lock of ADR 0007.

use std::collections::HashMap;
use std::path::PathBuf;

use zeroize::Zeroizing;

use super::{DeviceSyncSecret, KeyError, WorkspaceKey};
use crate::ids::{DevicePeerId, WorkspaceId};

/// Keeps the key of each workspace on this computer, so that opening the
/// app doesn't ask for the recovery phrase; and, next to it, this
/// device's peer id for the workspace's sync copies and its sync secret
/// (ADR 0083 §3).
pub trait KeyVault {
    /// The key of a workspace, `Ok(None)` if this computer doesn't have it.
    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError>;

    /// Keeps the key of a workspace, replacing any earlier one.
    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError>;

    /// This device's peer id for a workspace, `Ok(None)` if none was kept
    /// yet. A damaged entry fails with [`KeyError::Vault`].
    fn load_peer_id(&self, workspace_id: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError>;

    /// Keeps this device's peer id for a workspace, replacing any earlier
    /// one.
    fn store_peer_id(
        &mut self,
        workspace_id: WorkspaceId,
        peer_id: DevicePeerId,
    ) -> Result<(), KeyError>;

    /// This device's sync secret for a workspace, `Ok(None)` if none was
    /// kept yet. A damaged entry fails with [`KeyError::Vault`].
    fn load_sync_secret(
        &self,
        workspace_id: WorkspaceId,
    ) -> Result<Option<DeviceSyncSecret>, KeyError>;

    /// Keeps this device's sync secret for a workspace, replacing any
    /// earlier one.
    fn store_sync_secret(
        &mut self,
        workspace_id: WorkspaceId,
        secret: &DeviceSyncSecret,
    ) -> Result<(), KeyError>;

    /// This device's sync secret for a workspace: the one kept, or a new
    /// one drawn and kept the first time. A damaged entry is refused, not
    /// replaced: another device may know this one by it.
    fn device_sync_secret(
        &mut self,
        workspace_id: WorkspaceId,
    ) -> Result<DeviceSyncSecret, KeyError> {
        if let Some(secret) = self.load_sync_secret(workspace_id)? {
            return Ok(secret);
        }
        let secret = DeviceSyncSecret::generate()?;
        self.store_sync_secret(workspace_id, &secret)?;
        Ok(secret)
    }

    /// Forgets everything kept for a workspace: its key, this device's peer
    /// id and its sync secret. Nothing kept is not a failure.
    fn forget(&mut self, workspace_id: WorkspaceId) -> Result<(), KeyError>;

    /// This device's peer id for a workspace: the one kept, or a new one
    /// drawn and kept the first time.
    fn device_peer_id(&mut self, workspace_id: WorkspaceId) -> Result<DevicePeerId, KeyError> {
        if let Some(peer_id) = self.load_peer_id(workspace_id)? {
            return Ok(peer_id);
        }
        let peer_id = DevicePeerId::random();
        self.store_peer_id(workspace_id, peer_id)?;
        Ok(peer_id)
    }
}

/// The peer id kept as `bytes`, refused with [`KeyError::Vault`] if they
/// aren't one.
fn peer_id_from(bytes: &[u8]) -> Result<DevicePeerId, KeyError> {
    DevicePeerId::from_bytes(bytes)
        .ok_or_else(|| KeyError::Vault("this device's peer id is damaged".to_string()))
}

/// The OS keychain: the macOS Keychain, the Secret Service on Linux, the
/// Windows Credential Manager. Three entries per workspace under the
/// service `Atelier`: its key, `workspace-<id>`, this device's peer id,
/// `peer-id-<id>`, and its sync secret, `sync-secret-<id>`.
///
/// On macOS, an app that isn't signed with a stable identity (every
/// development build) makes the system ask "atelier wants to use your
/// keychain" after each rebuild. Touch ID protection needs a signed app.
#[derive(Debug, Default)]
pub struct SystemKeyVault;

/// The service name of the keychain entries.
const KEYCHAIN_SERVICE: &str = "Atelier";

fn keychain_entry(workspace_id: WorkspaceId) -> Result<keyring::Entry, KeyError> {
    keyring::Entry::new(KEYCHAIN_SERVICE, &format!("workspace-{}", workspace_id.0))
        .map_err(|error| KeyError::Vault(error.to_string()))
}

fn peer_id_entry(workspace_id: WorkspaceId) -> Result<keyring::Entry, KeyError> {
    keyring::Entry::new(KEYCHAIN_SERVICE, &format!("peer-id-{}", workspace_id.0))
        .map_err(|error| KeyError::Vault(error.to_string()))
}

fn sync_secret_entry(workspace_id: WorkspaceId) -> Result<keyring::Entry, KeyError> {
    keyring::Entry::new(KEYCHAIN_SERVICE, &format!("sync-secret-{}", workspace_id.0))
        .map_err(|error| KeyError::Vault(error.to_string()))
}

impl KeyVault for SystemKeyVault {
    fn forget(&mut self, workspace_id: WorkspaceId) -> Result<(), KeyError> {
        for entry in [
            keychain_entry(workspace_id)?,
            peer_id_entry(workspace_id)?,
            sync_secret_entry(workspace_id)?,
        ] {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(error) => return Err(KeyError::Vault(error.to_string())),
            }
        }
        Ok(())
    }

    fn load_sync_secret(
        &self,
        workspace_id: WorkspaceId,
    ) -> Result<Option<DeviceSyncSecret>, KeyError> {
        match sync_secret_entry(workspace_id)?.get_secret() {
            Ok(bytes) => DeviceSyncSecret::from_bytes(&Zeroizing::new(bytes)).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(KeyError::Vault(error.to_string())),
        }
    }

    fn store_sync_secret(
        &mut self,
        workspace_id: WorkspaceId,
        secret: &DeviceSyncSecret,
    ) -> Result<(), KeyError> {
        sync_secret_entry(workspace_id)?
            .set_secret(secret.as_bytes())
            .map_err(|error| KeyError::Vault(error.to_string()))
    }

    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        match keychain_entry(workspace_id)?.get_secret() {
            Ok(secret) => WorkspaceKey::from_bytes(&Zeroizing::new(secret)).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(KeyError::Vault(error.to_string())),
        }
    }

    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError> {
        keychain_entry(workspace_id)?
            .set_secret(key.as_bytes())
            .map_err(|error| KeyError::Vault(error.to_string()))
    }

    fn load_peer_id(&self, workspace_id: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError> {
        match peer_id_entry(workspace_id)?.get_secret() {
            Ok(bytes) => peer_id_from(&bytes).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(KeyError::Vault(error.to_string())),
        }
    }

    fn store_peer_id(
        &mut self,
        workspace_id: WorkspaceId,
        peer_id: DevicePeerId,
    ) -> Result<(), KeyError> {
        peer_id_entry(workspace_id)?
            .set_secret(&peer_id.to_bytes())
            .map_err(|error| KeyError::Vault(error.to_string()))
    }
}

/// Keys in memory, for tests.
#[derive(Debug, Default)]
pub struct MemoryKeyVault {
    keys: HashMap<WorkspaceId, WorkspaceKey>,
    peer_ids: HashMap<WorkspaceId, DevicePeerId>,
    sync_secrets: HashMap<WorkspaceId, DeviceSyncSecret>,
}

impl KeyVault for MemoryKeyVault {
    fn forget(&mut self, workspace_id: WorkspaceId) -> Result<(), KeyError> {
        self.keys.remove(&workspace_id);
        self.peer_ids.remove(&workspace_id);
        self.sync_secrets.remove(&workspace_id);
        Ok(())
    }

    fn load_sync_secret(
        &self,
        workspace_id: WorkspaceId,
    ) -> Result<Option<DeviceSyncSecret>, KeyError> {
        Ok(self.sync_secrets.get(&workspace_id).cloned())
    }

    fn store_sync_secret(
        &mut self,
        workspace_id: WorkspaceId,
        secret: &DeviceSyncSecret,
    ) -> Result<(), KeyError> {
        self.sync_secrets.insert(workspace_id, secret.clone());
        Ok(())
    }

    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        Ok(self.keys.get(&workspace_id).cloned())
    }

    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError> {
        self.keys.insert(workspace_id, key.clone());
        Ok(())
    }

    fn load_peer_id(&self, workspace_id: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError> {
        Ok(self.peer_ids.get(&workspace_id).copied())
    }

    fn store_peer_id(
        &mut self,
        workspace_id: WorkspaceId,
        peer_id: DevicePeerId,
    ) -> Result<(), KeyError> {
        self.peer_ids.insert(workspace_id, peer_id);
        Ok(())
    }
}

/// **Not secure: for development and automated tests only.** Keeps each
/// key in a plain file of `folder` (`insecure-key-<id>`, this device's
/// peer id in `peer-id-<id>`, its sync secret in `sync-secret-<id>`), so
/// the app can be
/// run by scripts without touching the user's keychain or asking for a
/// password. Anyone who reads that folder can read the workspace.
#[derive(Debug)]
pub struct InsecureFileKeyVault {
    folder: PathBuf,
}

impl InsecureFileKeyVault {
    /// Keys go into plain files of `folder`.
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    fn key_path(&self, workspace_id: WorkspaceId) -> PathBuf {
        self.folder.join(format!("insecure-key-{}", workspace_id.0))
    }

    fn peer_id_path(&self, workspace_id: WorkspaceId) -> PathBuf {
        self.folder.join(format!("peer-id-{}", workspace_id.0))
    }

    fn sync_secret_path(&self, workspace_id: WorkspaceId) -> PathBuf {
        self.folder.join(format!("sync-secret-{}", workspace_id.0))
    }

    /// Writes `bytes` into the file `path` of the folder, made if needed.
    fn write(&self, path: &std::path::Path, bytes: &[u8]) -> Result<(), KeyError> {
        std::fs::create_dir_all(&self.folder)
            .map_err(|error| KeyError::Vault(error.to_string()))?;
        std::fs::write(path, bytes).map_err(|error| KeyError::Vault(error.to_string()))
    }
}

impl KeyVault for InsecureFileKeyVault {
    fn forget(&mut self, workspace_id: WorkspaceId) -> Result<(), KeyError> {
        for path in [
            self.key_path(workspace_id),
            self.peer_id_path(workspace_id),
            self.sync_secret_path(workspace_id),
        ] {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(KeyError::Vault(error.to_string()));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn load_sync_secret(
        &self,
        workspace_id: WorkspaceId,
    ) -> Result<Option<DeviceSyncSecret>, KeyError> {
        match std::fs::read(self.sync_secret_path(workspace_id)) {
            Ok(bytes) => DeviceSyncSecret::from_bytes(&Zeroizing::new(bytes)).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(KeyError::Vault(error.to_string())),
        }
    }

    fn store_sync_secret(
        &mut self,
        workspace_id: WorkspaceId,
        secret: &DeviceSyncSecret,
    ) -> Result<(), KeyError> {
        self.write(&self.sync_secret_path(workspace_id), secret.as_bytes())
    }

    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        match std::fs::read(self.key_path(workspace_id)) {
            Ok(bytes) => WorkspaceKey::from_bytes(&Zeroizing::new(bytes)).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(KeyError::Vault(error.to_string())),
        }
    }

    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError> {
        self.write(&self.key_path(workspace_id), key.as_bytes())
    }

    fn load_peer_id(&self, workspace_id: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError> {
        match std::fs::read(self.peer_id_path(workspace_id)) {
            Ok(bytes) => peer_id_from(&bytes).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(KeyError::Vault(error.to_string())),
        }
    }

    fn store_peer_id(
        &mut self,
        workspace_id: WorkspaceId,
        peer_id: DevicePeerId,
    ) -> Result<(), KeyError> {
        self.write(&self.peer_id_path(workspace_id), &peer_id.to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_vault_gives_back_what_it_keeps() {
        let mut vault = MemoryKeyVault::default();
        let workspace_id = WorkspaceId::new();
        assert!(vault.load(workspace_id).unwrap().is_none());
        let key = WorkspaceKey::generate().unwrap();
        vault.store(workspace_id, &key).unwrap();
        assert_eq!(
            vault.load(workspace_id).unwrap().unwrap().as_bytes(),
            key.as_bytes()
        );
    }

    #[test]
    fn a_file_vault_gives_back_what_it_keeps() {
        let folder = tempfile::tempdir().unwrap();
        let mut vault = InsecureFileKeyVault::new(folder.path());
        let workspace_id = WorkspaceId::new();
        assert!(vault.load(workspace_id).unwrap().is_none());
        let key = WorkspaceKey::generate().unwrap();
        vault.store(workspace_id, &key).unwrap();
        let reopened = InsecureFileKeyVault::new(folder.path());
        assert_eq!(
            reopened.load(workspace_id).unwrap().unwrap().as_bytes(),
            key.as_bytes()
        );
    }

    #[test]
    fn a_vault_draws_a_peer_id_once_per_workspace() {
        let mut vault = MemoryKeyVault::default();
        let workspace_id = WorkspaceId::new();
        let first = vault.device_peer_id(workspace_id).unwrap();
        assert_eq!(vault.device_peer_id(workspace_id).unwrap(), first);
        assert_ne!(vault.device_peer_id(WorkspaceId::new()).unwrap(), first);
    }

    #[test]
    fn a_file_vault_keeps_the_peer_id() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_id = WorkspaceId::new();
        let peer_id = InsecureFileKeyVault::new(folder.path())
            .device_peer_id(workspace_id)
            .unwrap();
        let reopened = InsecureFileKeyVault::new(folder.path());
        assert_eq!(reopened.load_peer_id(workspace_id).unwrap(), Some(peer_id));
    }

    #[test]
    fn a_damaged_peer_id_is_refused_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_id = WorkspaceId::new();
        let mut vault = InsecureFileKeyVault::new(folder.path());
        std::fs::write(vault.peer_id_path(workspace_id), b"short").unwrap();
        assert!(matches!(
            vault.device_peer_id(workspace_id),
            Err(KeyError::Vault(_))
        ));
        assert_eq!(
            std::fs::read(vault.peer_id_path(workspace_id)).unwrap(),
            b"short"
        );
    }

    #[test]
    fn a_vault_draws_a_sync_secret_once_per_workspace() {
        let mut vault = MemoryKeyVault::default();
        let workspace_id = WorkspaceId::new();
        let first = vault.device_sync_secret(workspace_id).unwrap();
        assert_eq!(
            vault.device_sync_secret(workspace_id).unwrap().as_bytes(),
            first.as_bytes()
        );
        assert_ne!(
            vault
                .device_sync_secret(WorkspaceId::new())
                .unwrap()
                .as_bytes(),
            first.as_bytes()
        );
    }

    #[test]
    fn a_file_vault_keeps_the_sync_secret_and_refuses_a_damaged_one() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_id = WorkspaceId::new();
        let secret = InsecureFileKeyVault::new(folder.path())
            .device_sync_secret(workspace_id)
            .unwrap();
        let mut reopened = InsecureFileKeyVault::new(folder.path());
        assert_eq!(
            reopened
                .device_sync_secret(workspace_id)
                .unwrap()
                .as_bytes(),
            secret.as_bytes()
        );
        std::fs::write(reopened.sync_secret_path(workspace_id), b"short").unwrap();
        assert!(matches!(
            reopened.device_sync_secret(workspace_id),
            Err(KeyError::Vault(_))
        ));
    }

    #[test]
    fn a_sync_secret_is_never_printed() {
        let secret = DeviceSyncSecret::from_bytes(&[7; 32]).unwrap();
        assert_eq!(format!("{secret:?}"), "DeviceSyncSecret(hidden)");
    }
}
