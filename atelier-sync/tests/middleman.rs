//! An attacker on the network, in the middle of two devices of a
//! workspace (ADR 0083 §5): it doesn't have the workspace key, so it
//! relays what each device sends to the other, byte for byte, hoping
//! they take it for each other.
//!
//! The connection authenticates each end by its own key, so each device
//! knows it talks to the relay, not to the other device. Each proof is
//! bound to the ids of both ends of its own connection: the proof one
//! device makes for the relay is not the proof the other expects from
//! it. Both refuse the relay, and nothing of the workspace passes.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atelier_core::{
    DeviceSyncSecret, KEY_LENGTH, SqlitePageStore, SyncKeys, Workspace, WorkspaceId, WorkspaceKey,
};
use atelier_sync::{
    DeviceAddress, Refusal, SYNC_PROTOCOL, SyncConfig, SyncEvent, SyncRole, SyncService,
};
use iroh::endpoint::{RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};

/// How long the test waits for both devices to refuse the relay.
const PATIENCE: Duration = Duration::from_secs(20);

/// The text of a page only the workspace's devices may see.
const SECRET_TEXT: &str = "Sowed tomatoes by the north wall";

/// A device of the workspace, in memory.
struct Device {
    workspace: Workspace,
    service: SyncService,
    /// How many times a device was taken as one of the workspace.
    accepted: usize,
    refused: Vec<Refusal>,
}

impl Device {
    fn new(workspace_id: WorkspaceId, secret_byte: u8) -> Self {
        let key = WorkspaceKey::from_bytes(&[7; KEY_LENGTH]).unwrap();
        let service = SyncService::start(SyncConfig {
            keys: SyncKeys::new(&key),
            device_secret: DeviceSyncSecret::from_bytes(&[secret_byte; 32]).unwrap(),
            local_network: false,
            role: SyncRole::Member(workspace_id),
            new_key: None,
        })
        .unwrap();
        Device {
            workspace: Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap(),
            service,
            accepted: 0,
            refused: Vec::new(),
        }
    }

    /// Answers what the service asks, for a short while.
    fn pump(&mut self) {
        while let Some(event) = self.service.wait_event(Duration::from_millis(5)) {
            match event {
                SyncEvent::Request { request, .. } => {
                    let _ = request.answer(&mut self.workspace);
                }
                SyncEvent::Connected(_) => self.accepted += 1,
                SyncEvent::Refused { refusal, .. } => self.refused.push(refusal),
                _ => {}
            }
        }
    }
}

/// Every byte the relay saw, both ways.
type Seen = Arc<Mutex<Vec<u8>>>;

/// Copies `from` into `to` until either side ends, keeping a copy of
/// every byte in `seen`.
async fn copy(mut from: RecvStream, mut to: SendStream, seen: Seen) {
    let mut buffer = vec![0; 16 * 1024];
    while let Ok(Some(read)) = from.read(&mut buffer).await {
        seen.lock().unwrap().extend_from_slice(&buffer[..read]);
        if to.write_all(&buffer[..read]).await.is_err() {
            return;
        }
    }
    let _ = to.finish();
}

/// The attacker: waits for the Mac to connect, connects to the tablet as
/// itself, then relays both ways.
async fn relay(endpoint: Endpoint, tablet: EndpointAddr, seen: Seen) {
    let Some(incoming) = endpoint.accept().await else {
        return;
    };
    let Ok(from_mac) = incoming.await else {
        return;
    };
    let Ok(to_tablet) = endpoint.connect(tablet, SYNC_PROTOCOL).await else {
        return;
    };
    let Ok((mac_send, mac_recv)) = from_mac.accept_bi().await else {
        return;
    };
    let Ok((tablet_send, tablet_recv)) = to_tablet.open_bi().await else {
        return;
    };
    tokio::join!(
        copy(mac_recv, tablet_send, seen.clone()),
        copy(tablet_recv, mac_send, seen),
    );
}

#[test]
fn a_relay_in_the_middle_is_refused_by_both_devices_and_learns_nothing() {
    let garden = WorkspaceId::new();
    let mut mac = Device::new(garden, 1);
    let mut tablet = Device::new(garden, 2);
    let journal = mac.workspace.create_page("Journal");
    mac.workspace
        .edit_page(journal, |page| page.replace_text(1, 0..0, SECRET_TEXT));
    mac.workspace.save_changes().unwrap();

    // The relay runs on a thread of its own, as an attacker's computer.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let endpoint = runtime.block_on(async {
        Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[9; 32]))
            .alpns(vec![SYNC_PROTOCOL.to_vec()])
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap()
    });
    let relay_address = DeviceAddress::from(endpoint.addr());
    let seen: Seen = Arc::default();
    runtime.spawn(relay(
        endpoint,
        EndpointAddr::from(&tablet.service.address()),
        seen.clone(),
    ));

    // The Mac takes the relay for another device of the network.
    mac.service.connect(&relay_address);
    let start = Instant::now();
    while mac.refused.is_empty() || tablet.refused.is_empty() {
        assert!(
            start.elapsed() < PATIENCE,
            "not refused by both: Mac {:?}, tablet {:?}",
            mac.refused,
            tablet.refused
        );
        mac.pump();
        tablet.pump();
    }

    assert_eq!(mac.refused, [Refusal::NotThisWorkspace]);
    assert_eq!(tablet.refused, [Refusal::NotThisWorkspace]);
    assert_eq!((mac.accepted, tablet.accepted), (0, 0), "no one let it in");
    assert!(
        tablet.workspace.open_page(journal).is_none(),
        "the page never reached the tablet"
    );
    let seen = seen.lock().unwrap();
    assert!(!seen.is_empty(), "the relay did relay");
    assert!(
        !seen
            .windows(SECRET_TEXT.len())
            .any(|window| window == SECRET_TEXT.as_bytes()),
        "the relay never saw the page's text"
    );
}
