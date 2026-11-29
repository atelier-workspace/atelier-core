//! The keys file of a workspace (ADR 0007).
//!
//! ```text
//! ┌──────────────────┬───────────────────┬──────────────────────────────┐
//! │ "ATELIER-KEYS"   │ version (2 bytes) │ workspace id, key check      │
//! └──────────────────┴───────────────────┴──────────────────────────────┘
//! ```
//!
//! It says which workspace the folder holds (its id, also kept inside the
//! encrypted database) and carries a **key check**: a short fingerprint of
//! the workspace key, so a wrong recovery phrase is recognized at once,
//! even when the database is missing. It never holds the key: the key comes
//! from the recovery phrase ([`RecoveryPhrase::workspace_key`]), so a lost
//! keys file can always be made again from the phrase.
//!
//! Passkeys (later) will add their envelopes here.
//!
//! [`RecoveryPhrase::workspace_key`]: super::RecoveryPhrase::workspace_key

use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};

use super::{KeyError, WorkspaceKey};
use crate::ids::WorkspaceId;

/// The version written after the magic bytes. Raised when the file's shape
/// changes, with code to read the older versions.
pub const KEYS_FORMAT_VERSION: u16 = 1;

/// The first bytes of every keys file, to recognize it.
const MAGIC: &[u8] = b"ATELIER-KEYS";

/// Length of the key check, in bytes.
const KEY_CHECK_LENGTH: usize = 16;

/// The keys file of a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeysFile {
    workspace_id: WorkspaceId,
    key_check: [u8; KEY_CHECK_LENGTH],
}

impl KeysFile {
    /// The keys file of the workspace `workspace_id`, encrypted with `key`.
    pub fn new(workspace_id: WorkspaceId, key: &WorkspaceKey) -> Result<Self, KeyError> {
        Ok(Self {
            workspace_id,
            key_check: key_check(key)?,
        })
    }

    /// The workspace this file belongs to.
    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace_id
    }

    /// Whether `key` is this workspace's key (a phrase typed by the user, or
    /// a key found in the keychain).
    pub fn matches(&self, key: &WorkspaceKey) -> Result<bool, KeyError> {
        Ok(key_check(key)? == self.key_check)
    }

    /// The bytes written to disk.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&KEYS_FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(
            &postcard::to_allocvec(self).expect("every part of a keys file can be encoded"),
        );
        bytes
    }

    /// Reads a keys file written by [`encode`](Self::encode).
    pub fn decode(bytes: &[u8]) -> Result<Self, KeyError> {
        let damaged = |reason: &str| KeyError::DamagedKeysFile(reason.to_string());
        let rest = bytes
            .strip_prefix(MAGIC)
            .ok_or_else(|| damaged("it doesn't start like a keys file"))?;
        let (version, body) = rest
            .split_first_chunk::<2>()
            .ok_or_else(|| damaged("it is too short"))?;
        match u16::from_le_bytes(*version) {
            1 => {}
            newer => return Err(KeyError::NewerKeysFile(newer)),
        }
        let (keys_file, extra_bytes) = postcard::take_from_bytes::<Self>(body)
            .map_err(|error| KeyError::DamagedKeysFile(error.to_string()))?;
        if !extra_bytes.is_empty() {
            return Err(damaged("unexpected bytes after its content"));
        }
        Ok(keys_file)
    }
}

/// A short fingerprint of a key: tells whether a key is the right one
/// without keeping anything that helps find it (the key holds 256 random
/// bits; a one-way function of it reveals nothing usable).
fn key_check(key: &WorkspaceKey) -> Result<[u8; KEY_CHECK_LENGTH], KeyError> {
    let params = Params::new(Params::MIN_M_COST, 1, 1, Some(KEY_CHECK_LENGTH))
        .expect("the minimum settings are valid");
    let mut check = [0u8; KEY_CHECK_LENGTH];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(key.as_bytes(), b"atelier-key-check-v1", &mut check)
        .map_err(|error| KeyError::Random(format!("checking the key failed: {error}")))?;
    Ok(check)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::crypto::KEY_LENGTH;

    #[test]
    fn the_right_key_matches_and_another_doesnt() {
        let key = WorkspaceKey::generate().unwrap();
        let keys_file = KeysFile::new(WorkspaceId::new(), &key).unwrap();
        assert!(keys_file.matches(&key).unwrap());
        assert!(
            !keys_file
                .matches(&WorkspaceKey::generate().unwrap())
                .unwrap()
        );
    }

    #[test]
    fn a_keys_file_saved_then_read_back_is_identical() {
        let key = WorkspaceKey::generate().unwrap();
        let keys_file = KeysFile::new(WorkspaceId::new(), &key).unwrap();
        let bytes = keys_file.encode();
        assert!(bytes.starts_with(b"ATELIER-KEYS"));
        let read_back = KeysFile::decode(&bytes).unwrap();
        assert_eq!(read_back, keys_file);
        assert!(read_back.matches(&key).unwrap());
    }

    #[test]
    fn the_file_never_contains_the_key() {
        let key = WorkspaceKey::generate().unwrap();
        let bytes = KeysFile::new(WorkspaceId::new(), &key).unwrap().encode();
        assert!(
            !bytes
                .windows(KEY_LENGTH)
                .any(|window| window == key.as_bytes())
        );
    }

    #[test]
    fn damaged_or_foreign_keys_files_are_refused() {
        let key = WorkspaceKey::generate().unwrap();
        let bytes = KeysFile::new(WorkspaceId::new(), &key).unwrap().encode();
        let damaged =
            |bytes: &[u8]| matches!(KeysFile::decode(bytes), Err(KeyError::DamagedKeysFile(_)));

        assert!(damaged(b""));
        assert!(damaged(b"SQLite format 3\0"));
        for length in 0..bytes.len() {
            assert!(
                KeysFile::decode(&bytes[..length]).is_err(),
                "cut at {length}"
            );
        }
        let mut padded = bytes.clone();
        padded.push(0);
        assert!(damaged(&padded));

        let mut newer = bytes.clone();
        newer[12..14].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(
            KeysFile::decode(&newer).err(),
            Some(KeyError::NewerKeysFile(2))
        );
    }

    proptest! {
        /// Reading any bytes as a keys file never panics.
        #[test]
        fn reading_any_bytes_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
            let mut with_magic = b"ATELIER-KEYS\x01\x00".to_vec();
            with_magic.extend_from_slice(&bytes);
            let _ = KeysFile::decode(&bytes);
            let _ = KeysFile::decode(&with_magic);
        }
    }
}
