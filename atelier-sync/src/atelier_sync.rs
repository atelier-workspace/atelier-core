//! The sync of a whole atelier on this device (ADR 0106): its keyring, the
//! workspace open in the app, and every other workspace kept here.
//!
//! The app gives [`AtelierSync`] its [`Atelier`] and its open workspace each
//! time it reads the events. The other workspaces live on a thread of their
//! own (`background`): merging a big download there never holds the
//! interface.
//!
//! A workspace the keyring lists and this device doesn't have is downloaded
//! by itself, unless it was offloaded from here.

use std::collections::{HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use atelier_core::{
    Atelier, KeyError, KeyVault, NewKey, ReceivedChanges, StoreError, SyncDeviceId, SyncKeys,
    Workspace, WorkspaceId, WorkspacePlace,
};

use crate::background::{Background, BackgroundEvent};
use crate::service::{
    Announcement, Answered, DeviceAddress, DeviceId, HeldWorkspace, SyncConfig, SyncError,
    SyncEvent, SyncRequest, SyncService, Wake,
};

/// What the app hears of the sync of its atelier.
#[derive(Debug)]
pub enum AtelierEvent {
    /// The open workspace changed.
    Changes(ReceivedChanges),
    /// The open workspace received an asset.
    Asset(atelier_core::AssetId),
    /// The keyring changed: the workspaces, their names, or the devices.
    AtelierChanged,
    /// A workspace kept here, not the open one, changed. The first time, its
    /// pages just arrived: it can be opened.
    BackgroundChanged(WorkspaceId),
    /// A workspace [offloaded](AtelierSync::offload) is no longer here.
    Offloaded(WorkspaceId),
    /// The device that was to keep it left first: the workspace is still
    /// here.
    OffloadStopped(WorkspaceId),
    /// A workspace was deleted by another device while this one held changes
    /// nobody else has: they are in a new workspace, with this name.
    KeptAsNew(WorkspaceId, String),
    /// This device was removed from the atelier: nothing syncs any more.
    Removed,
    /// The atelier's recovery phrase was changed on another device: drop
    /// this, take the key ([`Atelier::take_new_key`]), then start again. The
    /// phrase written down before opens nothing any more.
    NewKey(NewKey),
    /// What the service tells of devices, transfers and pairing.
    Service(SyncEvent),
    /// Something couldn't be read or written: for the log. The exchange is
    /// tried again.
    Failed(StoreError),
}

/// The sync of the atelier, until it is dropped.
pub struct AtelierSync {
    /// `None` once this device is removed.
    service: Option<SyncService>,
    background: Background,
    atelier: WorkspaceId,
    this_device: SyncDeviceId,
    /// The workspace the app has open: it answers for it.
    open: Option<WorkspaceId>,
    /// The devices connected now.
    connected: Vec<DeviceId>,
    /// The workspaces being offloaded.
    offloading: HashSet<WorkspaceId>,
    waiting: VecDeque<AtelierEvent>,
}

impl AtelierSync {
    /// Starts syncing `atelier`, whose workspace `open` the app has open. This
    /// device is named `device_name` the first time. `wake` is called after
    /// each event, from other threads, and must return at once.
    ///
    /// With `local_network` off, the app finds the devices itself (see
    /// [`SyncConfig::local_network`]).
    ///
    /// # Errors
    ///
    /// [`SyncError`] if the network, the keyring or the vault can't be used.
    pub fn start(
        atelier: &mut Atelier,
        open: Option<&Workspace>,
        device_name: &str,
        vault: &mut dyn KeyVault,
        local_network: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, SyncError> {
        let failed = |error: StoreError| SyncError(error.to_string());
        let wake: Wake = std::sync::Arc::new(wake);
        let mut config = SyncConfig::for_workspace(atelier.keyring(), vault, local_network)
            .map_err(failed)?
            .ok_or_else(|| SyncError("this atelier doesn't sync".to_string()))?;
        config.new_key = atelier.new_key().map_err(failed)?;
        let this_device = config.this_device();
        let peer_id = vault
            .device_peer_id(atelier.id())
            .map_err(|error: KeyError| SyncError(error.to_string()))?;
        let service = if atelier
            .keyring()
            .is_sync_device_removed(this_device)
            .map_err(failed)?
        {
            None
        } else {
            let is_named = atelier
                .keyring()
                .sync_devices()
                .map_err(failed)?
                .iter()
                .any(|device| device.id == this_device && !device.name.is_empty());
            if !is_named {
                atelier
                    .keyring_mut()
                    .name_sync_device(this_device, device_name)
                    .map_err(failed)?;
            }
            Some(SyncService::start_sharing(config, wake.clone())?)
        };
        let open_id = match open {
            Some(workspace) => id_of(workspace).map_err(failed)?,
            None => None,
        };
        let mut sync = AtelierSync {
            service,
            background: Background::start(peer_id, wake)
                .map_err(|error| SyncError(error.to_string()))?,
            atelier: atelier.id(),
            this_device,
            open: open_id,
            connected: Vec::new(),
            offloading: HashSet::new(),
            waiting: VecDeque::new(),
        };
        if let Some(workspace) = open {
            sync.note_pages(atelier, workspace).map_err(failed)?;
        }
        sync.accept_pairing(atelier);
        sync.plan(atelier).map_err(failed)?;
        Ok(sync)
    }

    /// This device, as the atelier's list of devices knows it.
    pub fn this_device(&self) -> SyncDeviceId {
        self.this_device
    }

    /// Whether this device was removed from the atelier: it keeps all it
    /// has, and joins again by pairing.
    pub fn is_removed(&self) -> bool {
        self.service.is_none()
    }

    /// What to announce on the local network, when the app does it; `None`
    /// once removed.
    pub fn announcement(&self) -> Option<&Announcement> {
        self.service.as_ref().map(SyncService::announcement)
    }

    /// The service, to give it the devices the app finds; `None` once
    /// removed.
    pub fn service(&self) -> Option<&SyncService> {
        self.service.as_ref()
    }

    /// Where this device can be reached now; `None` once removed.
    pub fn address(&self) -> Option<DeviceAddress> {
        self.service.as_ref().map(SyncService::address)
    }

    /// The next thing the app should know, `None` once all is read. `open`
    /// is the workspace the app has open, the one it last
    /// [said](Self::set_open).
    pub fn next_event(
        &mut self,
        atelier: &mut Atelier,
        mut open: Option<&mut Workspace>,
    ) -> Option<AtelierEvent> {
        loop {
            if let Some(event) = self.waiting.pop_front() {
                return Some(event);
            }
            let taken = if let Some(event) = self.background.next_event() {
                self.take_background_event(atelier, event)
            } else {
                let event = self.service.as_ref()?.try_event()?;
                self.take_event(atelier, open.as_deref_mut(), event)
            };
            // What fails is tried again at the next exchange: the service
            // only learns that nobody answered.
            if let Err(error) = taken {
                self.waiting.push_back(AtelierEvent::Failed(error));
            }
        }
    }

    fn take_background_event(
        &mut self,
        atelier: &mut Atelier,
        event: BackgroundEvent,
    ) -> Result<(), StoreError> {
        match event {
            BackgroundEvent::HasPages(id) => {
                self.set_held(atelier, id)?;
                self.waiting.push_back(AtelierEvent::BackgroundChanged(id));
            }
            BackgroundEvent::Changed(id) => {
                self.waiting.push_back(AtelierEvent::BackgroundChanged(id));
            }
            BackgroundEvent::Failed(error) => return Err(error),
        }
        Ok(())
    }

    fn take_event(
        &mut self,
        atelier: &mut Atelier,
        open: Option<&mut Workspace>,
        event: SyncEvent,
    ) -> Result<(), StoreError> {
        match event {
            SyncEvent::Request { workspace, request } if workspace == self.atelier => {
                let merges = matches!(request, SyncRequest::Receive { .. });
                request.answer(atelier.keyring_mut())?;
                if merges {
                    self.keyring_received(atelier)?;
                }
            }
            SyncEvent::Request { workspace, request } if Some(workspace) == self.open => {
                // Without it, the request is dropped: nobody answered.
                let Some(open) = open else {
                    return Ok(());
                };
                match request.answer(open)? {
                    Answered::Changes(received) if !received.is_empty() => {
                        self.note_pages(atelier, open)?;
                        self.waiting.push_back(AtelierEvent::Changes(received));
                    }
                    Answered::Asset(asset_id) => {
                        self.waiting.push_back(AtelierEvent::Asset(asset_id));
                    }
                    _ => {}
                }
            }
            SyncEvent::Request { workspace, request } => {
                self.background.answer(workspace, request);
            }
            SyncEvent::ThisDeviceRemoved => {
                atelier.keyring_mut().remove_sync_device(self.this_device)?;
                self.stop();
            }
            SyncEvent::NewKey { device, new_key } => {
                // Someone with the former phrase alone can't change it.
                let is_ours = atelier
                    .keyring()
                    .sync_devices()?
                    .iter()
                    .any(|known| known.id == device.sync_id() && !known.removed);
                if is_ours {
                    self.waiting.push_back(AtelierEvent::NewKey(new_key));
                }
            }
            SyncEvent::KeptElsewhere { workspace, .. } => {
                if self.offloading.remove(&workspace) {
                    self.finish_offload(atelier, workspace)?;
                }
            }
            SyncEvent::Connected(device) | SyncEvent::Disconnected(device) => {
                self.connected.retain(|connected| *connected != device);
                if matches!(event, SyncEvent::Connected(_)) {
                    self.connected.push(device);
                } else {
                    self.stop_offloads(atelier)?;
                }
                atelier
                    .keyring_mut()
                    .sync_device_seen(device.sync_id(), seconds_since_1970())?;
                self.waiting.push_back(AtelierEvent::Service(event));
            }
            event => self.waiting.push_back(AtelierEvent::Service(event)),
        }
        Ok(())
    }

    /// The keyring merged another device's changes: devices removed are let
    /// go, and workspaces added are downloaded.
    fn keyring_received(&mut self, atelier: &mut Atelier) -> Result<(), StoreError> {
        self.waiting.push_back(AtelierEvent::AtelierChanged);
        self.apply_removals(atelier)?;
        self.plan(atelier)?;
        self.keep_unshared(atelier)
    }

    /// Keeps as new workspaces the changes this device alone holds of
    /// workspaces another one deleted.
    fn keep_unshared(&mut self, atelier: &mut Atelier) -> Result<(), StoreError> {
        // The deleted ones were just closed, in the background.
        self.background.wait();
        let kept = atelier.keep_unshared(self.open)?;
        if kept.is_empty() {
            return Ok(());
        }
        self.waiting.extend(
            kept.into_iter()
                .map(|(id, name)| AtelierEvent::KeptAsNew(id, name)),
        );
        self.tell_keyring();
        self.plan(atelier)
    }

    /// Lets go of the devices removed from the atelier, and stops if this
    /// one is.
    fn apply_removals(&mut self, atelier: &Atelier) -> Result<(), StoreError> {
        for device in atelier.keyring().sync_devices()? {
            if !device.removed {
                continue;
            }
            if device.id == self.this_device {
                self.stop();
                return Ok(());
            }
            if let Some(service) = &self.service {
                service.remove(device.id);
            }
        }
        Ok(())
    }

    /// Whether the workspace `id` can leave this device now: another device
    /// that holds it is connected, and it isn't open.
    pub fn can_offload(&self, atelier: &Atelier, id: WorkspaceId) -> Result<bool, StoreError> {
        let Some(workspace) = atelier.workspace(id)? else {
            return Ok(false);
        };
        Ok(self.open != Some(id)
            && atelier.place_of(&workspace) == WorkspacePlace::Here
            && self
                .connected
                .iter()
                .any(|device| workspace.devices.get(&device.sync_id()) == Some(&true)))
    }

    /// Takes the workspace `id` off this device, to free the space it takes:
    /// once a connected device holds all of it,
    /// [`AtelierEvent::Offloaded`] says it is gone. Returns whether it
    /// [can be](Self::can_offload).
    pub fn offload(&mut self, atelier: &Atelier, id: WorkspaceId) -> Result<bool, StoreError> {
        if !self.can_offload(atelier, id)? {
            return Ok(false);
        }
        self.offloading.insert(id);
        self.tell_offloading();
        Ok(true)
    }

    fn tell_offloading(&self) {
        if let Some(service) = &self.service {
            service.offload(self.offloading.clone());
        }
    }

    fn finish_offload(&mut self, atelier: &mut Atelier, id: WorkspaceId) -> Result<(), StoreError> {
        self.close_in_background(atelier, id)?;
        let offloaded = atelier.offload(id, self.this_device);
        // Asked about until it is no longer held: no device may count on
        // this copy in between.
        self.tell_offloading();
        self.tell_keyring();
        self.plan(atelier)?;
        offloaded?;
        self.waiting.push_back(AtelierEvent::Offloaded(id));
        Ok(())
    }

    /// Closes the workspace `id` in the background, and stops exchanging it.
    fn close_in_background(
        &mut self,
        atelier: &mut Atelier,
        id: WorkspaceId,
    ) -> Result<(), StoreError> {
        self.plan_without(atelier, Some(id))?;
        self.background.wait();
        Ok(())
    }

    /// Gives up offloading what no connected device holds any more.
    fn stop_offloads(&mut self, atelier: &Atelier) -> Result<(), StoreError> {
        for id in self.offloading.clone() {
            if !self.can_offload(atelier, id)? {
                self.offloading.remove(&id);
                self.waiting.push_back(AtelierEvent::OffloadStopped(id));
            }
        }
        self.tell_offloading();
        Ok(())
    }

    /// Downloads the workspace `id` again, offloaded earlier.
    pub fn download(&mut self, atelier: &mut Atelier, id: WorkspaceId) -> Result<(), StoreError> {
        atelier.set_held(id, self.this_device, None)?;
        self.atelier_changed(atelier)
    }

    /// Deletes the workspace `id`, which isn't open, from every device. It
    /// can be [put back](Atelier::restore_workspace) for a while, followed by
    /// [`atelier_changed`](Self::atelier_changed).
    pub fn delete(&mut self, atelier: &mut Atelier, id: WorkspaceId) -> Result<(), StoreError> {
        self.offloading.remove(&id);
        self.tell_offloading();
        self.close_in_background(atelier, id)?;
        atelier.delete_workspace(id, SystemTime::now())?;
        self.atelier_changed(atelier)
    }

    fn stop(&mut self) {
        self.connected.clear();
        self.offloading.clear();
        if self.service.take().is_some() {
            self.background.keep(Vec::new());
            self.waiting.push_back(AtelierEvent::Removed);
        }
    }

    /// Decides which workspaces this device exchanges: all it has, and
    /// those it downloads, whose folder is made here, empty.
    fn plan(&mut self, atelier: &mut Atelier) -> Result<(), StoreError> {
        self.plan_without(atelier, None)
    }

    /// [`plan`](Self::plan), leaving out the workspace `closing`.
    fn plan_without(
        &mut self,
        atelier: &mut Atelier,
        closing: Option<WorkspaceId>,
    ) -> Result<(), StoreError> {
        let Some(service) = &self.service else {
            return Ok(());
        };
        let (mut held, mut kept) = (Vec::new(), Vec::new());
        for workspace in atelier.workspaces()? {
            let (Some(key), None) = (&workspace.key, workspace.deleted_at) else {
                continue;
            };
            if Some(workspace.id) == closing {
                continue;
            }
            if Some(workspace.id) != self.open {
                let is_offloaded = workspace.devices.get(&self.this_device) == Some(&false);
                let kept_here = match atelier.kept(&workspace)? {
                    None if !is_offloaded => atelier.start_download(&workspace)?,
                    kept_here => kept_here,
                };
                let Some(kept_here) = kept_here else {
                    continue;
                };
                kept.push(kept_here);
            }
            held.push(HeldWorkspace {
                id: workspace.id,
                keys: SyncKeys::new(key),
            });
        }
        // The background first: it answers what the service asks next.
        self.background.keep(kept);
        service.hold(held);
        Ok(())
    }

    /// The app opened `workspace`, the one it last [said](Self::set_open): the
    /// other devices hear this one holds it.
    pub fn opened(
        &mut self,
        atelier: &mut Atelier,
        workspace: &Workspace,
    ) -> Result<(), StoreError> {
        self.note_pages(atelier, workspace)
    }

    /// Keeps that this device holds the open `workspace`, once it has pages.
    fn note_pages(
        &mut self,
        atelier: &mut Atelier,
        workspace: &Workspace,
    ) -> Result<(), StoreError> {
        match id_of(workspace)? {
            Some(id) if !workspace.is_waiting_for_its_pages()? => self.set_held(atelier, id),
            _ => Ok(()),
        }
    }

    fn set_held(&mut self, atelier: &mut Atelier, id: WorkspaceId) -> Result<(), StoreError> {
        if atelier.set_held(id, self.this_device, Some(true))? {
            self.tell_keyring();
        }
        Ok(())
    }

    fn tell_keyring(&self) {
        if let Some(service) = &self.service {
            service.changes_saved(self.atelier);
        }
    }

    /// Lets devices without an atelier ask this one for it, shown this
    /// device's name.
    fn accept_pairing(&self, atelier: &Atelier) {
        let Some(service) = &self.service else {
            return;
        };
        let name = atelier
            .keyring()
            .sync_devices()
            .unwrap_or_default()
            .into_iter()
            .find(|device| device.id == self.this_device)
            .map(|device| device.name);
        service.accept_pairing(name.as_deref());
    }

    /// The app saved the open workspace: the other devices ask for the
    /// changes.
    pub fn changes_saved(&self) {
        if let (Some(service), Some(open)) = (&self.service, self.open) {
            service.changes_saved(open);
        }
    }

    /// The app changed the atelier: a workspace added or renamed, a device
    /// renamed or removed. The other devices ask for it.
    pub fn atelier_changed(&mut self, atelier: &mut Atelier) -> Result<(), StoreError> {
        self.tell_keyring();
        self.accept_pairing(atelier);
        self.apply_removals(atelier)?;
        self.plan(atelier)
    }

    /// The app closed the workspace it had open and is about to open `open`
    /// (`None`: none). Once this returns, nothing here holds that one's
    /// folder; the one closed goes on syncing in the background.
    pub fn set_open(
        &mut self,
        atelier: &mut Atelier,
        open: Option<WorkspaceId>,
    ) -> Result<(), StoreError> {
        if let Some(id) = open
            && self.offloading.remove(&id)
        {
            self.tell_offloading();
            self.waiting.push_back(AtelierEvent::OffloadStopped(id));
        }
        self.open = open;
        self.plan(atelier)?;
        // The one closed may have been deleted while it was open.
        self.keep_unshared(atelier)
    }
}

/// The id of a workspace kept on disk.
fn id_of(workspace: &Workspace) -> Result<Option<WorkspaceId>, StoreError> {
    Ok(workspace
        .backup_source()?
        .map(|source| source.workspace_id()))
}

fn seconds_since_1970() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}
