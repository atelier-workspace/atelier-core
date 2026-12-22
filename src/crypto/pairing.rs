//! Pairing: giving the workspace to a new device without typing the
//! recovery phrase. What two devices say to each other, and the six digits
//! both show so the user can tell no third device sits between them.
//!
//! The digits come from both devices' ids and a number drawn by each. The
//! joining device first sends only the hash of its number, then the other
//! device sends its own, then the joining device reveals: neither can choose
//! its number knowing the other's, so a device in the middle gets one blind
//! guess in a million.
//!
//! The messages travel on an encrypted connection between the two devices
//! (`atelier-sync`); nothing here sends anything.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{KEY_LENGTH, KeyError, random_bytes};
use crate::ids::WorkspaceId;

/// How many digits both devices show.
pub const PAIRING_CODE_DIGITS: usize = 6;

/// The number a device draws for one pairing.
pub type PairingNonce = [u8; 32];

/// The version of the messages, their first byte.
const PAIRING_VERSION: u8 = 1;

/// The labels that keep the two hashes apart from each other and from any
/// other use of SHA-256.
const COMMITMENT_LABEL: &[u8] = b"atelier/pairing/commitment/1";
const CODE_LABEL: &[u8] = b"atelier/pairing/code/1";

/// A new number, drawn at random.
///
/// # Errors
///
/// [`KeyError::Random`] if the system can't give random bytes.
pub fn new_pairing_nonce() -> Result<PairingNonce, KeyError> {
    let mut nonce = [0; 32];
    random_bytes(&mut nonce)?;
    Ok(nonce)
}

/// What a joining device sends before it learns the other's number: binds it
/// to `nonce` without telling it.
pub fn pairing_commitment(nonce: &PairingNonce) -> [u8; 32] {
    Sha256::new()
        .chain_update(COMMITMENT_LABEL)
        .chain_update(nonce)
        .finalize()
        .into()
}

/// The six digits of the pairing between the devices `joining` and `member`
/// (their ids), with the numbers each drew. Both compute the same.
pub fn pairing_code(
    joining: &[u8; 32],
    member: &[u8; 32],
    joining_nonce: &PairingNonce,
    member_nonce: &PairingNonce,
) -> String {
    let hash = Sha256::new()
        .chain_update(CODE_LABEL)
        .chain_update(joining)
        .chain_update(member)
        .chain_update(joining_nonce)
        .chain_update(member_nonce)
        .finalize();
    let mut first_bytes = [0; 8];
    first_bytes.copy_from_slice(&hash[..8]);
    let code = u64::from_be_bytes(first_bytes) % 10_u64.pow(PAIRING_CODE_DIGITS as u32);
    format!("{code:0PAIRING_CODE_DIGITS$}")
}

/// What the two devices of a pairing say to each other. "Joining" wants the
/// workspace, "member" holds it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairingMessage {
    /// Joining: who are you? Answered with `About`.
    Describe,
    /// Member: the device's name, to list it.
    About {
        /// The member's name.
        device_name: String,
    },
    /// Joining: I would like your workspace.
    Ask {
        /// The joining device's name, shown to the member's user.
        device_name: String,
        /// [`pairing_commitment`] of its number.
        commitment: [u8; 32],
    },
    /// Member: its number.
    Nonce(PairingNonce),
    /// Joining: the number it committed to.
    Reveal(PairingNonce),
    /// Member: its user allowed it.
    Grant {
        /// The workspace given.
        workspace_id: WorkspaceId,
        /// Its key: what the recovery phrase would have given.
        key: [u8; KEY_LENGTH],
    },
    /// Member: no (its user refused, or it is busy with another pairing).
    Refused,
}

impl PairingMessage {
    /// The message as bytes. Wiped when dropped: a grant holds the key.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut bytes = vec![PAIRING_VERSION];
        bytes.extend(postcard::to_allocvec(self).expect("every message can be encoded"));
        Zeroizing::new(bytes)
    }

    /// Reads [`encode`](Self::encode), `None` for bytes that aren't a message
    /// of this version.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        match bytes.split_first() {
            Some((&PAIRING_VERSION, rest)) => postcard::from_bytes(rest).ok(),
            _ => None,
        }
    }
}

/// Never prints the key.
impl std::fmt::Debug for PairingMessage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Describe => "Describe",
            Self::About { .. } => "About",
            Self::Ask { .. } => "Ask",
            Self::Nonce(_) => "Nonce",
            Self::Reveal(_) => "Reveal",
            Self::Grant { .. } => "Grant(hidden)",
            Self::Refused => "Refused",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_six_digits_that_depend_on_every_part() {
        let ids = ([1; 32], [2; 32]);
        let code = pairing_code(&ids.0, &ids.1, &[3; 32], &[4; 32]);
        assert_eq!(code.len(), PAIRING_CODE_DIGITS);
        assert!(code.chars().all(|digit| digit.is_ascii_digit()));
        assert_eq!(code, pairing_code(&ids.0, &ids.1, &[3; 32], &[4; 32]));
        for other in [
            pairing_code(&[9; 32], &ids.1, &[3; 32], &[4; 32]),
            pairing_code(&ids.0, &[9; 32], &[3; 32], &[4; 32]),
            pairing_code(&ids.0, &ids.1, &[9; 32], &[4; 32]),
            pairing_code(&ids.0, &ids.1, &[3; 32], &[9; 32]),
        ] {
            assert_ne!(code, other);
        }
    }

    #[test]
    fn a_message_comes_back_as_it_was_and_other_bytes_are_refused() {
        let grant = PairingMessage::Grant {
            workspace_id: WorkspaceId::new(),
            key: [5; KEY_LENGTH],
        };
        let bytes = grant.encode();
        assert_eq!(PairingMessage::decode(&bytes), Some(grant.clone()));
        assert_eq!(format!("{grant:?}"), "Grant(hidden)");
        assert_eq!(PairingMessage::decode(&[]), None);
        assert_eq!(PairingMessage::decode(&[99, 0]), None);
        assert_eq!(PairingMessage::decode(&bytes[..bytes.len() - 1]), None);
    }
}
