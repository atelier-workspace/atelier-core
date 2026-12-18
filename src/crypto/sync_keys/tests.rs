use proptest::prelude::*;

use super::*;

fn keys_of(key_byte: u8, workspace: WorkspaceId) -> SyncKeys {
    SyncKeys::new(
        &WorkspaceKey::from_bytes(&[key_byte; KEY_LENGTH]).unwrap(),
        workspace,
    )
}

fn garden() -> WorkspaceId {
    WorkspaceId(uuid::Uuid::from_u128(1))
}

#[test]
fn the_same_workspace_key_gives_the_same_sync_keys() {
    let sealed = keys_of(7, garden()).seal(b"header", b"Tomatoes").unwrap();
    assert_eq!(
        keys_of(7, garden()).open(b"header", &sealed).unwrap(),
        b"Tomatoes"
    );
}

#[test]
fn the_sync_keys_are_not_the_workspace_key() {
    let keys = keys_of(7, garden());
    assert_ne!(keys.packet_key, [7; KEY_LENGTH]);
    assert_ne!(keys.proof_key, [7; KEY_LENGTH]);
    assert_ne!(keys.packet_key, keys.proof_key);
}

#[test]
fn another_workspace_cant_open_a_packet() {
    let sealed = keys_of(7, garden()).seal(b"header", b"Tomatoes").unwrap();
    assert_eq!(
        keys_of(8, garden()).open(b"header", &sealed),
        Err(NotSealedWithTheseKeys)
    );
    let other_id = WorkspaceId(uuid::Uuid::from_u128(2));
    assert_eq!(
        keys_of(7, other_id).open(b"header", &sealed),
        Err(NotSealedWithTheseKeys)
    );
}

#[test]
fn a_changed_header_is_refused() {
    let keys = keys_of(7, garden());
    let sealed = keys.seal(b"layout 23", b"Tomatoes").unwrap();
    assert_eq!(
        keys.open(b"layout 24", &sealed),
        Err(NotSealedWithTheseKeys)
    );
}

#[test]
fn sealing_twice_gives_two_different_packets() {
    let keys = keys_of(7, garden());
    assert_ne!(
        keys.seal(b"", b"Tomatoes").unwrap(),
        keys.seal(b"", b"Tomatoes").unwrap()
    );
}

#[test]
fn bytes_too_short_to_be_a_packet_are_refused() {
    let keys = keys_of(7, garden());
    for length in [0, 1, PACKET_NONCE_LENGTH, SEALING_OVERHEAD - 1] {
        assert_eq!(
            keys.open(b"", &vec![0; length]),
            Err(NotSealedWithTheseKeys)
        );
    }
}

#[test]
fn a_proof_is_accepted_only_for_its_devices_and_challenge() {
    let keys = keys_of(7, garden());
    let challenge = [3; PROOF_LENGTH];
    let proof = keys.proof(b"mac", b"tablet", &challenge);

    assert!(keys.is_proof(&proof, b"mac", b"tablet", &challenge));
    // Sent back to its prover, or passed on to another device.
    assert!(!keys.is_proof(&proof, b"tablet", b"mac", &challenge));
    assert!(!keys.is_proof(&proof, b"mac", b"phone", &challenge));
    // Used for another connection.
    assert!(!keys.is_proof(&proof, b"mac", b"tablet", &[4; PROOF_LENGTH]));
    // Made without the workspace key.
    let stranger = keys_of(8, garden()).proof(b"mac", b"tablet", &challenge);
    assert!(!keys.is_proof(&stranger, b"mac", b"tablet", &challenge));
    // Cut short.
    assert!(!keys.is_proof(&proof[..16], b"mac", b"tablet", &challenge));
}

#[test]
fn ids_cut_differently_give_different_proofs() {
    let keys = keys_of(7, garden());
    let challenge = [3; PROOF_LENGTH];
    assert_ne!(
        keys.proof(b"ab", b"c", &challenge),
        keys.proof(b"a", b"bc", &challenge)
    );
}

#[test]
fn two_challenges_are_different() {
    assert_ne!(
        SyncKeys::new_challenge().unwrap(),
        SyncKeys::new_challenge().unwrap()
    );
}

#[test]
fn the_keys_are_never_printed() {
    assert_eq!(format!("{:?}", keys_of(7, garden())), "SyncKeys(hidden)");
}

proptest! {
    #[test]
    fn opening_gives_back_what_was_sealed(
        header in proptest::collection::vec(any::<u8>(), 0..32),
        content in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let keys = keys_of(7, garden());
        let sealed = keys.seal(&header, &content).unwrap();
        prop_assert_eq!(keys.open(&header, &sealed).unwrap(), content);
    }

    #[test]
    fn any_changed_byte_is_refused(
        content in proptest::collection::vec(any::<u8>(), 0..256),
        position in any::<prop::sample::Index>(),
        flip in 1u8..=255,
    ) {
        let keys = keys_of(7, garden());
        let mut sealed = keys.seal(b"header", &content).unwrap();
        let index = position.index(sealed.len());
        sealed[index] ^= flip;
        prop_assert_eq!(keys.open(b"header", &sealed), Err(NotSealedWithTheseKeys));
    }
}
