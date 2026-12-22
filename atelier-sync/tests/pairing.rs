//! Pairing between two devices of this computer: a member with a workspace,
//! and one that looks for it.

use std::time::{Duration, Instant};

use atelier_core::{KeyVault, MemoryKeyVault, OpenedFolder, Workspace, open_workspace_folder};
use atelier_sync::{
    DeviceAddress, DeviceId, PairingEvent, PairingRequest, PairingSearch, SyncConfig, SyncEvent,
    SyncService,
};

const PATIENCE: Duration = Duration::from_secs(20);

/// A device holding a workspace, syncing.
struct Member {
    _folder: tempfile::TempDir,
    workspace: Workspace,
    vault: MemoryKeyVault,
    service: SyncService,
}

impl Member {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut vault = MemoryKeyVault::default();
        let OpenedFolder::New(mut new) = open_workspace_folder(folder.path(), &mut vault).unwrap()
        else {
            panic!("a new folder creates a workspace");
        };
        let workspace = new.create(&mut vault).unwrap();
        let config = SyncConfig::for_workspace(&workspace, &mut vault, false)
            .unwrap()
            .unwrap();
        let service = SyncService::start(config).unwrap();
        Member {
            _folder: folder,
            workspace,
            vault,
            service,
        }
    }

    fn address(&self) -> DeviceAddress {
        let announcement = self.service.announcement();
        DeviceAddress::announced(
            &announcement.name,
            [([127, 0, 0, 1], announcement.port).into()],
        )
        .unwrap()
    }

    fn request(&self) -> PairingRequest {
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < PATIENCE, "no request");
            if let Some(SyncEvent::PairingRequest(request)) =
                self.service.wait_event(Duration::from_millis(100))
            {
                return request;
            }
        }
    }
}

fn next(search: &PairingSearch) -> PairingEvent {
    search.wait_event(PATIENCE).expect("an event")
}

/// A search that has listed `member`.
fn search_finding(member: &Member) -> (PairingSearch, DeviceId) {
    member.service.accept_pairing(Some("MacBook"));
    let search = PairingSearch::start(false, || {}).unwrap();
    search.found(&member.address());
    let PairingEvent::Found {
        device,
        device_name,
    } = next(&search)
    else {
        panic!("the member is listed");
    };
    assert_eq!(device_name, "MacBook");
    (search, device)
}

#[test]
fn an_allowed_device_gets_the_key_and_both_showed_the_same_code() {
    let member = Member::new();
    let (search, device) = search_finding(&member);

    search.ask(device, "iPad");
    let request = member.request();
    let PairingEvent::Code(code) = next(&search) else {
        panic!("a code to compare");
    };
    assert_eq!(request.device_name, "iPad");
    assert_eq!(request.code, code);
    request.allow(&member.workspace).unwrap();

    let PairingEvent::Granted(grant) = next(&search) else {
        panic!("granted");
    };
    let kept = member.vault.load(grant.workspace_id).unwrap().unwrap();
    assert_eq!(grant.key.as_bytes(), kept.as_bytes());
}

#[test]
fn a_refused_device_gets_nothing_and_may_ask_again() {
    let member = Member::new();
    let (search, device) = search_finding(&member);

    for _ in 0..2 {
        search.ask(device, "iPad");
        member.request().refuse();
        assert!(matches!(next(&search), PairingEvent::Code(_)));
        assert!(matches!(next(&search), PairingEvent::Refused));
    }
}

#[test]
fn only_one_request_waits_at_a_time() {
    let member = Member::new();
    let (first, device) = search_finding(&member);
    let (second, _) = search_finding(&member);

    first.ask(device, "iPad");
    let _waiting = member.request();
    second.ask(device, "Another iPad");

    assert!(matches!(next(&second), PairingEvent::Refused));
}

#[test]
fn a_member_that_does_not_accept_pairing_is_not_listed() {
    let member = Member::new();
    let search = PairingSearch::start(false, || {}).unwrap();

    search.found(&member.address());

    assert!(search.wait_event(Duration::from_secs(2)).is_none());
}

#[test]
fn a_device_that_gives_up_ends_its_request() {
    let member = Member::new();
    let (search, device) = search_finding(&member);
    search.ask(device, "iPad");
    let request = member.request();

    drop(search);

    let start = Instant::now();
    loop {
        assert!(start.elapsed() < PATIENCE, "the request never ended");
        if let Some(SyncEvent::PairingEnded(ended)) =
            member.service.wait_event(Duration::from_millis(100))
        {
            assert_eq!(ended, request.device);
            break;
        }
    }
}

/// Needs a real network: run with `cargo test -- --ignored`.
#[test]
#[ignore = "uses mDNS on the machine's network"]
fn a_search_finds_a_member_on_the_network() {
    let folder = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::New(mut new) = open_workspace_folder(folder.path(), &mut vault).unwrap()
    else {
        panic!("a new folder creates a workspace");
    };
    let workspace = new.create(&mut vault).unwrap();
    let config = SyncConfig::for_workspace(&workspace, &mut vault, true)
        .unwrap()
        .unwrap();
    let member = SyncService::start(config).unwrap();
    member.accept_pairing(Some("Test computer"));
    let search = PairingSearch::start(true, || {}).unwrap();

    // Other Atelier devices of the network may be listed too.
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < PATIENCE, "the member was not found");
        if let Some(PairingEvent::Found { device, .. }) =
            search.wait_event(Duration::from_millis(100))
            && device == member.device()
        {
            break;
        }
    }
}
