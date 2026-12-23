//! Two devices of a workspace, each with its sync service, connected over
//! a real iroh connection on this computer: what one saves reaches the
//! other.

use std::time::{Duration, Instant};

use atelier_core::{
    Block, BlockKind, DeviceSyncSecret, DocumentId, KEY_LENGTH, SqlitePageStore, SyncKeys,
    Workspace, WorkspaceId, WorkspaceKey,
};
use atelier_sync::{
    Direction, Refusal, SyncConfig, SyncEvent, SyncRole, SyncService, Transfer, Transferred,
};

/// How long a test waits for the devices before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// A device: its workspace and its sync service.
struct Device {
    workspace: Workspace,
    service: SyncService,
    connected: usize,
    refused: Vec<Refusal>,
    /// The workspaces devices told it of, while joining.
    found: Vec<WorkspaceId>,
    /// Whether another device said this one was removed.
    removed: bool,
    /// The transfers that went through, in order.
    transfers: Vec<Transfer>,
    /// The transfers started and not done yet.
    transferring: usize,
}

/// A device of the workspace `workspace_id` whose key is `[key_byte; 32]`,
/// in memory, connecting only to the devices it is given.
fn device(workspace_id: WorkspaceId, key_byte: u8, secret_byte: u8) -> Device {
    device_on(SyncRole::Member(workspace_id), key_byte, secret_byte, false)
}

/// A device with only the recovery phrase of the workspace whose key is
/// `[key_byte; 32]`: it looks for the workspace's id.
fn joining_device(key_byte: u8, secret_byte: u8) -> Device {
    device_on(SyncRole::Joining, key_byte, secret_byte, false)
}

/// [`device`], with its `role`, announced on the local network if
/// `local_network`.
fn device_on(role: SyncRole, key_byte: u8, secret_byte: u8, local_network: bool) -> Device {
    let key = WorkspaceKey::from_bytes(&[key_byte; KEY_LENGTH]).unwrap();
    let service = SyncService::start(SyncConfig {
        keys: SyncKeys::new(&key),
        device_secret: DeviceSyncSecret::from_bytes(&[secret_byte; 32]).unwrap(),
        local_network,
        role,
        new_key: None,
    })
    .unwrap();
    Device {
        workspace: Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap(),
        service,
        connected: 0,
        refused: Vec::new(),
        found: Vec::new(),
        removed: false,
        transfers: Vec::new(),
        transferring: 0,
    }
}

impl Device {
    /// Answers what the service asks, for a short while.
    fn pump(&mut self) {
        while let Some(event) = self.service.wait_event(Duration::from_millis(5)) {
            match event {
                SyncEvent::Request { request, .. } => {
                    request.answer(&mut self.workspace).unwrap();
                }
                SyncEvent::Connected(_) => self.connected += 1,
                SyncEvent::Disconnected(_) => self.connected -= 1,
                SyncEvent::Refused { refusal, .. } => self.refused.push(refusal),
                SyncEvent::WorkspaceFound { workspace_id, .. } => self.found.push(workspace_id),
                SyncEvent::ThisDeviceRemoved => self.removed = true,
                SyncEvent::Transferring { .. } => self.transferring += 1,
                SyncEvent::Transferred { transfer, .. } => {
                    self.transferring -= 1;
                    self.transfers.push(transfer);
                }
                // Nothing here is offloaded, nor accepts pairing.
                SyncEvent::NewKey { .. } | SyncEvent::KeptElsewhere { .. } => {}
                SyncEvent::PairingRequest(_) | SyncEvent::PairingEnded(_) => {}
            }
        }
    }
}

/// Answers both devices until `done` holds, failing after [`PATIENCE`].
fn until(mac: &mut Device, tablet: &mut Device, done: impl Fn(&mut Device, &mut Device) -> bool) {
    let start = Instant::now();
    while !done(mac, tablet) {
        assert!(
            start.elapsed() < PATIENCE,
            "the devices never got there: {} {:?} {} / {} {:?} {}",
            mac.connected,
            mac.refused,
            mac.removed,
            tablet.connected,
            tablet.refused,
            tablet.removed
        );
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
    tablet.service.changes_saved(garden);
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
fn an_image_follows_its_page() {
    let garden = WorkspaceId::new();
    let mut mac = device(garden, 7, 1);
    let mut tablet = device(garden, 7, 2);
    mac.service.connect(&tablet.service.address());
    until(&mut mac, &mut tablet, |mac, tablet| {
        mac.connected == 1 && tablet.connected == 1
    });

    // Added while connected: the page goes after the save, then the image.
    let photo_bytes = b"\x89PNG\r\n\x1a\n tomatoes in the greenhouse".to_vec();
    let journal = mac.workspace.create_page("Journal");
    let photo = mac.workspace.add_image(photo_bytes.clone()).unwrap();
    mac.workspace.edit_page(journal, |page| {
        page.blocks
            .push(Block::new(BlockKind::Image { image: photo }, ""));
    });
    mac.workspace.save_changes().unwrap();
    mac.service.changes_saved(garden);
    until(&mut mac, &mut tablet, |_, tablet| {
        tablet.workspace.asset(photo).is_some()
    });

    assert_eq!(
        tablet.workspace.asset(photo).as_deref(),
        Some(&photo_bytes[..])
    );

    // Both devices were told what went, and which way.
    until(&mut mac, &mut tablet, |mac, tablet| {
        mac.transferring == 0 && tablet.transferring == 0
    });
    let journal_changes = |transfer: &Transfer, direction| {
        transfer.direction == direction
            && matches!(&transfer.what, Transferred::Changes { documents, .. } if documents == &[journal])
    };
    let the_photo = |transfer: &Transfer, direction| {
        transfer.direction == direction
            && transfer.what
                == Transferred::Asset {
                    asset_id: photo,
                    bytes: photo_bytes.len(),
                }
    };
    assert!(
        mac.transfers
            .iter()
            .any(|transfer| journal_changes(transfer, Direction::Sent))
    );
    assert!(
        mac.transfers
            .iter()
            .any(|transfer| the_photo(transfer, Direction::Sent))
    );
    assert!(
        tablet
            .transfers
            .iter()
            .any(|transfer| journal_changes(transfer, Direction::Received))
    );
    assert!(
        tablet
            .transfers
            .iter()
            .any(|transfer| the_photo(transfer, Direction::Received))
    );
}

#[test]
fn a_removed_device_is_told_so_and_gets_nothing() {
    let garden = WorkspaceId::new();
    let mut mac = device(garden, 7, 1);
    let mut tablet = device(garden, 7, 2);
    let journal = mac.workspace.create_page("Journal");
    mac.workspace.save_changes().unwrap();
    mac.workspace
        .remove_sync_device(tablet.service.device().sync_id())
        .unwrap();

    tablet.service.connect(&mac.service.address());
    until(&mut mac, &mut tablet, |mac, tablet| {
        tablet.removed && mac.refused == [Refusal::Removed]
    });
    assert!(tablet.workspace.open_page(journal).is_none());
    assert_eq!((mac.connected, tablet.connected), (0, 0));
}

#[test]
fn a_device_removed_while_connected_is_let_go() {
    let garden = WorkspaceId::new();
    let mut mac = device(garden, 7, 1);
    let mut tablet = device(garden, 7, 2);
    mac.service.connect(&tablet.service.address());
    until(&mut mac, &mut tablet, |mac, tablet| {
        mac.connected == 1 && tablet.connected == 1
    });

    let tablet_id = tablet.service.device().sync_id();
    mac.workspace.remove_sync_device(tablet_id).unwrap();
    mac.service.remove(tablet_id);
    until(&mut mac, &mut tablet, |mac, tablet| {
        tablet.removed && mac.connected == 0 && tablet.connected == 0
    });

    // It isn't connected to again.
    tablet.service.connect(&mac.service.address());
    std::thread::sleep(Duration::from_millis(300));
    mac.pump();
    tablet.pump();
    assert_eq!((mac.connected, tablet.connected), (0, 0));
}

#[test]
fn a_device_knows_its_own_id_before_it_starts() {
    let key = WorkspaceKey::from_bytes(&[7; KEY_LENGTH]).unwrap();
    let config = SyncConfig {
        keys: SyncKeys::new(&key),
        device_secret: DeviceSyncSecret::from_bytes(&[3; 32]).unwrap(),
        local_network: false,
        role: SyncRole::Member(WorkspaceId::new()),
        new_key: None,
    };
    let this_device = config.this_device();
    let service = SyncService::start(config).unwrap();
    assert_eq!(service.device().sync_id(), this_device);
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
fn a_device_joining_with_the_phrase_learns_the_workspace_and_takes_nothing() {
    let garden = WorkspaceId::new();
    let mut mac = device(garden, 7, 1);
    let mut linux = joining_device(7, 6);
    let journal = mac.workspace.create_page("Journal");
    mac.workspace.save_changes().unwrap();

    linux.service.connect(&mac.service.address());
    until(&mut mac, &mut linux, |_, linux| !linux.found.is_empty());

    assert_eq!(linux.found, vec![garden]);
    assert!(linux.refused.is_empty() && mac.refused.is_empty());
    // It only learnt the id: the pages come once the workspace is made.
    assert!(linux.workspace.open_page(journal).is_none());
}

#[test]
fn a_device_joining_with_another_phrase_learns_nothing() {
    let garden = WorkspaceId::new();
    let mut mac = device(garden, 7, 1);
    let mut stranger = joining_device(8, 6);

    stranger.service.connect(&mac.service.address());
    until(&mut mac, &mut stranger, |mac, _| !mac.refused.is_empty());

    assert_eq!(mac.refused, vec![Refusal::NotThisWorkspace]);
    assert!(stranger.found.is_empty());
}

#[test]
#[ignore = "needs a local network that lets mDNS through; run with --ignored"]
fn two_devices_on_the_same_network_find_each_other() {
    let garden = WorkspaceId::new();
    let mut mac = device_on(SyncRole::Member(garden), 7, 4, true);
    let mut tablet = device_on(SyncRole::Member(garden), 7, 5, true);
    let journal = mac.workspace.create_page("Journal");
    mac.workspace.save_changes().unwrap();

    until(&mut mac, &mut tablet, |_, tablet| {
        tablet.workspace.open_page(journal).is_some()
    });
}
