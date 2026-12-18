//! The sync service: its thread, the devices it connects to, and what it
//! tells the app.

use std::collections::HashSet;
use std::fmt;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use atelier_core::{
    AssetId, DeviceSyncSecret, DocumentId, JoiningWorkspace, KeyError, KeyVault, PendingAsset,
    ReceivedChanges, StoreError, SyncChanges, SyncDeviceId, SyncKeys, SyncPacketError,
    SyncVersions, Workspace, WorkspaceId,
};
use iroh::endpoint::{QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use n0_future::StreamExt;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::connection::run_connection;
use crate::{SERVICE_NAME, SYNC_PROTOCOL};

/// How often the devices found on the network but not connected to are
/// tried again.
const RECONNECT_EVERY: Duration = Duration::from_secs(10);

/// What the service needs to start.
pub struct SyncConfig {
    /// The workspace's sync keys ([`Workspace::sync_keys`]).
    pub keys: SyncKeys,
    /// This device's secret for the workspace
    /// ([`KeyVault::device_sync_secret`](atelier_core::KeyVault::device_sync_secret)).
    /// Its public half is the [`DeviceId`] other devices know this one by.
    pub device_secret: DeviceSyncSecret,
    /// Whether to announce this device and find the others on the local
    /// network (mDNS). Off, it only connects to the devices given to
    /// [`SyncService::connect`]: the tests do so.
    pub local_network: bool,
    /// What this device does with the devices it connects to.
    pub role: SyncRole,
}

/// What a device does with the devices of its workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncRole {
    /// It holds the workspace `0`: it tells each device which one, then
    /// exchanges changes with it.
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
        }))
    }

    /// The configuration of a device joining with the recovery phrase
    /// (ADR 0086): the keys the phrase gives, and a secret drawn for the
    /// search only. Once the workspace is made, it syncs with the
    /// configuration [`SyncConfig::for_workspace`] gives.
    ///
    /// # Errors
    ///
    /// If the system can't give random bytes.
    pub fn for_joining(joining: &JoiningWorkspace, local_network: bool) -> Result<Self, KeyError> {
        Ok(SyncConfig {
            keys: joining.sync_keys(),
            device_secret: DeviceSyncSecret::generate()?,
            local_network,
            role: SyncRole::Joining,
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
        reply: Reply<SyncChanges>,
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
                reply.send(workspace.changes_for(&known)?);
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
    /// The service needs the workspace: answer with
    /// [`SyncRequest::answer`].
    Request(SyncRequest),
    /// A device proved it holds the workspace: the two exchange changes
    /// from now on.
    Connected(DeviceId),
    /// The connection with a device ended.
    Disconnected(DeviceId),
    /// A device of the workspace proved it holds the key and told which
    /// workspace it is ([`SyncRole::Joining`] only): make it with
    /// [`JoiningWorkspace::create`], then sync it.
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
    ChangesSaved,
    Address(oneshot::Sender<EndpointAddr>),
    Remove(EndpointId),
    Stop,
}

/// What the service's tasks share.
pub(crate) struct Shared {
    pub(crate) endpoint: Endpoint,
    pub(crate) keys: SyncKeys,
    pub(crate) role: SyncRole,
    pub(crate) events: std_mpsc::Sender<SyncEvent>,
    /// Starts a new exchange on every connection: sent after each save.
    pub(crate) rounds: broadcast::Sender<()>,
    /// The devices connected to, or being connected to.
    connected: Mutex<HashSet<EndpointId>>,
    /// The devices refused since the service started: not tried again.
    refused: Mutex<HashSet<EndpointId>>,
    /// The devices found on the network.
    found: Mutex<HashSet<EndpointId>>,
    /// The devices removed while the service runs: a connection with one
    /// ends.
    pub(crate) removals: broadcast::Sender<EndpointId>,
}

impl Shared {
    /// Tells the app, if it still listens.
    pub(crate) fn tell(&self, event: SyncEvent) {
        let _ = self.events.send(event);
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

    pub(crate) fn refuse(&self, device: EndpointId) {
        self.refused.lock().expect("never poisoned").insert(device);
    }
}

/// The sync of one workspace on this device, running on a thread of its
/// own until it is dropped.
pub struct SyncService {
    commands: mpsc::UnboundedSender<Command>,
    events: std_mpsc::Receiver<SyncEvent>,
    device: DeviceId,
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
                runtime.block_on(run(config, command_receiver, event_sender, ready_sender));
            })
            .map_err(|error| SyncError(error.to_string()))?;
        let device = ready
            .recv()
            .map_err(|_| SyncError("the sync thread stopped".to_string()))??;
        Ok(SyncService {
            commands,
            events,
            device: DeviceId(device),
            thread: Some(thread),
        })
    }

    /// This device, as the others know it.
    pub fn device(&self) -> DeviceId {
        self.device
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

    /// Connects to the device at `address` (the local network finds the
    /// devices by itself: this is for the tests, and for a device given
    /// by hand).
    pub fn connect(&self, address: &DeviceAddress) {
        let _ = self.commands.send(Command::Connect(address.0.clone()));
    }

    /// Tells the connected devices this one saved changes: each asks for
    /// them.
    pub fn changes_saved(&self) {
        let _ = self.commands.send(Command::ChangesSaved);
    }

    /// Stops syncing with `device`, removed from the workspace
    /// ([`Workspace::remove_sync_device`]): a connection with it is told
    /// so, then ends, and it isn't connected to again.
    pub fn remove(&self, device: SyncDeviceId) {
        if let Ok(public_key) = iroh::PublicKey::from_bytes(&device.0) {
            let _ = self.commands.send(Command::Remove(public_key));
        }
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
    ready: std_mpsc::Sender<Result<EndpointId, SyncError>>,
) {
    let endpoint = match bind(&config).await {
        Ok(endpoint) => endpoint,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let shared = Arc::new(Shared {
        endpoint: endpoint.clone(),
        keys: config.keys.clone(),
        role: config.role,
        events,
        rounds: broadcast::channel(16).0,
        connected: Mutex::new(HashSet::new()),
        refused: Mutex::new(HashSet::new()),
        found: Mutex::new(HashSet::new()),
        removals: broadcast::channel(16).0,
    });
    if config.local_network {
        match MdnsAddressLookup::builder()
            .service_name(SERVICE_NAME)
            .build(endpoint.id())
        {
            Ok(lookup) => {
                if let Ok(services) = endpoint.address_lookup() {
                    services.add(lookup.clone());
                }
                tokio::spawn(find_devices(shared.clone(), lookup));
            }
            Err(error) => {
                let _ = ready.send(Err(SyncError(error.to_string())));
                endpoint.close().await;
                return;
            }
        }
    }
    let _ = ready.send(Ok(endpoint.id()));
    tokio::spawn(accept_connections(shared.clone()));

    while let Some(command) = commands.recv().await {
        match command {
            Command::Connect(address) => {
                tokio::spawn(dial(shared.clone(), address));
            }
            Command::ChangesSaved => {
                // No connection listens: nothing to do.
                let _ = shared.rounds.send(());
            }
            Command::Address(reply) => {
                let _ = reply.send(endpoint.addr());
            }
            Command::Remove(device) => {
                shared.refuse(device);
                let _ = shared.removals.send(device);
            }
            Command::Stop => break,
        }
    }
    endpoint.close().await;
}

/// This device's endpoint: its key, the sync protocol, and no relay
/// (nothing leaves the local network, ADR 0083 §1).
async fn bind(config: &SyncConfig) -> Result<Endpoint, SyncError> {
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(config.device_secret.as_bytes()))
        .alpns(vec![SYNC_PROTOCOL.to_vec()])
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

/// Connects to the devices the local network announces. Of two devices,
/// the one with the smaller id dials, so that they don't connect twice;
/// the other waits for it.
async fn find_devices(shared: Arc<Shared>, lookup: MdnsAddressLookup) {
    let mut found = lookup.subscribe().await;
    let mut retry = tokio::time::interval(RECONNECT_EVERY);
    loop {
        tokio::select! {
            event = found.next() => match event {
                Some(DiscoveryEvent::Discovered { endpoint_info, .. }) => {
                    let device = endpoint_info.endpoint_id;
                    shared.found.lock().expect("never poisoned").insert(device);
                    if shared.endpoint.id() < device {
                        tokio::spawn(dial(shared.clone(), EndpointAddr::new(device)));
                    }
                }
                Some(DiscoveryEvent::Expired { endpoint_id }) => {
                    shared.found.lock().expect("never poisoned").remove(&endpoint_id);
                }
                Some(_) => {}
                None => return,
            },
            _ = retry.tick() => {
                let devices: Vec<EndpointId> = shared
                    .found
                    .lock()
                    .expect("never poisoned")
                    .iter()
                    .copied()
                    .filter(|device| shared.endpoint.id() < *device)
                    .collect();
                for device in devices {
                    tokio::spawn(dial(shared.clone(), EndpointAddr::new(device)));
                }
            }
        }
    }
}
