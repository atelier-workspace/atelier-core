//! The sync with the workspace's other devices, for the iPad app (ADR 0083,
//! ADR 0099).
//!
//! `atelier-sync` does the work, on threads of its own. It asks for the
//! workspace, which lives on the core thread: each event wakes that thread
//! ([`Waker`](crate::core_thread::Waker)), which answers between two calls
//! of the app. The app tells what it saw on the network with the system's
//! Bonjour, and hears what changed through its [`SyncListener`].

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use atelier_core::{SyncDevice, SyncDeviceId, SyncPacketError};
use atelier_sync::{
    Announcement, AtelierEvent, AtelierSync, DeviceAddress, DeviceId, PairingRequest, Refusal,
    SERVICE_NAME, SyncEvent,
};

use crate::core_thread::{CoreState, Waker};
use crate::{AtelierWorkspace, FfiError};

/// What the app announces with Bonjour, so that the other devices find this
/// one.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SyncAnnouncement {
    /// The service's type, `_atelier-sync._udp`: also the one to browse.
    pub service_type: String,
    /// The service's name.
    pub name: String,
    /// Its port.
    pub port: u16,
}

impl From<&Announcement> for SyncAnnouncement {
    fn from(announcement: &Announcement) -> Self {
        Self {
            service_type: format!("_{SERVICE_NAME}._udp"),
            name: announcement.name.clone(),
            port: announcement.port,
        }
    }
}

/// Where the sync stands.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum SyncState {
    /// It isn't running.
    Off,
    /// It runs, and no other device is around.
    Looking,
    /// Connected to a device, nothing on its way.
    Synced,
    /// Changes or a file are on their way.
    Syncing,
    /// This device was removed from the workspace: it doesn't sync any more.
    Removed,
    /// Another device has a newer Atelier: this one must be updated.
    NeedsUpdateHere,
    /// Another device has an older Atelier: it must be updated.
    NeedsUpdateThere,
}

/// A device of the workspace.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SyncDeviceInfo {
    /// Its id.
    pub id: String,
    /// Its name, empty until it gave itself one.
    pub name: String,
    /// Whether it is this one.
    pub is_this_device: bool,
    /// Whether it is connected now.
    pub is_connected: bool,
    /// When it was last connected, in seconds since 1970 (UTC).
    pub last_seen: Option<u64>,
}

/// Where the sync stands, and with whom.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SyncStatus {
    /// Where it stands.
    pub state: SyncState,
    /// The workspace's devices, by name, without the removed ones.
    pub devices: Vec<SyncDeviceInfo>,
}

/// What another device changed.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ReceivedDocuments {
    /// Whether the whiteboard shown changed: its elements, scenes and
    /// strokes are to be read again. If it was deleted, those calls fail:
    /// the app opens another.
    pub open_board_changed: bool,
    /// The documents changed or deleted: the sidebar's tree is to be read
    /// again.
    pub documents: Vec<String>,
}

/// What the app hears of the sync. Called on the core's thread: an
/// implementation returns at once, and never calls the workspace from
/// there (the call would wait for itself).
#[uniffi::export(with_foreign)]
pub trait SyncListener: Send + Sync {
    /// Where the sync stands changed.
    fn status_changed(&self, status: SyncStatus);

    /// Changes of another device were merged, and saved.
    fn changes_received(&self, received: ReceivedDocuments);

    /// The workspaces of the atelier, their names or their places changed: read
    /// [`AtelierWorkspace::workspaces`] again. The one open may have been
    /// deleted by another device: the app opens another then.
    fn atelier_changed(&self);

    /// The workspace `id` was to be [offloaded](AtelierWorkspace::offload):
    /// it is gone from this iPad (`done`), or stays, the other device having
    /// left first.
    fn offload_ended(&self, id: String, done: bool);

    /// Another device deleted a workspace while this iPad held changes
    /// nobody else has: they are in a new workspace called `name`.
    fn changes_kept_as(&self, name: String);

    /// The recovery phrase was changed on another device: this iPad took the
    /// new one, and stopped syncing. The app starts the sync again, and says
    /// that the words written down before are of no use any more.
    fn phrase_changed(&self);

    /// A device without the atelier asks for it: show its name and the
    /// code, then answer with
    /// [`AtelierWorkspace::answer_pairing`].
    fn pairing_requested(&self, id: String, device_name: String, code: String);

    /// The request of the device `id` is over: stop showing it.
    fn pairing_ended(&self, id: String);
}

/// The sync while it is on, held by the core thread.
pub(crate) struct SyncRun {
    pub(crate) sync: AtelierSync,
    listener: Arc<dyn SyncListener>,
    connected: Vec<DeviceId>,
    /// How many transfers are on their way, by device.
    transferring: HashMap<DeviceId, usize>,
    /// The device a refusal asks the user to do something about.
    refused: Option<SyncState>,
    /// The workspace's revision when the other devices were last told of a
    /// save.
    told_revision: u64,
    /// The last status the listener got.
    told_status: Option<SyncStatus>,
    /// The pairing requests waiting for the user, by device id.
    pairing: HashMap<String, PairingRequest>,
}

impl SyncRun {
    /// Starts the sync of the atelier. `Ok(None)` if this device was removed
    /// from it.
    fn start(
        state: &mut CoreState,
        device_name: &str,
        listener: Arc<dyn SyncListener>,
        waker: Waker,
    ) -> Result<Option<SyncAnnouncement>, FfiError> {
        // The one before says goodbye first: it has the same id.
        state.sync = None;
        let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
        // The app finds the devices itself: iOS keeps mDNS to its Bonjour.
        let sync = AtelierSync::start(
            atelier,
            state.open.is_some().then_some(&state.workspace),
            device_name,
            &mut state.vault,
            false,
            move || waker.wake(),
        )
        .map_err(|error| FfiError::Store {
            message: error.to_string(),
        })?;
        let announcement = sync.announcement().map(Into::into);
        state.sync = Some(SyncRun {
            sync,
            listener,
            connected: Vec::new(),
            transferring: HashMap::new(),
            refused: None,
            told_revision: state.workspace.revision(),
            told_status: None,
            pairing: HashMap::new(),
        });
        Ok(announcement)
    }

    /// After each call of the app, and each event of the service: answers
    /// the service, tells the other devices of a save, and the app of what
    /// changed.
    ///
    /// During a drag, the events wait for its end: merging another device's
    /// changes halfway would move what is under the finger.
    pub(crate) fn catch_up(state: &mut CoreState) {
        if state.moving.is_some() {
            return;
        }
        // Taken out while it works on the workspace.
        let Some(mut run) = state.sync.take() else {
            return;
        };
        let revision = state.workspace.revision();
        if revision != run.told_revision && !state.workspace.has_unsaved_changes() {
            run.told_revision = revision;
            run.sync.changes_saved();
        }
        while let Some(event) = run.next_event(state) {
            if let AtelierEvent::NewKey(new_key) = event {
                let taken = state
                    .atelier
                    .as_mut()
                    .map(|atelier| atelier.take_new_key(&new_key, &mut state.vault));
                if let Some(Ok(())) = taken {
                    // Still on the former key: it ends here.
                    let listener = run.listener.clone();
                    drop(run);
                    return listener.phrase_changed();
                }
                // Given again at the next connection.
                continue;
            }
            run.take_event(state, event);
        }
        run.tell_status(state);
        state.sync = Some(run);
    }

    fn next_event(&mut self, state: &mut CoreState) -> Option<AtelierEvent> {
        let open = state.open.is_some().then_some(&mut state.workspace);
        self.sync.next_event(state.atelier.as_mut()?, open)
    }

    fn take_event(&mut self, state: &CoreState, event: AtelierEvent) {
        match event {
            AtelierEvent::Changes(received) => {
                // The other device holds what it sent: nothing to tell.
                self.told_revision = state.workspace.revision();
                let documents = || {
                    received
                        .saved_documents
                        .iter()
                        .chain(&received.removed_documents)
                };
                self.listener.changes_received(ReceivedDocuments {
                    open_board_changed: documents().any(|id| Some(*id) == state.board_id),
                    documents: documents().map(|id| id.0.to_string()).collect(),
                });
            }
            AtelierEvent::Asset(_) => self.told_revision = state.workspace.revision(),
            AtelierEvent::AtelierChanged | AtelierEvent::BackgroundChanged(_) => {
                self.listener.atelier_changed();
            }
            AtelierEvent::Offloaded(id) => {
                self.listener.offload_ended(id.0.to_string(), true);
                self.listener.atelier_changed();
            }
            AtelierEvent::OffloadStopped(id) => {
                self.listener.offload_ended(id.0.to_string(), false);
            }
            AtelierEvent::KeptAsNew(_, name) => {
                self.listener.changes_kept_as(name);
                self.listener.atelier_changed();
            }
            AtelierEvent::Removed => {
                self.connected.clear();
                self.transferring.clear();
            }
            AtelierEvent::Service(event) => self.take_service_event(event),
            // Tried again at the next exchange; the new key was taken by
            // `catch_up`.
            AtelierEvent::Failed(_) | AtelierEvent::NewKey(_) => {}
        }
    }

    fn take_service_event(&mut self, event: SyncEvent) {
        match event {
            SyncEvent::Connected(device) => {
                self.connected.push(device);
                self.refused = None;
                // Workspaces it holds can be offloaded now.
                self.listener.atelier_changed();
            }
            SyncEvent::Disconnected(device) => {
                self.connected.retain(|connected| *connected != device);
                self.transferring.remove(&device);
                self.listener.atelier_changed();
            }
            SyncEvent::Transferring { device, .. } => {
                *self.transferring.entry(device).or_default() += 1;
            }
            SyncEvent::Transferred { device, .. } => {
                if let Some(count) = self.transferring.get_mut(&device) {
                    *count = count.saturating_sub(1);
                }
            }
            SyncEvent::Refused { refusal, .. } => {
                // Another atelier's device nearby is the usual case, not a
                // problem (ADR 0088).
                self.refused = match refusal {
                    Refusal::Packet(SyncPacketError::NewerLayout(_)) => {
                        Some(SyncState::NeedsUpdateHere)
                    }
                    Refusal::Packet(SyncPacketError::OlderLayout(_)) => {
                        Some(SyncState::NeedsUpdateThere)
                    }
                    _ => self.refused.take(),
                };
            }
            SyncEvent::PairingRequest(request) => {
                let id = request.device.sync_id().to_hex();
                self.listener.pairing_requested(
                    id.clone(),
                    request.device_name.clone(),
                    request.code.clone(),
                );
                self.pairing.insert(id, request);
            }
            SyncEvent::PairingEnded(device) => {
                let id = device.sync_id().to_hex();
                self.pairing.remove(&id);
                self.listener.pairing_ended(id);
            }
            // Only a device joining is told which atelier it is, and
            // `AtelierSync` keeps the others.
            SyncEvent::WorkspaceFound { .. }
            | SyncEvent::Request { .. }
            | SyncEvent::KeptElsewhere { .. }
            | SyncEvent::NewKey { .. }
            | SyncEvent::ThisDeviceRemoved => {}
        }
    }

    fn status(&self, listed: Vec<SyncDevice>) -> SyncStatus {
        let state = if self.sync.is_removed() {
            SyncState::Removed
        } else if self.transferring.values().any(|count| *count > 0) {
            SyncState::Syncing
        } else if !self.connected.is_empty() {
            SyncState::Synced
        } else {
            self.refused.clone().unwrap_or(SyncState::Looking)
        };
        let devices = listed
            .into_iter()
            .filter(|device| !device.removed)
            .map(|device| SyncDeviceInfo {
                id: device.id.to_hex(),
                is_this_device: device.id == self.sync.this_device(),
                is_connected: self
                    .connected
                    .iter()
                    .any(|connected| connected.sync_id() == device.id),
                name: device.name,
                last_seen: device.last_seen,
            })
            .collect();
        SyncStatus { state, devices }
    }

    /// Tells the listener where the sync stands, if that changed.
    fn tell_status(&mut self, state: &CoreState) {
        let Some(Ok(listed)) = state
            .atelier
            .as_ref()
            .map(|atelier| atelier.keyring().sync_devices())
        else {
            return;
        };
        let status = self.status(listed);
        if self.told_status.as_ref() != Some(&status) {
            self.told_status = Some(status.clone());
            self.listener.status_changed(status);
        }
    }
}

impl CoreState {
    /// Tells the sync which workspace was just opened.
    pub(crate) fn sync_opened(&mut self) -> Result<(), FfiError> {
        if let (Some(run), Some(atelier)) = (&mut self.sync, &mut self.atelier) {
            run.told_revision = self.workspace.revision();
            if self.open.is_some() {
                run.sync.opened(atelier, &self.workspace)?;
            }
        }
        Ok(())
    }
}

/// The device of the atelier's list whose id is written `id`.
fn listed_device(state: &CoreState, id: &str) -> Result<SyncDeviceId, FfiError> {
    state
        .atelier
        .as_ref()
        .ok_or(FfiError::NoAtelier)?
        .keyring()
        .sync_devices()?
        .into_iter()
        .find(|device| !device.removed && device.id.to_hex() == id)
        .map(|device| device.id)
        .ok_or_else(|| FfiError::Unsupported {
            message: "this device is not in the list".to_string(),
        })
}

/// The sockets of a device found by the app: the addresses it can read.
pub(crate) fn sockets(addresses: &[String], port: u16) -> Vec<SocketAddr> {
    addresses
        .iter()
        .filter_map(|address| address.parse::<IpAddr>().ok())
        .map(|address| SocketAddr::new(address, port))
        .collect()
}

#[uniffi::export]
impl AtelierWorkspace {
    /// Starts syncing with the workspace's other devices on the local
    /// network; again after [`stop_sync`](Self::stop_sync) (the app left the
    /// foreground: iOS closes its sockets). This device is named
    /// `device_name` the first time.
    ///
    /// Returns what to announce with Bonjour, `None` if there is nothing to:
    /// this device was removed from the workspace.
    pub fn start_sync(
        &self,
        device_name: String,
        listener: Arc<dyn SyncListener>,
    ) -> Result<Option<SyncAnnouncement>, FfiError> {
        let waker = self.core.waker();
        self.core
            .run(move |state| SyncRun::start(state, &device_name, listener, waker))?
    }

    /// The user's answer to the pairing request of the device `id`
    /// ([`SyncListener::pairing_requested`]): gives it the workspace, or
    /// refuses. A request that is over does nothing.
    pub fn answer_pairing(&self, id: String, allow: bool) -> Result<(), FfiError> {
        self.core.run(move |state| {
            let request = state.sync.as_mut().and_then(|run| run.pairing.remove(&id));
            match request {
                Some(request) if allow => {
                    let atelier = state.atelier.as_ref().ok_or(FfiError::NoAtelier)?;
                    Ok(request.allow(atelier.keyring())?)
                }
                Some(request) => {
                    request.refuse();
                    Ok(())
                }
                None => Ok(()),
            }
        })?
    }

    /// Names the device `id` of the workspace's list, this one or another;
    /// every device then shows that name. An empty name changes nothing.
    ///
    /// Fails with [`FfiError::Unsupported`] for a device that isn't listed.
    pub fn rename_sync_device(&self, id: String, name: String) -> Result<(), FfiError> {
        self.core.run(move |state| {
            let device = listed_device(state, &id)?;
            let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
            atelier.keyring_mut().name_sync_device(device, &name)?;
            state.atelier_changed()
        })?
    }

    /// Removes the device `id` from the workspace: no device syncs with it
    /// any more. It keeps its copy, and can ask to sync again
    /// ([`AtelierWorkspace::join_atelier`]).
    ///
    /// Fails with [`FfiError::Unsupported`] for a device that isn't listed,
    /// or for this one.
    pub fn remove_sync_device(&self, id: String) -> Result<(), FfiError> {
        self.core.run(move |state| {
            let device = listed_device(state, &id)?;
            if state
                .sync
                .as_ref()
                .is_some_and(|run| run.sync.this_device() == device)
            {
                return Err(FfiError::Unsupported {
                    message: "a device can't remove itself".to_string(),
                });
            }
            let atelier = state.atelier.as_mut().ok_or(FfiError::NoAtelier)?;
            atelier.keyring_mut().remove_sync_device(device)?;
            state.atelier_changed()
        })?
    }

    /// Stops syncing. The other devices are told, and the listener hears
    /// nothing more.
    pub fn stop_sync(&self) -> Result<(), FfiError> {
        self.core.run(|state| state.sync = None)
    }

    /// Tells the sync that Bonjour found the service `name` at `addresses`
    /// (IPv4 or IPv6, as text) and `port`. Does nothing for this device's
    /// own service, or while the sync is off.
    pub fn device_found(
        &self,
        name: String,
        addresses: Vec<String>,
        port: u16,
    ) -> Result<(), FfiError> {
        self.core.run(move |state| {
            let service = state.sync.as_ref().and_then(|run| run.sync.service());
            if let Some(service) = service
                && let Some(device) = DeviceAddress::announced(&name, sockets(&addresses, port))
            {
                service.found(&device);
            }
        })
    }

    /// Tells the sync that the service `name` left the network.
    pub fn device_lost(&self, name: String) -> Result<(), FfiError> {
        self.core.run(move |state| {
            if let Some(service) = state.sync.as_ref().and_then(|run| run.sync.service()) {
                service.lost(&name);
            }
        })
    }

    /// Where the sync stands.
    pub fn sync_status(&self) -> Result<SyncStatus, FfiError> {
        self.core.run(|state| {
            let atelier = state.atelier.as_ref().ok_or(FfiError::NoAtelier)?;
            Ok(match &state.sync {
                Some(run) => run.status(atelier.keyring().sync_devices()?),
                None => SyncStatus {
                    state: SyncState::Off,
                    devices: Vec::new(),
                },
            })
        })?
    }
}
