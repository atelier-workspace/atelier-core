//! The workspace keys on iOS: kept in the Keychain by Swift, used by the
//! core through its `KeyVault` trait.
//!
//! The core's `SystemKeyVault` goes through the `keyring` crate, whose
//! default store fails on iOS ("must be macOS, Windows…"). Instead of
//! changing the core, the app implements a tiny [`SecretStore`] in Swift
//! (Security framework, `kSecClassGenericPassword`), and
//! [`ForeignKeyVault`] adapts it to the core's trait. The entries have the
//! same names as on the desktop: `workspace-<id>`, `peer-id-<id>`,
//! `sync-secret-<id>`.

use std::sync::Arc;

use atelier_core::{DevicePeerId, DeviceSyncSecret, KeyError, KeyVault, WorkspaceId, WorkspaceKey};

use crate::FfiError;

/// Where the app keeps small secrets (a workspace key, 32 bytes). Implemented
/// in Swift over the iOS Keychain.
///
/// Called from the core's thread, never from the main thread: an
/// implementation must not touch the UI.
#[uniffi::export(with_foreign)]
pub trait SecretStore: Send + Sync {
    /// The secret kept under `account`, `None` if there is none.
    fn read_secret(&self, account: String) -> Result<Option<Vec<u8>>, FfiError>;

    /// Keeps `secret` under `account`, replacing any earlier one.
    fn write_secret(&self, account: String, secret: Vec<u8>) -> Result<(), FfiError>;

    /// Forgets the secret kept under `account`. None kept is not a failure.
    fn delete_secret(&self, account: String) -> Result<(), FfiError>;
}

/// The core's key vault over a [`SecretStore`] written in Swift.
pub(crate) struct ForeignKeyVault {
    secrets: Arc<dyn SecretStore>,
}

impl ForeignKeyVault {
    pub(crate) fn new(secrets: Arc<dyn SecretStore>) -> Self {
        Self { secrets }
    }

    fn read(&self, account: String) -> Result<Option<Vec<u8>>, KeyError> {
        self.secrets
            .read_secret(account)
            .map_err(|error| KeyError::Vault(error.to_string()))
    }

    fn write(&self, account: String, secret: &[u8]) -> Result<(), KeyError> {
        self.secrets
            .write_secret(account, secret.to_vec())
            .map_err(|error| KeyError::Vault(error.to_string()))
    }
}

impl KeyVault for ForeignKeyVault {
    fn forget(&mut self, workspace_id: WorkspaceId) -> Result<(), KeyError> {
        for kept in ["workspace", "peer-id", "sync-secret"] {
            self.secrets
                .delete_secret(format!("{kept}-{}", workspace_id.0))
                .map_err(|error| KeyError::Vault(error.to_string()))?;
        }
        Ok(())
    }

    fn load(&self, workspace_id: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        self.read(format!("workspace-{}", workspace_id.0))?
            .map(|bytes| WorkspaceKey::from_bytes(&bytes))
            .transpose()
    }

    fn store(&mut self, workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<(), KeyError> {
        self.write(format!("workspace-{}", workspace_id.0), key.as_bytes())
    }

    fn load_peer_id(&self, workspace_id: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError> {
        match self.read(format!("peer-id-{}", workspace_id.0))? {
            None => Ok(None),
            Some(bytes) => DevicePeerId::from_bytes(&bytes)
                .map(Some)
                .ok_or_else(|| KeyError::Vault("this device's peer id is damaged".to_string())),
        }
    }

    fn store_peer_id(
        &mut self,
        workspace_id: WorkspaceId,
        peer_id: DevicePeerId,
    ) -> Result<(), KeyError> {
        self.write(format!("peer-id-{}", workspace_id.0), &peer_id.to_bytes())
    }

    fn load_sync_secret(
        &self,
        workspace_id: WorkspaceId,
    ) -> Result<Option<DeviceSyncSecret>, KeyError> {
        self.read(format!("sync-secret-{}", workspace_id.0))?
            .map(|bytes| DeviceSyncSecret::from_bytes(&bytes))
            .transpose()
    }

    fn store_sync_secret(
        &mut self,
        workspace_id: WorkspaceId,
        secret: &DeviceSyncSecret,
    ) -> Result<(), KeyError> {
        self.write(format!("sync-secret-{}", workspace_id.0), secret.as_bytes())
    }
}
