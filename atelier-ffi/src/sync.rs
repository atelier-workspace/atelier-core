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
use std::time::{SystemTime, UNIX_EPOCH};

use atelier_core::{StoreError, SyncDevice, SyncDeviceId, SyncPacketError, Workspace, WorkspaceId};
use atelier_sync::{
    Announcement, Answered, DeviceAddress, DeviceId, PairingRequest, Refusal, SERVICE_NAME,
    SyncConfig, SyncEvent, SyncRole, SyncService,
};

use crate::core_thread::{CoreState, Waker};
use crate::vault::{ForeignKeyVault, SecretStore};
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

    /// A device without the workspace asks for it: show its name and the
    /// code, then answer with
    /// [`AtelierWorkspace::answer_pairing`].
    fn pairing_requested(&self, id: String, device_name: String, code: String);

    /// The request of the device `id` is over: stop showing it.
    fn pairing_ended(&self, id: String);
}

/// The sync while it is on, held by the core thread.
pub(crate) struct SyncRun {
    /// `None` once this device was removed: nothing syncs any more.
    service: Option<SyncService>,
    /// The workspace synced.
    workspace: WorkspaceId,
    this_device: SyncDeviceId,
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
    /// Starts the sync of the workspace. `Ok(None)` if it doesn't sync, or
    /// if this device was removed from it.
    fn start(
        state: &mut CoreState,
        device_name: &str,
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn SyncListener>,
        waker: Waker,
    ) -> Result<Option<SyncAnnouncement>, FfiError> {
        // The one before says goodbye first: it has the same id.
        state.sync = None;
        let workspace = &mut state.workspace;
        let mut vault = ForeignKeyVault::new(secrets);
        // The app finds the devices itself: iOS keeps mDNS to its Bonjour.
        let Some(config) = SyncConfig::for_workspace(workspace, &mut vault, false)? else {
            return Ok(None);
        };
        let this_device = config.this_device();
        let SyncRole::Member(workspace_id) = config.role else {
            return Ok(None);
        };
        let service = if workspace.is_sync_device_removed(this_device)? {
            None
        } else {
            let is_named = workspace
                .sync_devices()?
                .iter()
                .any(|device| device.id == this_device && !device.name.is_empty());
            if !is_named {
                workspace.name_sync_device(this_device, device_name)?;
            }
            let service =
                SyncService::start_waking(config, move || waker.wake()).map_err(|error| {
                    FfiError::Store {
                        message: error.to_string(),
                    }
                })?;
            // Other devices may ask this one for the workspace while it
            // syncs.
            let own_name = workspace
                .sync_devices()?
                .into_iter()
                .find(|device| device.id == this_device)
                .map_or_else(|| device_name.to_string(), |device| device.name);
            service.accept_pairing(Some(&own_name));
            Some(service)
        };
        let announcement = service
            .as_ref()
            .map(|service| service.announcement().into());
        state.sync = Some(SyncRun {
            service,
            workspace: workspace_id,
            this_device,
            listener,
            connected: Vec::new(),
            transferring: HashMap::new(),
            refused: None,
            told_revision: workspace.revision(),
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
            if let Some(service) = &run.service {
                service.changes_saved(run.workspace);
            }
        }
        // The next event, not all of them at once: an event can end the
        // service.
        while let Some(event) = run.service.as_ref().and_then(SyncService::try_event) {
            // What fails here is tried again at the next exchange: the
            // service only learns that the workspace couldn't answer.
            let _ = run.take_event(state, event);
        }
        run.tell_status(state);
        state.sync = Some(run);
    }

    fn take_event(&mut self, state: &mut CoreState, event: SyncEvent) -> Result<(), StoreError> {
        let workspace = &mut state.workspace;
        match event {
            SyncEvent::Request { request, .. } => {
                if let Answered::Changes(received) = request.answer(workspace)?
                    && !received.is_empty()
                {
                    // The other device holds what it sent: nothing to tell.
                    self.told_revision = workspace.revision();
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
                    self.apply_removals(workspace.sync_devices()?);
                }
            }
            SyncEvent::Connected(device) => {
                self.connected.push(device);
                self.refused = None;
                workspace.sync_device_seen(device.sync_id(), seconds_since_1970())?;
            }
            SyncEvent::Disconnected(device) => {
                self.connected.retain(|connected| *connected != device);
                self.transferring.remove(&device);
                workspace.sync_device_seen(device.sync_id(), seconds_since_1970())?;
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
                // Another workspace's device nearby is the usual case, not
                // a problem (ADR 0088).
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
            SyncEvent::ThisDeviceRemoved => {
                self.stop();
                workspace.remove_sync_device(self.this_device)?;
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
            // Only a device joining is told which workspace it is, and
            // nothing is offloaded here.
            SyncEvent::WorkspaceFound { .. } | SyncEvent::KeptElsewhere { .. } => {}
        }
        Ok(())
    }

    /// The app renamed or removed `changed`: the other devices are told,
    /// and the listener.
    fn devices_changed(
        &mut self,
        workspace: &Workspace,
        changed: SyncDeviceId,
    ) -> Result<(), FfiError> {
        let listed = workspace.sync_devices()?;
        let own_name = listed
            .iter()
            .find(|device| device.id == self.this_device)
            .map(|device| device.name.clone());
        if let Some(service) = &self.service {
            if changed == self.this_device {
                service.accept_pairing(own_name.as_deref());
            }
            service.changes_saved(self.workspace);
        }
        self.apply_removals(listed);
        self.tell_status_of(workspace);
        Ok(())
    }

    /// Lets go of the devices `listed` as removed, or stops if this one is.
    fn apply_removals(&mut self, listed: Vec<SyncDevice>) {
        for device in listed.iter().filter(|device| device.removed) {
            if device.id == self.this_device {
                return self.stop();
            }
            if let Some(service) = &self.service {
                service.remove(device.id);
            }
        }
    }

    fn stop(&mut self) {
        self.service = None;
        self.connected.clear();
        self.transferring.clear();
    }

    fn status(&self, listed: Vec<SyncDevice>) -> SyncStatus {
        let state = if self.service.is_none() {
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
                is_this_device: device.id == self.this_device,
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
        self.tell_status_of(&state.workspace);
    }

    fn tell_status_of(&mut self, workspace: &Workspace) {
        let Ok(listed) = workspace.sync_devices() else {
            return;
        };
        let status = self.status(listed);
        if self.told_status.as_ref() != Some(&status) {
            self.told_status = Some(status.clone());
            self.listener.status_changed(status);
        }
    }
}

/// The device of the workspace's list whose id is written `id`.
fn listed_device(state: &CoreState, id: &str) -> Result<SyncDeviceId, FfiError> {
    state
        .workspace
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

fn seconds_since_1970() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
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
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn SyncListener>,
    ) -> Result<Option<SyncAnnouncement>, FfiError> {
        let waker = self.core.waker();
        self.core
            .run(move |state| SyncRun::start(state, &device_name, secrets, listener, waker))?
    }

    /// The user's answer to the pairing request of the device `id`
    /// ([`SyncListener::pairing_requested`]): gives it the workspace, or
    /// refuses. A request that is over does nothing.
    pub fn answer_pairing(&self, id: String, allow: bool) -> Result<(), FfiError> {
        self.core.run(move |state| {
            let request = state.sync.as_mut().and_then(|run| run.pairing.remove(&id));
            match request {
                Some(request) if allow => request.allow(&state.workspace),
                Some(request) => {
                    request.refuse();
                    Ok(())
                }
                None => Ok(()),
            }
        })??;
        Ok(())
    }

    /// Names the device `id` of the workspace's list, this one or another;
    /// every device then shows that name. An empty name changes nothing.
    ///
    /// Fails with [`FfiError::Unsupported`] for a device that isn't listed.
    pub fn rename_sync_device(&self, id: String, name: String) -> Result<(), FfiError> {
        self.core.run(move |state| {
            let device = listed_device(state, &id)?;
            if state.workspace.name_sync_device(device, &name)?
                && let Some(run) = state.sync.as_mut()
            {
                run.devices_changed(&state.workspace, device)?;
            }
            Ok(())
        })?
    }

    /// Removes the device `id` from the workspace: no device syncs with it
    /// any more. It keeps its copy, and can ask to sync again
    /// ([`PairingJoin::rejoin`](crate::PairingJoin::rejoin)).
    ///
    /// Fails with [`FfiError::Unsupported`] for a device that isn't listed,
    /// or for this one.
    pub fn remove_sync_device(&self, id: String) -> Result<(), FfiError> {
        self.core.run(move |state| {
            let device = listed_device(state, &id)?;
            if state
                .sync
                .as_ref()
                .is_some_and(|run| run.this_device == device)
            {
                return Err(FfiError::Unsupported {
                    message: "a device can't remove itself".to_string(),
                });
            }
            state.workspace.remove_sync_device(device)?;
            if let Some(run) = state.sync.as_mut() {
                run.devices_changed(&state.workspace, device)?;
            }
            Ok(())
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
            let service = state.sync.as_ref().and_then(|run| run.service.as_ref());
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
            if let Some(service) = state.sync.as_ref().and_then(|run| run.service.as_ref()) {
                service.lost(&name);
            }
        })
    }

    /// Where the sync stands.
    pub fn sync_status(&self) -> Result<SyncStatus, FfiError> {
        self.core.run(|state| {
            Ok(match &state.sync {
                Some(run) => run.status(state.workspace.sync_devices()?),
                None => SyncStatus {
                    state: SyncState::Off,
                    devices: Vec::new(),
                },
            })
        })?
    }

    /// Whether the workspace, joined from another device, still waits for
    /// its first documents (ADR 0086).
    pub fn is_waiting_for_documents(&self) -> Result<bool, FfiError> {
        self.core
            .run(|state| Ok(state.workspace.is_waiting_for_its_pages()?))?
    }
}
