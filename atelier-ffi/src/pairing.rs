//! Joining another device's atelier without typing its recovery phrase,
//! from the iPad. The other side, asked by a device, is in [`sync`].
//!
//! 1. [`PairingJoin::start`] looks for devices: the app browses with
//!    Bonjour (it announces nothing) and passes what it finds.
//! 2. Each event of [`next_update`](PairingJoin::next_update) is shown: the
//!    devices found, then, once one was [asked](PairingJoin::ask), the code.
//! 3. Once the other device allowed it, and the user here said the codes
//!    match, [`grant`](PairingJoin::grant) gives what joins the atelier.
//!
//! [`sync`]: crate::sync

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use atelier_sync::{DeviceAddress, DeviceId, PairingEvent, PairingGrant, PairingSearch};

#[cfg(doc)]
use crate::AtelierWorkspace;
use crate::FfiError;
use crate::atelier::{AtelierGrant, JoinListener};
use crate::sync::sockets;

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
    /// [`PairingJoin::grant`].
    Allowed,
    /// The other device said no, or is busy.
    Refused,
    /// The exchange broke off: ask again.
    Failed,
}

/// A search for a device that gives its atelier.
#[derive(uniffi::Object)]
pub struct PairingJoin {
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
    pub fn start(listener: Arc<dyn JoinListener>) -> Result<Arc<Self>, FfiError> {
        let search = PairingSearch::start(false, move || listener.something_happened()).map_err(
            |error| FfiError::Store {
                message: error.to_string(),
            },
        )?;
        Ok(Arc::new(Self {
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

    /// Asks the listed device `id` for its atelier, introducing this one
    /// as `own_name`.
    pub fn ask(&self, id: String, own_name: String) {
        let mut state = self.lock();
        state.grant = None;
        let device = state.listed.iter().find(|(listed, _)| *listed == id);
        if let Some((_, device)) = device {
            state.search.ask(*device, &own_name);
        }
    }

    /// What the device asked gave, once the user here said the codes match:
    /// see [`AtelierWorkspace::join`] and
    /// [`AtelierWorkspace::join_atelier`]. `None` if nothing was given.
    pub fn grant(&self) -> Option<Arc<AtelierGrant>> {
        let grant = self.lock().grant.take()?;
        Some(AtelierGrant::new(grant.workspace_id, grant.key))
    }
}

impl PairingJoin {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic halfway leaves a list that is at worst out of date.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
