//! Getting a workspace from another device without typing its recovery
//! phrase, from the iPad. The other side, asked by a device, is in [`sync`].
//!
//! 1. [`PairingJoin::start`] looks for devices: the app browses with
//!    Bonjour (it announces nothing) and passes what it finds.
//! 2. Each event of [`next_update`](PairingJoin::next_update) is shown: the
//!    devices found, then, once one was [asked](PairingJoin::ask), the code.
//! 3. Once the other device allowed it, and the user here said the codes
//!    match, [`confirm`](PairingJoin::confirm) makes the workspace; its sync
//!    then brings the documents, as after joining with the phrase.
//!
//! A device removed from a workspace it still holds asks the same way, then
//! [`rejoin`](PairingJoin::rejoin)s it, keeping its copy.
//!
//! [`sync`]: crate::sync

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use atelier_core::{
    DeviceSyncSecret, KeyVault, OpenedFolder, open_workspace_folder, workspace_summary,
};
use atelier_sync::{DeviceAddress, DeviceId, PairingEvent, PairingGrant, PairingSearch};

use crate::core_thread::CoreThread;
use crate::join::JoinListener;
use crate::sync::sockets;
use crate::vault::{ForeignKeyVault, SecretStore};
use crate::workspace::opened_state;
use crate::{AtelierWorkspace, FfiError};

/// What happened while pairing.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PairingUpdate {
    /// A device to offer.
    Found {
        /// Its id, for [`PairingJoin::ask`].
        id: String,
        /// Its name, as it gives it.
        name: String,
    },
    /// A device offered left.
    Lost {
        /// Its id.
        id: String,
    },
    /// The device asked shows these digits: show them here too.
    Code {
        /// Six digits.
        code: String,
    },
    /// It was allowed: once the user here said the codes match, call
    /// [`PairingJoin::confirm`].
    Allowed,
    /// The other device said no, or is busy.
    Refused,
    /// The exchange broke off: ask again.
    Failed,
}

/// A search for a device that gives its workspace.
#[derive(uniffi::Object)]
pub struct PairingJoin {
    secrets: Arc<dyn SecretStore>,
    state: Mutex<State>,
}

struct State {
    search: PairingSearch,
    /// The devices listed, to ask one by its id.
    listed: Vec<(String, DeviceId)>,
    /// What an allowed request gave, until it is used.
    grant: Option<PairingGrant>,
}

#[uniffi::export]
impl PairingJoin {
    /// Starts looking. `listener` is told to read
    /// [`next_update`](Self::next_update).
    #[uniffi::constructor]
    pub fn start(
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn JoinListener>,
    ) -> Result<Arc<Self>, FfiError> {
        let search = PairingSearch::start(false, move || listener.something_happened()).map_err(
            |error| FfiError::Store {
                message: error.to_string(),
            },
        )?;
        Ok(Arc::new(Self {
            secrets,
            state: Mutex::new(State {
                search,
                listed: Vec::new(),
                grant: None,
            }),
        }))
    }

    /// Bonjour found the service `name`: see
    /// [`AtelierWorkspace::device_found`].
    pub fn device_found(&self, name: String, addresses: Vec<String>, port: u16) {
        if let Some(device) = DeviceAddress::announced(&name, sockets(&addresses, port)) {
            self.lock().search.found(&device);
        }
    }

    /// The service `name` left the network.
    pub fn device_lost(&self, name: String) {
        self.lock().search.lost(&name);
    }

    /// The next thing that happened, `nil` once all were read.
    pub fn next_update(&self) -> Option<PairingUpdate> {
        let mut state = self.lock();
        let update = match state.search.try_event()? {
            PairingEvent::Found {
                device,
                device_name,
            } => {
                let id = device.sync_id().to_hex();
                state.listed.retain(|(listed, _)| *listed != id);
                state.listed.push((id.clone(), device));
                PairingUpdate::Found {
                    id,
                    name: device_name,
                }
            }
            PairingEvent::Lost(device) => {
                let id = device.sync_id().to_hex();
                state.listed.retain(|(listed, _)| *listed != id);
                PairingUpdate::Lost { id }
            }
            PairingEvent::Code(code) => PairingUpdate::Code { code },
            PairingEvent::Granted(grant) => {
                state.grant = Some(grant);
                PairingUpdate::Allowed
            }
            PairingEvent::Refused => PairingUpdate::Refused,
            PairingEvent::Failed => PairingUpdate::Failed,
        };
        Some(update)
    }

    /// Asks the listed device `id` for its workspace, introducing this one
    /// as `own_name`.
    pub fn ask(&self, id: String, own_name: String) {
        let mut state = self.lock();
        state.grant = None;
        let device = state.listed.iter().find(|(listed, _)| *listed == id);
        if let Some((_, device)) = device {
            state.search.ask(*device, &own_name);
        }
    }

    /// Makes the workspace that was given in the empty `folder`, and opens
    /// it, still empty.
    ///
    /// Fails with [`FfiError::AlreadyHere`] if one of `other_folders` holds
    /// it, and with [`FfiError::Unsupported`] if nothing was given or
    /// `folder` isn't empty.
    pub fn confirm(
        &self,
        folder: String,
        other_folders: Vec<String>,
    ) -> Result<Arc<AtelierWorkspace>, FfiError> {
        let grant = self.take_grant()?;
        let mut vault = ForeignKeyVault::new(self.secrets.clone());
        for other in other_folders {
            let summary = workspace_summary(&PathBuf::from(&other), &vault)?;
            if summary.is_some_and(|summary| summary.workspace_id == grant.workspace_id) {
                return Err(FfiError::AlreadyHere { folder: other });
            }
        }
        let OpenedFolder::New(new_workspace) =
            open_workspace_folder(&PathBuf::from(folder), &mut vault)?
        else {
            return Err(FfiError::Unsupported {
                message: "a workspace can only be joined in an empty folder".to_string(),
            });
        };
        let mut joining = new_workspace.join_with_key(grant.key)?;
        let core = CoreThread::start(move || {
            let workspace = joining.create(grant.workspace_id, &mut vault)?;
            Ok(opened_state(workspace, None, &mut vault))
        })?;
        Ok(Arc::new(AtelierWorkspace { core }))
    }

    /// Lets `workspace`, removed earlier from its devices, sync again, as a
    /// new device: the one given must be the same workspace. The app then
    /// starts its sync.
    ///
    /// Fails with [`FfiError::Unsupported`] if nothing was given, or another
    /// workspace.
    pub fn rejoin(&self, workspace: Arc<AtelierWorkspace>) -> Result<(), FfiError> {
        let grant = self.take_grant()?;
        let mut vault = ForeignKeyVault::new(self.secrets.clone());
        workspace.core.run(move |state| {
            state.sync = None;
            let held = state.workspace.key_to_give()?.map(|(id, _)| id);
            if held != Some(grant.workspace_id) {
                return Err(FfiError::Unsupported {
                    message: "the other device gave another workspace".to_string(),
                });
            }
            vault.store_sync_secret(grant.workspace_id, &DeviceSyncSecret::generate()?)?;
            Ok(())
        })?
    }
}

impl PairingJoin {
    fn take_grant(&self) -> Result<PairingGrant, FfiError> {
        self.lock()
            .grant
            .take()
            .ok_or_else(|| FfiError::Unsupported {
                message: "no device gave a workspace".to_string(),
            })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic halfway leaves a list that is at worst out of date.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
