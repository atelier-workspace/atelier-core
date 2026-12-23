//! The sync service: its thread, the devices it connects to, and what it
//! tells the app.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use atelier_core::{
    AssetId, DeviceSyncSecret, DocumentId, KeyError, KeyVault, NewKey, PendingAsset,
    ReceivedChanges, StoreError, SyncChanges, SyncDeviceId, SyncKeys, SyncPacketError,
    SyncVersions, Workspace, WorkspaceId, WorkspaceKey,
};
use iroh::endpoint::{QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, TransportAddr};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::connection::run_connection;
use crate::local_network::LocalNetwork;
use crate::pairing::{PAIRING_PROTOCOL, PairingRequest, answer_pairing, tidy};
use crate::{SYNC_PROTOCOL, names};

/// How often the devices found on the network but not connected to are
/// tried again.
const RECONNECT_EVERY: Duration = Duration::from_secs(10);

/// What the service needs to start.
///
/// The service syncs an atelier (ADR 0106): its keyring first, a workspace
/// of its own whose keys prove a device belongs to the atelier, then each
/// workspace given to [`SyncService::hold`].
pub struct SyncConfig {
    /// The keyring's sync keys ([`Workspace::sync_keys`]).
    pub keys: SyncKeys,
    /// This device's secret for the atelier
    /// ([`KeyVault::device_sync_secret`](atelier_core::KeyVault::device_sync_secret)).
    /// Its public half is the [`DeviceId`] other devices know this one by.
    pub device_secret: DeviceSyncSecret,
    /// Whether to announce this device and find the others on the local
    /// network (mDNS). Off, the app does both itself, where only the
    /// system may use mDNS (the iPad, ADR 0099): it announces
    /// [`SyncService::announcement`] and gives the devices it finds to
    /// [`SyncService::found`].
    pub local_network: bool,
    /// What this device does with the devices it connects to.
    pub role: SyncRole,
    /// What a device of the atelier that has only a former key is given
    /// ([`Atelier::new_key`](atelier_core::Atelier::new_key)); `None` if
    /// there is none.
    pub new_key: Option<NewKey>,
}

/// What a device does with the devices of its atelier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncRole {
    /// It belongs to the atelier `0` (its keyring's id): it tells each
    /// device which one, then exchanges changes with it.
    Member(WorkspaceId),
    /// It has only the recovery phrase, and looks for a device of the
    /// workspace to learn its id ([`SyncEvent::WorkspaceFound`]); it
    /// exchanges nothing (ADR 0086).
    Joining,
}

impl SyncConfig {
    /// This device, as the workspace's list of devices knows it: known
    /// before the service starts, to check it wasn't removed.
    pub fn this_device(&self) -> SyncDeviceId {
        let secret = SecretKey::from_bytes(self.device_secret.as_bytes());
        SyncDeviceId(*secret.public().as_bytes())
    }

    /// The configuration of `workspace` on this device: its sync keys,
    /// and this device's secret, kept in `vault` (drawn the first time).
    ///
    /// `Ok(None)` for a workspace that doesn't sync (in memory, not
    /// encrypted, or read-only: see [`Workspace::sync_keys`]).
    ///
    /// # Errors
    ///
    /// Like the workspace if its database can't be read, and
    /// [`StoreError::Key`] if the vault can't read or keep the secret.
    pub fn for_workspace(
        workspace: &Workspace,
        vault: &mut dyn KeyVault,
        local_network: bool,
    ) -> Result<Option<Self>, StoreError> {
        let Some(keys) = workspace.sync_keys()? else {
            return Ok(None);
        };
        let Some(source) = workspace.backup_source()? else {
            return Ok(None);
        };
        let device_secret = vault
            .device_sync_secret(source.workspace_id())
            .map_err(StoreError::Key)?;
        Ok(Some(SyncConfig {
            keys,
            device_secret,
            local_network,
            role: SyncRole::Member(source.workspace_id()),
            new_key: None,
        }))
    }

    /// The configuration of a device joining with the recovery phrase
    /// (ADR 0086): `key` is the one the phrase gives, and a secret is drawn
    /// for the search only. Once the atelier is joined, it syncs with the
    /// configuration [`SyncConfig::for_workspace`] gives its keyring.
    ///
    /// # Errors
    ///
    /// If the system can't give random bytes.
    pub fn for_joining(key: &WorkspaceKey, local_network: bool) -> Result<Self, KeyError> {
        Ok(SyncConfig {
            keys: SyncKeys::new(key),
            device_secret: DeviceSyncSecret::generate()?,
            local_network,
            role: SyncRole::Joining,
            new_key: None,
        })
    }
}

/// A device, known by the public half of its secret. Shown short.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceId(pub(crate) EndpointId);

impl DeviceId {
    /// The device as the workspace's list of devices knows it.
    pub fn sync_id(self) -> SyncDeviceId {
        SyncDeviceId(*self.0.as_bytes())
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0.fmt_short())
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "DeviceId({self})")
    }
}

/// Where a device can be reached: its id and its addresses.
#[derive(Clone, Debug)]
pub struct DeviceAddress(pub(crate) EndpointAddr);

impl DeviceAddress {
    /// The device announced as `name` ([`Announcement::name`]), reached at
    /// `sockets`. `None` if `name` isn't a device's: something else
    /// announced under the same service.
    pub fn announced(name: &str, sockets: impl IntoIterator<Item = SocketAddr>) -> Option<Self> {
        let id = names::device_of(name)?;
        let addresses = sockets.into_iter().map(TransportAddr::Ip);
        Some(DeviceAddress(EndpointAddr::from_parts(id, addresses)))
    }

    /// The device it reaches.
    pub fn device(&self) -> DeviceId {
        DeviceId(self.0.id)
    }
}

/// An address given by hand, as the network layer writes it: for a
/// device that isn't an Atelier service (the tests' stand-ins).
impl From<EndpointAddr> for DeviceAddress {
    fn from(address: EndpointAddr) -> Self {
        DeviceAddress(address)
    }
}

/// The address as the network layer writes it, to reach the device
/// without a service (the tests' stand-ins).
impl From<&DeviceAddress> for EndpointAddr {
    fn from(address: &DeviceAddress) -> Self {
        address.0.clone()
    }
}

/// What a device announces on the local network, under the service
/// [`SERVICE_NAME`](crate::SERVICE_NAME) (`_atelier-sync._udp`). It names
/// neither the workspace nor the user (ADR 0083 §5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    /// The device's id as a service's name: what
    /// [`DeviceAddress::announced`] reads.
    pub name: String,
    /// The UDP port it listens on, over IPv4.
    pub port: u16,
}

/// Why the service could not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncError(pub String);

impl fmt::Display for SyncError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "sync could not start: {}", self.0)
    }
}

impl std::error::Error for SyncError {}

/// Why the service stopped exchanging with a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// It could not prove it holds the workspace key: another workspace's
    /// device, or a stranger.
    NotThisWorkspace,
    /// It speaks another version of the exchange.
    OtherProtocol,
    /// It sent a packet this device refused: one of a newer Atelier, of
    /// another layout, or damaged.
    Packet(SyncPacketError),
    /// It was removed from the workspace (ADR 0087): told so, then
    /// refused.
    Removed,
}

/// The answer the service waits for. Dropped without an answer, it tells
/// the service the app could not answer: that exchange stops there, and
/// the next one tries again.
#[derive(Debug)]
pub struct Reply<T>(oneshot::Sender<T>);

impl<T> Reply<T> {
    pub(crate) fn new() -> (Self, oneshot::Receiver<T>) {
        let (sender, receiver) = oneshot::channel();
        (Reply(sender), receiver)
    }

    /// Answers the service.
    pub fn send(self, answer: T) {
        // The service may have stopped meanwhile: nothing waits any more.
        let _ = self.0.send(answer);
    }
}

/// A workspace this device holds, for the service to sync.
#[derive(Clone)]
pub struct HeldWorkspace {
    /// The workspace.
    pub id: WorkspaceId,
    /// Its sync keys ([`Workspace::sync_keys`]).
    pub keys: SyncKeys,
}

/// What the service asks the workspace for (on the app's thread).
#[derive(Debug)]
pub enum SyncRequest {
    /// This device's [`Workspace::sync_versions`].
    Versions(Reply<SyncVersions>),
    /// [`Workspace::changes_for`] the versions another device holds.
    ChangesFor {
        /// What the other device holds.
        known: SyncVersions,
        /// Where the changes go.
        reply: Reply<(SyncChanges, u64)>,
    },
    /// A device merged every change saved here until
    /// [`Workspace::own_saves`] said this.
    Shared(u64),
    /// Whether a device at `known`, lacking the assets `missing`, holds all
    /// the workspace: it is about to be offloaded from here.
    IsHeldBy {
        /// The versions the other device holds.
        known: SyncVersions,
        /// The assets it lacks.
        missing: Vec<AssetId>,
        /// Answers whether it does.
        reply: Reply<bool>,
    },
    /// Changes another device sent, to merge with
    /// [`Workspace::receive_changes`].
    Receive {
        /// The device that sent them.
        from: DeviceId,
        /// The changes.
        changes: SyncChanges,
        /// Told once they are merged.
        reply: Reply<()>,
    },
    /// Whether `device` was removed from the workspace
    /// ([`Workspace::is_sync_device_removed`]): asked once it proved it
    /// holds the key.
    IsRemoved {
        /// The device.
        device: DeviceId,
        /// Where the answer goes.
        reply: Reply<bool>,
    },
    /// The assets the documents use that this device lacks
    /// ([`Workspace::missing_assets`]): asked for after each merge.
    MissingAssets(Reply<Vec<AssetId>>),
    /// The assets another device asked for ([`Workspace::assets_for`]),
    /// read by the service off the app's thread.
    AssetsFor {
        /// What the other device asked for.
        wanted: Vec<AssetId>,
        /// Where they go.
        reply: Reply<Vec<PendingAsset>>,
    },
    /// An asset another device sent, to keep with
    /// [`Workspace::receive_asset`].
    ReceiveAsset {
        /// Its id.
        asset_id: AssetId,
        /// Its bytes.
        bytes: Vec<u8>,
        /// Told once it is kept (or refused).
        reply: Reply<()>,
    },
}

/// What answering a [`SyncRequest`] did to the workspace, for the app to
/// show.
#[derive(Debug)]
pub enum Answered {
    /// Nothing the app shows changed.
    Nothing,
    /// Changes were merged.
    Changes(ReceivedChanges),
    /// An asset was kept: the documents that use it are drawn again.
    Asset(AssetId),
}

impl SyncRequest {
    /// Answers the request with `workspace`. Returns what it changed, for
    /// the app to show.
    ///
    /// # Errors
    ///
    /// Like the workspace's methods. The service is then told the app
    /// could not answer.
    pub fn answer(self, workspace: &mut Workspace) -> Result<Answered, StoreError> {
        match self {
            SyncRequest::Versions(reply) => {
                reply.send(workspace.sync_versions()?);
                Ok(Answered::Nothing)
            }
            SyncRequest::ChangesFor { known, reply } => {
                let changes = workspace.changes_for(&known)?;
                reply.send((changes, workspace.own_saves()));
                Ok(Answered::Nothing)
            }
            SyncRequest::Shared(own_saves) => {
                workspace.changes_shared(own_saves)?;
                Ok(Answered::Nothing)
            }
            SyncRequest::IsHeldBy {
                known,
                missing,
                reply,
            } => {
                reply.send(workspace.is_held_by(&known, &missing)?);
                Ok(Answered::Nothing)
            }
            SyncRequest::Receive { changes, reply, .. } => {
                let received = workspace.receive_changes(&changes)?;
                reply.send(());
                Ok(Answered::Changes(received))
            }
            SyncRequest::IsRemoved { device, reply } => {
                reply.send(workspace.is_sync_device_removed(device.sync_id())?);
                Ok(Answered::Nothing)
            }
            SyncRequest::MissingAssets(reply) => {
                reply.send(workspace.missing_assets()?);
                Ok(Answered::Nothing)
            }
            SyncRequest::AssetsFor { wanted, reply } => {
                reply.send(workspace.assets_for(&wanted));
                Ok(Answered::Nothing)
            }
            SyncRequest::ReceiveAsset {
                asset_id,
                bytes,
                reply,
            } => {
                let kept = workspace.receive_asset(asset_id, &bytes)?;
                reply.send(());
                Ok(if kept {
                    Answered::Asset(asset_id)
                } else {
                    Answered::Nothing
                })
            }
        }
    }
}

/// What the service tells the app.
#[derive(Debug)]
pub enum SyncEvent {
    /// The service needs a workspace: answer with [`SyncRequest::answer`].
    Request {
        /// Which one: the keyring, by the atelier's id, or one given to
        /// [`SyncService::hold`].
        workspace: WorkspaceId,
        /// What it needs.
        request: SyncRequest,
    },
    /// A device proved it holds the workspace: the two exchange changes
    /// from now on.
    Connected(DeviceId),
    /// The connection with a device ended.
    Disconnected(DeviceId),
    /// A device of the workspace proved it holds the key and told which
    /// atelier it is ([`SyncRole::Joining`] only): join it with
    /// [`Atelier::join`](atelier_core::Atelier::join), then sync it.
    WorkspaceFound {
        /// The device that told it.
        device: DeviceId,
        /// The workspace's id.
        workspace_id: WorkspaceId,
    },
    /// Another device of the workspace said this one was removed from it
    /// (ADR 0087): the service stops syncing. The app marks it with
    /// [`Workspace::remove_sync_device`], so that it doesn't start again.
    ThisDeviceRemoved,
    /// The atelier's recovery phrase was changed, and `device`, which has
    /// the new key, gave it. The app checks that the device is one of its
    /// atelier, takes the key
    /// ([`Atelier::take_new_key`](atelier_core::Atelier::take_new_key)), and
    /// starts the service again.
    NewKey {
        /// The device.
        device: DeviceId,
        /// The new key.
        new_key: NewKey,
    },
    /// `device` holds all of `workspace`, which this device
    /// [offloads](SyncService::offload): its copy here can go.
    KeptElsewhere {
        /// The device.
        device: DeviceId,
        /// The workspace.
        workspace: WorkspaceId,
    },
    /// Changes or an asset start to go to, or come from, a connected
    /// device: the app shows the sync as busy until
    /// [`SyncEvent::Transferred`].
    Transferring {
        /// The other device.
        device: DeviceId,
        /// What goes, and which way.
        transfer: Transfer,
    },
    /// What [`SyncEvent::Transferring`] announced went through: sent, or
    /// received and kept.
    Transferred {
        /// The other device.
        device: DeviceId,
        /// What went, and which way.
        transfer: Transfer,
    },
    /// A device without the workspace asks for it (only once
    /// [`SyncService::accept_pairing`] was told a name).
    PairingRequest(PairingRequest),
    /// The request of this device is over (answered, or it gave up): stop
    /// showing it.
    PairingEnded(DeviceId),
    /// A device was refused (see [`Refusal`]).
    Refused {
        /// The device.
        device: DeviceId,
        /// Why.
        refusal: Refusal,
    },
}

/// Which way a [`Transfer`] goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From this device to the other.
    Sent,
    /// From the other device to this one.
    Received,
}

/// What goes between two devices, for the app to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transfer {
    /// The workspace it is of (the atelier's id for the keyring).
    pub workspace: WorkspaceId,
    /// Which way.
    pub direction: Direction,
    /// What.
    pub what: Transferred,
}

/// What a [`Transfer`] carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transferred {
    /// Changes of these documents (the workspace's own document left out).
    Changes {
        /// The documents.
        documents: Vec<DocumentId>,
        /// The size of the changes, in bytes.
        bytes: usize,
    },
    /// An image or a file.
    Asset {
        /// Its id.
        asset_id: AssetId,
        /// Its size, in bytes.
        bytes: usize,
    },
}

/// What the app asks the service's thread to do.
enum Command {
    Connect(EndpointAddr),
    Found(EndpointAddr),
    Lost(EndpointId),
    ChangesSaved(WorkspaceId),
    Address(oneshot::Sender<EndpointAddr>),
    Remove(EndpointId),
    AcceptPairing(Option<String>),
    Hold(Vec<HeldWorkspace>),
    Offload(HashSet<WorkspaceId>),
    Stop,
}

/// What tells the app's thread that an event waits.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the service's tasks share.
pub(crate) struct Shared {
    pub(crate) endpoint: Endpoint,
    pub(crate) keys: SyncKeys,
    pub(crate) role: SyncRole,
    /// The atelier's former keys, each with the devices that
    /// are given [`Shared::new_key`].
    pub(crate) former: Vec<(SyncKeys, BTreeSet<SyncDeviceId>)>,
    pub(crate) new_key: Option<NewKey>,
    pub(crate) events: std_mpsc::Sender<SyncEvent>,
    /// Called after each event ([`SyncService::start_waking`]).
    wake: Wake,
    /// Starts a new exchange of a workspace on every connection: sent after
    /// each save of it.
    pub(crate) rounds: broadcast::Sender<WorkspaceId>,
    /// The workspaces this device holds, beside the keyring.
    pub(crate) held: watch::Sender<Vec<HeldWorkspace>>,
    /// Those among them being offloaded: each connected device is asked
    /// whether it holds all of them, and none may count on this one.
    pub(crate) offloading: watch::Sender<HashSet<WorkspaceId>>,
    /// The devices connected to, or being connected to.
    connected: Mutex<HashSet<EndpointId>>,
    /// The devices refused since the service started: not tried again.
    refused: Mutex<HashSet<EndpointId>>,
    /// The devices found on the network, and where.
    found: Mutex<HashMap<EndpointId, EndpointAddr>>,
    /// The devices removed while the service runs: a connection with one
    /// ends.
    pub(crate) removals: broadcast::Sender<EndpointId>,
    /// The name this device gives to one that pairs, `None` while it
    /// doesn't accept pairing.
    pairing_name: Mutex<Option<String>>,
    /// Whether a pairing request waits for the user.
    pub(crate) pairing_busy: AtomicBool,
}

impl Shared {
    /// Tells the app, if it still listens.
    pub(crate) fn tell(&self, event: SyncEvent) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    /// A device is on the network at `address`: connects to it, now and
    /// again every [`RECONNECT_EVERY`] until it is [lost](Self::lost). Of
    /// two devices, the one with the smaller id dials, so that they don't
    /// connect twice; the other waits for it.
    pub(crate) fn found(self: &Arc<Self>, address: EndpointAddr) {
        let device = address.id;
        if device == self.endpoint.id() {
            return;
        }
        self.found
            .lock()
            .expect("never poisoned")
            .insert(device, address.clone());
        if self.endpoint.id() < device {
            tokio::spawn(dial(self.clone(), address));
        }
    }

    /// `device` left the network: it isn't tried again. A connection with
    /// it goes on until it ends by itself.
    pub(crate) fn lost(&self, device: EndpointId) {
        self.found.lock().expect("never poisoned").remove(&device);
    }

    /// Tries again the devices found and not connected to.
    fn dial_found_devices(self: &Arc<Self>) {
        let addresses: Vec<EndpointAddr> = self
            .found
            .lock()
            .expect("never poisoned")
            .values()
            .filter(|address| self.endpoint.id() < address.id)
            .cloned()
            .collect();
        for address in addresses {
            tokio::spawn(dial(self.clone(), address));
        }
    }

    /// Marks `device` as connected to, `false` if it already is (a second
    /// connection with it is closed) or was refused.
    fn claim(&self, device: EndpointId) -> bool {
        if self
            .refused
            .lock()
            .expect("never poisoned")
            .contains(&device)
        {
            return false;
        }
        self.connected
            .lock()
            .expect("never poisoned")
            .insert(device)
    }

    fn release(&self, device: EndpointId) {
        self.connected
            .lock()
            .expect("never poisoned")
            .remove(&device);
    }

    pub(crate) fn pairing_name(&self) -> Option<String> {
        self.pairing_name.lock().expect("never poisoned").clone()
    }

    pub(crate) fn refuse(&self, device: EndpointId) {
        self.refused.lock().expect("never poisoned").insert(device);
    }
}

/// The sync of an atelier on this device, running on a thread of its own
/// until it is dropped.
pub struct SyncService {
    commands: mpsc::UnboundedSender<Command>,
    events: std_mpsc::Receiver<SyncEvent>,
    device: DeviceId,
    announcement: Announcement,
    thread: Option<JoinHandle<()>>,
}

impl SyncService {
    /// Starts the service: binds this device's endpoint (and announces it
    /// on the local network if [`SyncConfig::local_network`]), then
    /// connects to the devices it finds.
    ///
    /// # Errors
    ///
    /// [`SyncError`] if the runtime or the endpoint can't start (no
    /// network interface, a socket refused).
    pub fn start(config: SyncConfig) -> Result<Self, SyncError> {
        Self::start_waking(config, || {})
    }

    /// [`start`](Self::start), calling `wake` after each event: for an app
    /// whose thread sleeps until it is told to read
    /// [`try_event`](Self::try_event), rather than looking between frames.
    /// `wake` is called from the service's threads and must return at once.
    ///
    /// # Errors
    ///
    /// Like [`start`](Self::start).
    pub fn start_waking(
        config: SyncConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, SyncError> {
        Self::start_sharing(config, Arc::new(wake))
    }

    /// [`start_waking`](Self::start_waking), with a `wake` others call too.
    pub(crate) fn start_sharing(config: SyncConfig, wake: Wake) -> Result<Self, SyncError> {
        let (commands, command_receiver) = mpsc::unbounded_channel();
        let (event_sender, events) = std_mpsc::channel();
        let (ready_sender, ready) = std_mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("atelier-sync".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = ready_sender.send(Err(SyncError(error.to_string())));
                        return;
                    }
                };
                runtime.block_on(run(
                    config,
                    command_receiver,
                    event_sender,
                    wake,
                    ready_sender,
                ));
            })
            .map_err(|error| SyncError(error.to_string()))?;
        let (device, port) = ready
            .recv()
            .map_err(|_| SyncError("the sync thread stopped".to_string()))??;
        Ok(SyncService {
            commands,
            events,
            device: DeviceId(device),
            announcement: Announcement {
                name: names::name_of(device),
                port,
            },
            thread: Some(thread),
        })
    }

    /// This device, as the others know it.
    pub fn device(&self) -> DeviceId {
        self.device
    }

    /// What to announce on the local network for the others to find this
    /// device, when the app does it itself ([`SyncConfig::local_network`]
    /// off). It holds until the service stops.
    pub fn announcement(&self) -> &Announcement {
        &self.announcement
    }

    /// Tells the service the app found a device on the local network, or
    /// its new address: the two connect, and connect again if they lose
    /// each other. Telling it twice is harmless.
    pub fn found(&self, address: &DeviceAddress) {
        let _ = self.commands.send(Command::Found(address.0.clone()));
    }

    /// Tells the service the device announced as `name` left the network:
    /// it isn't looked for any more until it is [found](Self::found) again.
    pub fn lost(&self, name: &str) {
        if let Some(device) = names::device_of(name) {
            let _ = self.commands.send(Command::Lost(device));
        }
    }

    /// Where this device can be reached now.
    pub fn address(&self) -> DeviceAddress {
        let (sender, receiver) = oneshot::channel();
        let _ = self.commands.send(Command::Address(sender));
        let address = receiver
            .blocking_recv()
            .unwrap_or_else(|_| EndpointAddr::new(self.device.0));
        DeviceAddress(address)
    }

    /// Connects once to the device at `address`, whichever of the two has
    /// the smaller id: for the tests, and for a device given by hand.
    pub fn connect(&self, address: &DeviceAddress) {
        let _ = self.commands.send(Command::Connect(address.0.clone()));
    }

    /// Tells the connected devices this one saved changes of `workspace`
    /// (the atelier's id for the keyring): each that holds it asks for
    /// them.
    pub fn changes_saved(&self, workspace: WorkspaceId) {
        let _ = self.commands.send(Command::ChangesSaved(workspace));
    }

    /// The workspaces being offloaded, in place of those before: the
    /// devices that hold them too are asked until one holds all of it
    /// ([`SyncEvent::KeptElsewhere`]). They stay [held](Self::hold)
    /// meanwhile, so the last changes go.
    pub fn offload(&self, workspaces: HashSet<WorkspaceId>) {
        let _ = self.commands.send(Command::Offload(workspaces));
    }

    /// The workspaces this device holds from now on, beside the keyring, in
    /// place of those given before: each is exchanged with the devices that
    /// hold it too. The app must be ready to answer for them, and may close
    /// one left out once the requests already sent are answered (one that
    /// isn't stops that exchange, nothing more).
    pub fn hold(&self, workspaces: Vec<HeldWorkspace>) {
        let _ = self.commands.send(Command::Hold(workspaces));
    }

    /// Stops syncing with `device`, removed from the workspace
    /// ([`Workspace::remove_sync_device`]): a connection with it is told
    /// so, then ends, and it isn't connected to again.
    pub fn remove(&self, device: SyncDeviceId) {
        if let Ok(public_key) = iroh::PublicKey::from_bytes(&device.0) {
            let _ = self.commands.send(Command::Remove(public_key));
        }
    }

    /// Lets devices that don't have the workspace ask for it, showing them
    /// `device_name`; `None` stops. Off when the service starts. Only a
    /// member of a workspace is asked.
    pub fn accept_pairing(&self, device_name: Option<&str>) {
        let _ = self
            .commands
            .send(Command::AcceptPairing(device_name.map(tidy)));
    }

    /// The next event, if there is one: the app calls it between frames.
    pub fn try_event(&self) -> Option<SyncEvent> {
        self.events.try_recv().ok()
    }

    /// The next event, waiting for it up to `timeout`.
    pub fn wait_event(&self, timeout: Duration) -> Option<SyncEvent> {
        self.events.recv_timeout(timeout).ok()
    }
}

impl Drop for SyncService {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The service's thread, until [`Command::Stop`].
async fn run(
    config: SyncConfig,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: std_mpsc::Sender<SyncEvent>,
    wake: Wake,
    ready: std_mpsc::Sender<Result<(EndpointId, u16), SyncError>>,
) {
    let endpoint = match bind(&config).await {
        Ok(endpoint) => endpoint,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let former_keys = match config.new_key.as_ref().map(NewKey::former_keys) {
        None => Vec::new(),
        Some(Ok(former_keys)) => former_keys,
        Some(Err(error)) => {
            let _ = ready.send(Err(SyncError(error.to_string())));
            return;
        }
    };
    let shared = Arc::new(Shared {
        endpoint: endpoint.clone(),
        keys: config.keys.clone(),
        role: config.role,
        former: former_keys
            .into_iter()
            .map(|former| (SyncKeys::new(&former.key), former.devices))
            .collect(),
        new_key: config.new_key.clone(),
        events,
        wake,
        rounds: broadcast::channel(64).0,
        held: watch::channel(Vec::new()).0,
        offloading: watch::channel(HashSet::new()).0,
        connected: Mutex::new(HashSet::new()),
        refused: Mutex::new(HashSet::new()),
        found: Mutex::new(HashMap::new()),
        removals: broadcast::channel(16).0,
        pairing_name: Mutex::new(None),
        pairing_busy: AtomicBool::new(false),
    });
    // The IPv4 socket is always bound: `bind` fails without it.
    let port = endpoint
        .bound_sockets()
        .iter()
        .find(|socket| socket.is_ipv4())
        .map_or(0, SocketAddr::port);
    // Kept until the end: dropped, it says goodbye to the network.
    let mut local_network = None;
    if config.local_network {
        match LocalNetwork::join(&shared, port) {
            Ok(joined) => local_network = Some(joined),
            Err(error) => {
                let _ = ready.send(Err(error));
                endpoint.close().await;
                return;
            }
        }
    }
    let _ = ready.send(Ok((endpoint.id(), port)));
    tokio::spawn(accept_connections(shared.clone()));

    let mut retry = tokio::time::interval(RECONNECT_EVERY);
    loop {
        let command = tokio::select! {
            command = commands.recv() => command,
            _ = retry.tick() => {
                shared.dial_found_devices();
                continue;
            }
        };
        let Some(command) = command else {
            break;
        };
        match command {
            Command::Connect(address) => {
                tokio::spawn(dial(shared.clone(), address));
            }
            Command::Found(address) => shared.found(address),
            Command::Lost(device) => shared.lost(device),
            Command::ChangesSaved(workspace) => {
                // No connection listens: nothing to do.
                let _ = shared.rounds.send(workspace);
            }
            Command::Offload(workspaces) => {
                shared.offloading.send_replace(workspaces);
            }
            Command::Hold(held) => {
                shared.held.send_replace(held);
            }
            Command::Address(reply) => {
                let _ = reply.send(endpoint.addr());
            }
            Command::Remove(device) => {
                shared.refuse(device);
                let _ = shared.removals.send(device);
            }
            Command::AcceptPairing(name) => {
                let is_member = matches!(shared.role, SyncRole::Member(_));
                *shared.pairing_name.lock().expect("never poisoned") = name.filter(|_| is_member);
            }
            Command::Stop => break,
        }
    }
    drop(local_network);
    endpoint.close().await;
}

/// This device's endpoint: its key, the sync protocol, and no relay
/// (nothing leaves the local network, ADR 0083 §1).
async fn bind(config: &SyncConfig) -> Result<Endpoint, SyncError> {
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(config.device_secret.as_bytes()))
        .alpns(vec![SYNC_PROTOCOL.to_vec(), PAIRING_PROTOCOL.to_vec()])
        .transport_config(transport_config())
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .map_err(|error| SyncError(error.to_string()))
}

/// How often a connection checks the other device is still there.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(3);

/// How long a silent device is waited for before its connection ends: a
/// device that left the network shows as gone within that time (the
/// default, 30 seconds, felt like the sync had hung).
const LOST_AFTER: Duration = Duration::from_secs(12);

/// The connections' settings: [`HEARTBEAT_EVERY`] and [`LOST_AFTER`].
fn transport_config() -> QuicTransportConfig {
    let builder = QuicTransportConfig::builder().keep_alive_interval(HEARTBEAT_EVERY);
    match LOST_AFTER.try_into() {
        Ok(lost_after) => builder.max_idle_timeout(Some(lost_after)),
        Err(_) => builder,
    }
    .build()
}

/// Accepts the connections of other devices, each on a task of its own.
async fn accept_connections(shared: Arc<Shared>) {
    while let Some(incoming) = shared.endpoint.accept().await {
        let shared = shared.clone();
        tokio::spawn(async move {
            let Ok(connection) = incoming.await else {
                return;
            };
            if connection.alpn() == PAIRING_PROTOCOL {
                return answer_pairing(shared, connection).await;
            }
            let device = connection.remote_id();
            if !shared.claim(device) {
                connection.close(0u32.into(), b"already connected");
                return;
            }
            run_connection(&shared, connection, false).await;
            shared.release(device);
        });
    }
}

/// Connects to the device at `address`, unless already connected.
async fn dial(shared: Arc<Shared>, address: EndpointAddr) {
    let device = address.id;
    if device == shared.endpoint.id() || !shared.claim(device) {
        return;
    }
    if let Ok(connection) = shared.endpoint.connect(address, SYNC_PROTOCOL).await {
        run_connection(&shared, connection, true).await;
    }
    shared.release(device);
}
