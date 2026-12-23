//! The joining side of pairing: looks for the devices around that accept
//! it, and asks one of them for its workspace.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use atelier_core::{
    DeviceSyncSecret, PairingMessage, WorkspaceId, WorkspaceKey, new_pairing_nonce, pairing_code,
    pairing_commitment,
};
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use tokio::sync::mpsc;

use crate::local_network::{Browsing, Seen};
use crate::names;
use crate::pairing::{ANSWER_WITHIN, DECIDE_WITHIN, PAIRING_PROTOCOL, hear, say, tidy};
use crate::service::{DeviceAddress, DeviceId, SyncError};

/// What a pairing gave: the workspace to make, and the key that opens it.
#[derive(Debug)]
pub struct PairingGrant {
    /// The device that gave it.
    pub device: DeviceId,
    /// The workspace's id.
    pub workspace_id: WorkspaceId,
    /// Its key.
    pub key: WorkspaceKey,
}

/// What the app hears while it pairs.
#[derive(Debug)]
pub enum PairingEvent {
    /// A device around accepts pairing: list it.
    Found {
        /// The device.
        device: DeviceId,
        /// Its name, as it gives it.
        device_name: String,
    },
    /// A listed device left.
    Lost(DeviceId),
    /// The device asked now shows these digits: show them too.
    Code(String),
    /// Its user allowed it. The app makes the workspace once its own user
    /// said the digits matched.
    Granted(PairingGrant),
    /// Its user said no, or it is busy with another pairing.
    Refused,
    /// The exchange broke off (the device left, took too long, or speaks
    /// another version): ask again.
    Failed,
}

enum Command {
    Found(EndpointAddr),
    Lost(EndpointId),
    Ask(EndpointId, String),
    Stop,
}

/// What the tasks of a search share.
struct Search {
    endpoint: Endpoint,
    events: std_mpsc::Sender<PairingEvent>,
    wake: Box<dyn Fn() + Send + Sync>,
    /// Where each device around can be reached.
    addresses: Mutex<HashMap<EndpointId, EndpointAddr>>,
    /// The devices listed, or being asked their name.
    described: Mutex<HashSet<EndpointId>>,
}

impl Search {
    fn tell(&self, event: PairingEvent) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    fn found(self: &Arc<Self>, address: EndpointAddr) {
        let device = address.id;
        self.addresses
            .lock()
            .expect("never poisoned")
            .insert(device, address.clone());
        if self
            .described
            .lock()
            .expect("never poisoned")
            .insert(device)
        {
            tokio::spawn(describe(self.clone(), address));
        }
    }

    fn lost(&self, device: EndpointId) {
        self.addresses
            .lock()
            .expect("never poisoned")
            .remove(&device);
        if self
            .described
            .lock()
            .expect("never poisoned")
            .remove(&device)
        {
            self.tell(PairingEvent::Lost(DeviceId(device)));
        }
    }
}

/// A search for devices to pair with, on a thread of its own until it is
/// dropped. It announces nothing: it only looks.
pub struct PairingSearch {
    commands: mpsc::UnboundedSender<Command>,
    events: std_mpsc::Receiver<PairingEvent>,
    thread: Option<JoinHandle<()>>,
}

impl PairingSearch {
    /// Starts looking. With `local_network` off, the app looks itself (the
    /// iPad's Bonjour) and tells [`found`](Self::found) and
    /// [`lost`](Self::lost). `wake` is called after each event, from the
    /// search's threads, and must return at once.
    ///
    /// # Errors
    ///
    /// [`SyncError`] if the runtime, the endpoint or the browsing can't
    /// start.
    pub fn start(
        local_network: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, SyncError> {
        let (commands, command_receiver) = mpsc::unbounded_channel();
        let (event_sender, events) = std_mpsc::channel();
        let (ready_sender, ready) = std_mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("atelier-pairing".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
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
                    local_network,
                    command_receiver,
                    event_sender,
                    Box::new(wake),
                    ready_sender,
                ));
            })
            .map_err(|error| SyncError(error.to_string()))?;
        ready
            .recv()
            .map_err(|_| SyncError("the pairing thread stopped".to_string()))??;
        Ok(PairingSearch {
            commands,
            events,
            thread: Some(thread),
        })
    }

    /// The app found a device on the local network, or its new address.
    pub fn found(&self, address: &DeviceAddress) {
        let _ = self.commands.send(Command::Found(address.0.clone()));
    }

    /// The device announced as `name` left the network.
    pub fn lost(&self, name: &str) {
        if let Some(device) = names::device_of(name) {
            let _ = self.commands.send(Command::Lost(device));
        }
    }

    /// Asks `device`, a listed one, for its workspace, introducing this
    /// device as `own_name`. Answered with [`PairingEvent::Code`], then
    /// [`PairingEvent::Granted`], [`PairingEvent::Refused`] or
    /// [`PairingEvent::Failed`].
    pub fn ask(&self, device: DeviceId, own_name: &str) {
        let _ = self
            .commands
            .send(Command::Ask(device.0, own_name.to_string()));
    }

    /// The next event, if there is one.
    pub fn try_event(&self) -> Option<PairingEvent> {
        self.events.try_recv().ok()
    }

    /// The next event, waiting for it up to `timeout`.
    pub fn wait_event(&self, timeout: Duration) -> Option<PairingEvent> {
        self.events.recv_timeout(timeout).ok()
    }
}

impl Drop for PairingSearch {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The search's thread, until [`Command::Stop`].
async fn run(
    local_network: bool,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: std_mpsc::Sender<PairingEvent>,
    wake: Box<dyn Fn() + Send + Sync>,
    ready: std_mpsc::Sender<Result<(), SyncError>>,
) {
    let endpoint = match bind().await {
        Ok(endpoint) => endpoint,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let search = Arc::new(Search {
        endpoint: endpoint.clone(),
        events,
        wake,
        addresses: Mutex::new(HashMap::new()),
        described: Mutex::new(HashSet::new()),
    });
    // Kept until the end: dropped, it stops looking.
    let mut browsing = None;
    if local_network {
        let looking = search.clone();
        let seen = move |seen| match seen {
            Seen::Found(address) => looking.found(address),
            Seen::Lost(device) => looking.lost(device),
        };
        match Browsing::start(seen) {
            Ok(started) => browsing = Some(started),
            Err(error) => {
                let _ = ready.send(Err(error));
                endpoint.close().await;
                return;
            }
        }
    }
    let _ = ready.send(Ok(()));
    while let Some(command) = commands.recv().await {
        match command {
            Command::Found(address) => search.found(address),
            Command::Lost(device) => search.lost(device),
            Command::Ask(device, own_name) => {
                let address = search
                    .addresses
                    .lock()
                    .expect("never poisoned")
                    .get(&device)
                    .cloned();
                match address {
                    Some(address) => {
                        tokio::spawn(ask(search.clone(), address, own_name));
                    }
                    None => search.tell(PairingEvent::Failed),
                }
            }
            Command::Stop => break,
        }
    }
    drop(browsing);
    endpoint.close().await;
}

/// An endpoint under an id drawn for this search only.
async fn bind() -> Result<Endpoint, SyncError> {
    let secret = DeviceSyncSecret::generate().map_err(|error| SyncError(error.to_string()))?;
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(secret.as_bytes()))
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .map_err(|error| SyncError(error.to_string()))
}

async fn connect(search: &Search, address: EndpointAddr) -> Option<Connection> {
    tokio::time::timeout(
        ANSWER_WITHIN,
        search.endpoint.connect(address, PAIRING_PROTOCOL),
    )
    .await
    .ok()?
    .ok()
}

/// Asks a device its name; one that doesn't answer isn't listed, and is
/// asked again the next time it is found.
async fn describe(search: Arc<Search>, address: EndpointAddr) {
    let device = address.id;
    let name = async {
        let connection = connect(&search, address).await?;
        let (mut send, mut recv) = connection.open_bi().await.ok()?;
        say(&mut send, &PairingMessage::Describe).await?;
        let answer = hear(&mut recv, ANSWER_WITHIN).await;
        connection.close(0u32.into(), b"done");
        match answer? {
            PairingMessage::About { device_name } => Some(tidy(&device_name)),
            _ => None,
        }
    }
    .await;
    match name {
        Some(device_name) => search.tell(PairingEvent::Found {
            device: DeviceId(device),
            device_name,
        }),
        None => {
            search
                .described
                .lock()
                .expect("never poisoned")
                .remove(&device);
        }
    }
}

/// The exchange that asks a device for its workspace.
async fn ask(search: Arc<Search>, address: EndpointAddr, own_name: String) {
    let device = address.id;
    let outcome = async {
        let connection = connect(&search, address).await?;
        let (mut send, mut recv) = connection.open_bi().await.ok()?;
        let nonce = new_pairing_nonce().ok()?;
        let ask = PairingMessage::Ask {
            device_name: own_name,
            commitment: pairing_commitment(&nonce),
        };
        say(&mut send, &ask).await?;
        let their_nonce = match hear(&mut recv, ANSWER_WITHIN).await? {
            PairingMessage::Nonce(their_nonce) => their_nonce,
            PairingMessage::Refused => return Some(PairingEvent::Refused),
            _ => return None,
        };
        say(&mut send, &PairingMessage::Reveal(nonce)).await?;
        search.tell(PairingEvent::Code(pairing_code(
            search.endpoint.id().as_bytes(),
            device.as_bytes(),
            &nonce,
            &their_nonce,
        )));
        // A little longer than the other gives its user.
        let answer = hear(&mut recv, DECIDE_WITHIN + ANSWER_WITHIN).await;
        connection.close(0u32.into(), b"done");
        match answer? {
            PairingMessage::Grant { workspace_id, key } => {
                let key = atelier_core::Zeroizing::new(key);
                Some(PairingEvent::Granted(PairingGrant {
                    device: DeviceId(device),
                    workspace_id,
                    key: WorkspaceKey::from_bytes(key.as_slice()).ok()?,
                }))
            }
            PairingMessage::Refused => Some(PairingEvent::Refused),
            _ => None,
        }
    }
    .await;
    search.tell(outcome.unwrap_or(PairingEvent::Failed));
}
