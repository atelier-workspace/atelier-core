use super::*;
use crate::crypto::{KEY_LENGTH, WorkspaceKey};
use crate::ids::{DocumentId, WorkspaceId};

fn keys_of(key_byte: u8) -> SyncKeys {
    SyncKeys::new(&WorkspaceKey::from_bytes(&[key_byte; KEY_LENGTH]).unwrap())
}

fn some_changes() -> SyncMessage {
    SyncMessage::Changes(SyncChanges {
        documents: vec![(DocumentId::new(), vec![1, 2, 3])],
    })
}

/// A packet as `seal` makes it, with another header: what a device at
/// another layout or format would send.
fn sealed_with_header(format: u16, layout: u32, message: &SyncMessage) -> Vec<u8> {
    let header = header(format, layout);
    let sealed = keys_of(7)
        .seal(&header, &postcard::to_allocvec(message).unwrap())
        .unwrap();
    [header.as_slice(), &sealed].concat()
}

#[test]
fn a_packet_opens_into_its_message() {
    for message in [
        some_changes(),
        SyncMessage::Versions(SyncVersions::default()),
        SyncMessage::ChangesSaved,
        SyncMessage::About(WorkspaceId(uuid::Uuid::from_u128(1))),
    ] {
        let packet = message.seal(&keys_of(7)).unwrap();
        assert_eq!(SyncMessage::open(&packet, &keys_of(7)), Ok(message));
    }
}

#[test]
fn the_content_is_not_in_clear() {
    let message = SyncMessage::Changes(SyncChanges {
        documents: vec![(DocumentId::new(), b"Sowed tomatoes".to_vec())],
    });
    let packet = message.seal(&keys_of(7)).unwrap();
    assert!(!packet.windows(14).any(|window| window == b"Sowed tomatoes"));
}

#[test]
fn a_packet_of_another_workspace_is_refused() {
    let packet = some_changes().seal(&keys_of(7)).unwrap();
    assert_eq!(
        SyncMessage::open(&packet, &keys_of(8)),
        Err(SyncPacketError::NotThisWorkspace)
    );
}

#[test]
fn bytes_that_are_not_a_packet_are_refused() {
    let keys = keys_of(7);
    for bytes in [&b""[..], b"ATSY", b"hello, this is not a packet"] {
        assert_eq!(
            SyncMessage::open(bytes, &keys),
            Err(SyncPacketError::NotAPacket)
        );
    }
}

#[test]
fn a_newer_format_asks_for_an_update() {
    let packet = sealed_with_header(
        SYNC_PACKET_FORMAT_VERSION + 1,
        SCHEMA_VERSION,
        &some_changes(),
    );
    assert_eq!(
        SyncMessage::open(&packet, &keys_of(7)),
        Err(SyncPacketError::NewerFormat(SYNC_PACKET_FORMAT_VERSION + 1))
    );
}

#[test]
fn a_workspace_at_another_layout_is_not_synced_with() {
    let newer = sealed_with_header(
        SYNC_PACKET_FORMAT_VERSION,
        SCHEMA_VERSION + 1,
        &some_changes(),
    );
    assert_eq!(
        SyncMessage::open(&newer, &keys_of(7)),
        Err(SyncPacketError::NewerLayout(SCHEMA_VERSION + 1))
    );
    let older = sealed_with_header(
        SYNC_PACKET_FORMAT_VERSION,
        SCHEMA_VERSION - 1,
        &some_changes(),
    );
    assert_eq!(
        SyncMessage::open(&older, &keys_of(7)),
        Err(SyncPacketError::OlderLayout(SCHEMA_VERSION - 1))
    );
}

#[test]
fn a_header_changed_on_the_way_is_refused() {
    let mut packet = some_changes().seal(&keys_of(7)).unwrap();
    // The layout, raised by someone on the way: the packet no longer opens.
    packet[9] = packet[9].wrapping_add(1);
    assert_eq!(
        SyncMessage::open(&packet, &keys_of(7)),
        Err(SyncPacketError::NotThisWorkspace)
    );
}

#[test]
fn a_message_that_cant_be_read_is_damaged() {
    let header = header(SYNC_PACKET_FORMAT_VERSION, SCHEMA_VERSION);
    let sealed = keys_of(7).seal(&header, &[0xff; 3]).unwrap();
    let packet = [header.as_slice(), &sealed].concat();
    assert!(matches!(
        SyncMessage::open(&packet, &keys_of(7)),
        Err(SyncPacketError::Damaged(_))
    ));
}
