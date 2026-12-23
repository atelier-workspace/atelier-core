//! A workspace key encrypted with the key of its atelier (ADR 0110): the
//! atelier's recovery phrase then opens the workspace, without its pages
//! being encrypted with the atelier's key.
//!
//! The key that wraps is derived from the atelier's (HKDF with a label of
//! its own), so a weakness here can't reach the keyring's encryption.

use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use super::{KEY_LENGTH, KeyError, PACKET_NONCE_LENGTH, WorkspaceKey, random_bytes};
use crate::ids::WorkspaceId;

/// The label the wrapping key is derived with.
const WRAPPING_KEY_LABEL: &[u8] = b"atelier/keyring/wrapping/1";

/// The salt of the derivation: fixed, since the atelier's key is random.
const DERIVATION_SALT: &[u8] = b"atelier/keyring";

fn cipher(atelier_key: &WorkspaceKey) -> XChaCha20Poly1305 {
    let mut wrapping_key = Zeroizing::new([0; KEY_LENGTH]);
    Hkdf::<Sha256>::new(Some(DERIVATION_SALT), atelier_key.as_bytes())
        .expand(WRAPPING_KEY_LABEL, wrapping_key.as_mut())
        .expect("32 bytes is a valid HKDF length");
    XChaCha20Poly1305::new((&*wrapping_key).into())
}

/// `key`, the key of the workspace `workspace_id`, encrypted with
/// `atelier_key`. The id is authenticated with it: moved into another
/// workspace's keys file, it is refused.
///
/// Fails only if the system can't give random bytes.
pub(super) fn wrap(
    key: &WorkspaceKey,
    workspace_id: WorkspaceId,
    atelier_key: &WorkspaceKey,
) -> Result<Vec<u8>, KeyError> {
    let mut nonce = [0; PACKET_NONCE_LENGTH];
    random_bytes(&mut nonce)?;
    let encrypted = cipher(atelier_key)
        .encrypt(
            &nonce.into(),
            Payload {
                msg: key.as_bytes(),
                aad: workspace_id.0.as_bytes(),
            },
        )
        .map_err(|_| KeyError::Random("the key could not be encrypted".to_string()))?;
    Ok([&nonce[..], &encrypted].concat())
}

/// The key [`wrap`] encrypted, `None` if `wrapped` was changed or
/// encrypted with another atelier's key.
pub(super) fn unwrap(
    wrapped: &[u8],
    workspace_id: WorkspaceId,
    atelier_key: &WorkspaceKey,
) -> Option<WorkspaceKey> {
    let (nonce, encrypted) = wrapped.split_first_chunk::<PACKET_NONCE_LENGTH>()?;
    let key = cipher(atelier_key)
        .decrypt(
            &(*nonce).into(),
            Payload {
                msg: encrypted,
                aad: workspace_id.0.as_bytes(),
            },
        )
        .ok()?;
    WorkspaceKey::from_bytes(&Zeroizing::new(key)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapped_key_opens_with_its_atelier_and_workspace_only() {
        let (key, atelier) = (
            WorkspaceKey::generate().unwrap(),
            WorkspaceKey::generate().unwrap(),
        );
        let workspace_id = WorkspaceId::new();
        let wrapped = wrap(&key, workspace_id, &atelier).unwrap();

        let opened = unwrap(&wrapped, workspace_id, &atelier).unwrap();
        assert_eq!(opened.as_bytes(), key.as_bytes());
        assert!(unwrap(&wrapped, WorkspaceId::new(), &atelier).is_none());
        assert!(unwrap(&wrapped, workspace_id, &WorkspaceKey::generate().unwrap()).is_none());
        for length in 0..wrapped.len() {
            assert!(unwrap(&wrapped[..length], workspace_id, &atelier).is_none());
        }
    }
}
