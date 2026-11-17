//! Where this computer keeps the keys of its workspaces: the "this
//! computer" lock of ADR 0007.

use std::collections::HashMap;
use std::path::PathBuf;

use zeroize::Zeroizing;

use super::{KeyError, WorkspaceKey};
use crate::ids::WorkspaceId;

/// Keeps the key of each workspace on this computer, so that opening the
/// app doesn't ask for the recovery phrase.
pub trait KeyVault {
    /// The key of a workspace, `Ok(None)` if this computer doesn't have it.
    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError>;

    /// Keeps the key of a workspace, replacing any earlier one.
    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError>;
}

/// The OS keychain: the macOS Keychain, the Secret Service on Linux, the
/// Windows Credential Manager. One entry per workspace, named
/// `workspace-<id>` under the service `Atelier`.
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

impl KeyVault for SystemKeyVault {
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
}

/// Keys in memory, for tests.
#[derive(Debug, Default)]
pub struct MemoryKeyVault {
    keys: HashMap<WorkspaceId, WorkspaceKey>,
}

impl KeyVault for MemoryKeyVault {
    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        Ok(self.keys.get(&workspace_id).cloned())
    }

    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError> {
        self.keys.insert(workspace_id, key.clone());
        Ok(())
    }
}

/// **Not secure: for development and automated tests only.** Keeps each
/// key in a plain file of `folder` (`insecure-key-<id>`), so the app can be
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
}

impl KeyVault for InsecureFileKeyVault {
    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        match std::fs::read(self.key_path(workspace_id)) {
            Ok(bytes) => WorkspaceKey::from_bytes(&Zeroizing::new(bytes)).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(KeyError::Vault(error.to_string())),
        }
    }

    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError> {
        std::fs::create_dir_all(&self.folder)
            .map_err(|error| KeyError::Vault(error.to_string()))?;
        std::fs::write(self.key_path(workspace_id), key.as_bytes())
            .map_err(|error| KeyError::Vault(error.to_string()))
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
}
