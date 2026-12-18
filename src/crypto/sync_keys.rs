//! The keys of sync (ADR 0083 §4 and §5), derived from the workspace key:
//! one that encrypts the packets two devices exchange, one that proves to
//! another device that this one holds the workspace key.
//!
//! Any device that has the recovery phrase gets the same keys: they are
//! never stored, never sent. They come from the workspace key alone (ADR
//! 0086), so a device joining with the phrase, which doesn't know the
//! workspace's id yet, can prove it holds the key. Each is derived for one use only (HKDF with
//! its own label), so a weakness in one use can't reach the other, nor
//! the database's encryption.

use std::fmt;

use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::{KEY_LENGTH, KeyError, WorkspaceKey, random_bytes};

/// Length of the random number drawn for each packet: 24 bytes, enough to
/// draw it at random for every packet without two ever sharing one.
pub const PACKET_NONCE_LENGTH: usize = 24;

/// Length of a proof, and of the challenge it answers.
pub const PROOF_LENGTH: usize = 32;

/// What the encryption adds to a packet: its random number and the tag
/// that authenticates it.
const SEALING_OVERHEAD: usize = PACKET_NONCE_LENGTH + 16;

/// The label each key is derived with. A new version of a use gets a new
/// label, never the same one with another meaning.
const PACKET_KEY_LABEL: &[u8] = b"atelier/sync/packets/2";
const PROOF_KEY_LABEL: &[u8] = b"atelier/sync/proof/2";

/// The salt of the derivation: fixed, since the workspace key is already
/// random and of its own workspace.
const DERIVATION_SALT: &[u8] = b"atelier/sync";

/// The sync keys of one workspace. Wiped from memory when dropped, never
/// printed: `{:?}` shows `SyncKeys(hidden)`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SyncKeys {
    packet_key: [u8; KEY_LENGTH],
    proof_key: [u8; KEY_LENGTH],
}

/// Why sealed bytes could not be opened: damaged, cut short, or sealed
/// with the keys of another workspace. The three can't be told apart, on
/// purpose: nothing is learnt from a refused packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotSealedWithTheseKeys;

impl fmt::Display for NotSealedWithTheseKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("not sealed with this workspace's sync keys, or damaged")
    }
}

impl std::error::Error for NotSealedWithTheseKeys {}

impl SyncKeys {
    /// The sync keys of the workspace whose key is `key`. Each workspace
    /// has a key of its own, drawn at random: two workspaces never share
    /// sync keys.
    pub fn new(key: &WorkspaceKey) -> Self {
        let derivation = Hkdf::<Sha256>::new(Some(DERIVATION_SALT), key.as_bytes());
        let mut keys = SyncKeys {
            packet_key: [0; KEY_LENGTH],
            proof_key: [0; KEY_LENGTH],
        };
        // 32 bytes are far below what HKDF-SHA256 can give (8,160).
        derivation
            .expand(PACKET_KEY_LABEL, &mut keys.packet_key)
            .expect("32 bytes is a valid HKDF length");
        derivation
            .expand(PROOF_KEY_LABEL, &mut keys.proof_key)
            .expect("32 bytes is a valid HKDF length");
        keys
    }

    /// Encrypts `content`, and authenticates it with `header` (sent in
    /// clear before it): changing a single bit of either makes
    /// [`SyncKeys::open`] refuse them.
    ///
    /// Fails only if the system can't give random bytes.
    pub fn seal(&self, header: &[u8], content: &[u8]) -> Result<Vec<u8>, KeyError> {
        let mut nonce = [0; PACKET_NONCE_LENGTH];
        random_bytes(&mut nonce)?;
        let sealed = self
            .cipher()
            .encrypt(
                &nonce.into(),
                Payload {
                    msg: content,
                    aad: header,
                },
            )
            .map_err(|_| KeyError::Random("the packet could not be encrypted".to_string()))?;
        let mut bytes = Vec::with_capacity(SEALING_OVERHEAD + content.len());
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(&sealed);
        Ok(bytes)
    }

    /// The content [`SyncKeys::seal`] sealed with `header`.
    ///
    /// # Errors
    ///
    /// [`NotSealedWithTheseKeys`] if `sealed` or `header` changed, or were
    /// sealed with another workspace's keys.
    pub fn open(&self, header: &[u8], sealed: &[u8]) -> Result<Vec<u8>, NotSealedWithTheseKeys> {
        if sealed.len() < SEALING_OVERHEAD {
            return Err(NotSealedWithTheseKeys);
        }
        let (nonce, encrypted) = sealed.split_at(PACKET_NONCE_LENGTH);
        let nonce: [u8; PACKET_NONCE_LENGTH] =
            nonce.try_into().map_err(|_| NotSealedWithTheseKeys)?;
        self.cipher()
            .decrypt(
                &nonce.into(),
                Payload {
                    msg: encrypted,
                    aad: header,
                },
            )
            .map_err(|_| NotSealedWithTheseKeys)
    }

    /// The proof that the device `prover` holds the workspace key, for the
    /// device `verifier`, which sent `challenge` (a number it drew for this
    /// connection only).
    ///
    /// Both ids are in it, so a proof can't be sent back to its prover or
    /// passed on to a third device; the challenge, so it can't be used for
    /// another connection.
    pub fn proof(
        &self,
        prover: &[u8],
        verifier: &[u8],
        challenge: &[u8; PROOF_LENGTH],
    ) -> [u8; PROOF_LENGTH] {
        self.proof_mac(prover, verifier, challenge)
            .finalize()
            .into_bytes()
            .into()
    }

    /// Whether `proof` is the proof of [`SyncKeys::proof`] for these ids
    /// and this challenge. Takes the same time whatever the proof, so
    /// timing it teaches nothing.
    pub fn is_proof(
        &self,
        proof: &[u8],
        prover: &[u8],
        verifier: &[u8],
        challenge: &[u8; PROOF_LENGTH],
    ) -> bool {
        self.proof_mac(prover, verifier, challenge)
            .verify_slice(proof)
            .is_ok()
    }

    /// A new challenge, drawn at random.
    ///
    /// Fails only if the system can't give random bytes.
    pub fn new_challenge() -> Result<[u8; PROOF_LENGTH], KeyError> {
        let mut challenge = [0; PROOF_LENGTH];
        random_bytes(&mut challenge)?;
        Ok(challenge)
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&self.packet_key.into())
    }

    /// The HMAC of the two ids and the challenge, each id preceded by its
    /// length so that no two pairs of ids give the same bytes.
    fn proof_mac(
        &self,
        prover: &[u8],
        verifier: &[u8],
        challenge: &[u8; PROOF_LENGTH],
    ) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.proof_key)
            .expect("HMAC takes a key of any length");
        for id in [prover, verifier] {
            mac.update(&(id.len() as u64).to_be_bytes());
            mac.update(id);
        }
        mac.update(challenge);
        mac
    }
}

/// This device's secret for a workspace's sync: 32 random bytes, whose
/// public half is the id other devices know this one by (ADR 0083 §3).
/// Kept in the keychain ([`KeyVault::device_sync_secret`]), never in the
/// workspace: a backup opened on another computer never brings it.
///
/// Wiped from memory when dropped, never printed.
///
/// [`KeyVault::device_sync_secret`]: super::KeyVault::device_sync_secret
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceSyncSecret([u8; KEY_LENGTH]);

impl DeviceSyncSecret {
    /// A new secret, from the operating system's random generator.
    pub fn generate() -> Result<Self, KeyError> {
        let mut secret = DeviceSyncSecret([0; KEY_LENGTH]);
        random_bytes(&mut secret.0)?;
        Ok(secret)
    }

    /// A secret read back from the keychain. Fails with
    /// [`KeyError::Vault`] if the bytes don't have its length.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, KeyError> {
        let bytes: [u8; KEY_LENGTH] = bytes
            .try_into()
            .map_err(|_| KeyError::Vault("this device's sync secret is damaged".to_string()))?;
        Ok(DeviceSyncSecret(bytes))
    }

    /// The secret's bytes, to keep it or to start the sync with.
    pub fn as_bytes(&self) -> &[u8; KEY_LENGTH] {
        &self.0
    }
}

impl fmt::Debug for DeviceSyncSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DeviceSyncSecret(hidden)")
    }
}

impl fmt::Debug for SyncKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SyncKeys(hidden)")
    }
}

#[cfg(test)]
mod tests;
