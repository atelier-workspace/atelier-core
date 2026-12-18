//! Two devices of a workspace, each with its sync service, connected over
//! a real iroh connection on this computer: what one saves reaches the
//! other.

use std::time::{Duration, Instant};

use atelier_core::{
    DeviceSyncSecret, DocumentId, KEY_LENGTH, SqlitePageStore, SyncKeys, Workspace, WorkspaceId,
    WorkspaceKey,
};
use atelier_sync::{Refusal, SyncConfig, SyncEvent, SyncService};

/// How long a test waits for the devices before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// A device: its workspace and its sync service.
struct Device {
    workspace: Workspace,
    service: SyncService,
    connected: usize,
    refused: Vec<Refusal>,
}

/// A device of the workspace `workspace_id` whose key is `[key_byte; 32]`,
/// in memory, connecting only to the devices it is given.
fn device(workspace_id: WorkspaceId, key_byte: u8, secret_byte: u8) -> Device {
    device_on(workspace_id, key_byte, secret_byte, false)
}

/// [`device`], announced on the local network if `local_network`.
fn device_on(
    workspace_id: WorkspaceId,
    key_byte: u8,
    secret_byte: u8,
    local_network: bool,
) -> Device {
    let key = WorkspaceKey::from_bytes(&[key_byte; KEY_LENGTH]).unwrap();
    let keys = SyncKeys::new(&key, workspace_id);
    let service = SyncService::start(SyncConfig {
        keys,
        device_secret: DeviceSyncSecret::from_bytes(&[secret_byte; 32]).unwrap(),
        local_network,
    })
    .unwrap();
    Device {
        workspace: Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap(),
        service,
        connected: 0,
        refused: Vec::new(),
    }
}

impl Device {
    /// Answers what the service asks, for a short while.
    fn pump(&mut self) {
        while let Some(event) = self.service.wait_event(Duration::from_millis(5)) {
            match event {
                SyncEvent::Request(request) => {
                    request.answer(&mut self.workspace).unwrap();
                }
                SyncEvent::Connected(_) => self.connected += 1,
                SyncEvent::Disconnected(_) => self.connected -= 1,
                SyncEvent::Refused { refusal, .. } => self.refused.push(refusal),
            }
        }
    }
}

/// Answers both devices until `done` holds, failing after [`PATIENCE`].
fn until(mac: &mut Device, tablet: &mut Device, done: impl Fn(&mut Device, &mut Device) -> bool) {
    let start = Instant::now();
    while !done(mac, tablet) {
        assert!(start.elapsed() < PATIENCE, "the devices never got there");
        mac.pump();
        tablet.pump();
    }
}

fn text_of(workspace: &mut Workspace, page_id: DocumentId) -> Option<String> {
    workspace
        .open_page(page_id)
        .and_then(|page| page.blocks.get(1).map(|block| block.text.clone()))
}

#[test]
fn what_one_device_saves_reaches_the_other() {
    let garden = WorkspaceId::new();
    let mut mac = device(garden, 7, 1);
    let mut tablet = device(garden, 7, 2);
    let journal = mac.workspace.create_page("Journal");
    mac.workspace
        .edit_page(journal, |page| page.replace_text(1, 0..0, "Sowed tomatoes"));
    mac.workspace.save_changes().unwrap();

    mac.service.connect(&tablet.service.address());
    until(&mut mac, &mut tablet, |_, tablet| {
        text_of(&mut tablet.workspace, journal).as_deref() == Some("Sowed tomatoes")
    });
    assert_eq!((mac.connected, tablet.connected), (1, 1));

    // Connected: each save goes over at once, both ways.
    tablet
        .workspace
        .edit_page(journal, |page| page.replace_text(1, 14..14, " and basil"));
    tablet.workspace.save_changes().unwrap();
    tablet.service.changes_saved();
    until(&mut mac, &mut tablet, |mac, _| {
        text_of(&mut mac.workspace, journal).as_deref() == Some("Sowed tomatoes and basil")
    });

    // Quitting stops the service: it must not hold the app back.
    let stopping = Instant::now();
    drop(mac.service);
    assert!(
        stopping.elapsed() < Duration::from_secs(1),
        "stopping took {:?}",
        stopping.elapsed()
    );
}

#[test]
fn a_device_of_another_workspace_is_refused() {
    let garden = WorkspaceId::new();
    let mut mac = device(garden, 7, 1);
    let mut stranger = device(garden, 8, 3);
    let journal = mac.workspace.create_page("Journal");
    mac.workspace.save_changes().unwrap();

    stranger.service.connect(&mac.service.address());
    until(&mut mac, &mut stranger, |mac, stranger| {
        !mac.refused.is_empty() && !stranger.refused.is_empty()
    });

    assert_eq!(mac.refused, vec![Refusal::NotThisWorkspace]);
    assert_eq!(stranger.refused, vec![Refusal::NotThisWorkspace]);
    assert_eq!((mac.connected, stranger.connected), (0, 0));
    assert!(stranger.workspace.open_page(journal).is_none());
}

#[test]
#[ignore = "needs a local network that lets mDNS through; run with --ignored"]
fn two_devices_on_the_same_network_find_each_other() {
    let garden = WorkspaceId::new();
    let mut mac = device_on(garden, 7, 4, true);
    let mut tablet = device_on(garden, 7, 5, true);
    let journal = mac.workspace.create_page("Journal");
    mac.workspace.save_changes().unwrap();

    until(&mut mac, &mut tablet, |_, tablet| {
        tablet.workspace.open_page(journal).is_some()
    });
}
