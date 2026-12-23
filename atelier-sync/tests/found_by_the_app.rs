//! Devices the app finds itself, as the iPad does with the system's
//! Bonjour (ADR 0099): the service is told who is there, and connects.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use atelier_core::{DeviceSyncSecret, KEY_LENGTH, SyncKeys, WorkspaceId, WorkspaceKey};
use atelier_sync::{
    DeviceAddress, SyncConfig, SyncError, SyncEvent, SyncRequest, SyncRole, SyncService,
};

const PATIENCE: Duration = Duration::from_secs(20);

/// A device of `workspace`, whose key is `[7; 32]`.
fn config(workspace: WorkspaceId, secret_byte: u8, local_network: bool) -> SyncConfig {
    SyncConfig {
        keys: SyncKeys::new(&WorkspaceKey::from_bytes(&[7; KEY_LENGTH]).unwrap()),
        device_secret: DeviceSyncSecret::from_bytes(&[secret_byte; 32]).unwrap(),
        local_network,
        role: SyncRole::Member(workspace),
        new_key: None,
    }
}

/// Where `service` says it is, as another device on this computer reads
/// its announcement.
fn announced(service: &SyncService) -> DeviceAddress {
    let announcement = service.announcement();
    DeviceAddress::announced(
        &announcement.name,
        [([127, 0, 0, 1], announcement.port).into()],
    )
    .unwrap()
}

/// How many connections `service` told of in `for_how_long`.
fn connections(service: SyncService, for_how_long: Duration) -> usize {
    let start = Instant::now();
    let mut connections = 0;
    while let Some(left) = for_how_long.checked_sub(start.elapsed()) {
        match service.wait_event(left) {
            Some(SyncEvent::Connected(_)) => connections += 1,
            Some(SyncEvent::Request {
                request: SyncRequest::IsRemoved { reply, .. },
                ..
            }) => reply.send(false),
            _ => {}
        }
    }
    connections
}

#[test]
fn two_devices_that_find_each_other_connect_once() -> Result<(), SyncError> {
    let garden = WorkspaceId::new();
    let mac = SyncService::start(config(garden, 1, false))?;
    let tablet = SyncService::start(config(garden, 2, false))?;
    // Told twice: Bonjour repeats itself.
    for _ in 0..2 {
        mac.found(&announced(&tablet));
        tablet.found(&announced(&mac));
    }

    let for_how_long = Duration::from_secs(3);
    let on_the_mac = std::thread::spawn(move || connections(mac, for_how_long));
    let on_the_tablet = connections(tablet, for_how_long);
    assert_eq!((on_the_mac.join().unwrap(), on_the_tablet), (1, 1));
    Ok(())
}

#[test]
fn the_app_is_woken_when_an_event_waits() -> Result<(), SyncError> {
    let (woken, waiting) = mpsc::channel();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    let garden = WorkspaceId::new();
    let mac = SyncService::start(config(garden, 3, false))?;
    let tablet = SyncService::start_waking(config(garden, 4, false), move || {
        counted.fetch_add(1, Ordering::Relaxed);
        let _ = woken.send(());
    })?;
    mac.connect(&announced(&tablet));

    waiting.recv_timeout(PATIENCE).expect("woken");
    assert!(tablet.try_event().is_some(), "woken with nothing to read");
    assert!(wakes.load(Ordering::Relaxed) >= 1);
    Ok(())
}

#[test]
fn what_is_not_a_device_is_not_an_address() {
    assert!(DeviceAddress::announced("Living room printer", []).is_none());
}

/// The iPad may only use the system's Bonjour: it must get this device's
/// address from the announcement, which Atelier 0.1.0's didn't give.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs a local network that lets mDNS through; run with --ignored"]
fn the_systems_bonjour_gets_the_address_of_an_announced_device() -> Result<(), SyncError> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let mac = SyncService::start(config(WorkspaceId::new(), 5, true))?;
    let announcement = mac.announcement().clone();
    let mut lookup = Command::new("dns-sd")
        .args(["-L", &announcement.name, "_atelier-sync._udp", "local."])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(lookup.stdout.take().unwrap());
    let (found, answer) = mpsc::channel();
    std::thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            if line.contains("can be reached at") {
                let _ = found.send(line);
            }
        }
    });
    let answer = answer.recv_timeout(PATIENCE);
    lookup.kill().unwrap();
    lookup.wait().unwrap();
    let answer = answer.expect("Bonjour resolved the device");
    assert!(
        answer.contains(&format!(".local.:{}", announcement.port)),
        "{answer}"
    );
    Ok(())
}
