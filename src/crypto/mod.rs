//! Encryption of a workspace (ADR 0007).
//!
//! - **The recovery phrase** ([`RecoveryPhrase`], 24 words) is created with
//!   the workspace and shown once. **The workspace key** ([`WorkspaceKey`])
//!   is computed from it (Argon2id): the phrase alone always opens the
//!   workspace. SQLCipher encrypts the database with the key.
//! - **This computer** keeps the key in the OS keychain ([`KeyVault`],
//!   [`SystemKeyVault`]), so the phrase is only asked on another computer,
//!   or when the keychain was reset.
//! - **The keys file** ([`KeysFile`]) says which workspace a folder holds
//!   and how to recognize its key; it can always be made again from the
//!   phrase.
//! - Keys are wiped from memory as soon as they are dropped (`zeroize`).
//!
//! Modules:
//!
//! - `key`: the workspace key;
//! - `phrase`: the recovery phrase, and the key computed from it;
//! - `keys_file`: the keys file;
//! - `sync_keys`: the keys sync encrypts its packets and proves the
//!   workspace with, derived from the workspace key;
//! - `vault`: where this computer keeps its keys;
//! - `wrapping`: a workspace key encrypted with its atelier's (ADR 0106).

mod key;
mod keys_file;
mod pairing;
mod phrase;
mod sync_keys;
mod vault;
mod wrapping;

use std::fmt;

pub use key::{KEY_LENGTH, WorkspaceKey};
pub use keys_file::{KEYS_FORMAT_VERSION, KeysFile};
pub use pairing::{
    PAIRING_CODE_DIGITS, PairingMessage, PairingNonce, new_pairing_nonce, pairing_code,
    pairing_commitment,
};
pub use phrase::{RECOVERY_PHRASE_WORD_COUNT, RecoveryPhrase};
pub use sync_keys::{
    DeviceSyncSecret, NotSealedWithTheseKeys, PACKET_NONCE_LENGTH, PROOF_LENGTH, SyncKeys,
};
pub use vault::{InsecureFileKeyVault, KeyVault, MemoryKeyVault, SystemKeyVault};

/// Why a key could not be created, found or opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// The operating system could not give random bytes.
    Random(String),
    /// The text is not a valid recovery phrase (unknown word, wrong number
    /// of words, or a typo caught by the phrase's checksum).
    InvalidPhrase(String),
    /// The phrase is valid but is not the one of this workspace.
    WrongPhrase,
    /// The keys file can't be read.
    DamagedKeysFile(String),
    /// The keys file was written by a newer version of Atelier.
    NewerKeysFile(u16),
    /// The keychain refused or failed (access denied, no keychain…).
    Vault(String),
}

impl fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyError::Random(reason) => {
                write!(formatter, "random bytes are not available: {reason}")
            }
            KeyError::InvalidPhrase(reason) => {
                write!(formatter, "this is not a valid recovery phrase: {reason}")
            }
            KeyError::WrongPhrase => {
                write!(
                    formatter,
                    "this recovery phrase is not the one of this workspace"
                )
            }
            KeyError::DamagedKeysFile(reason) => {
                write!(formatter, "the keys file is damaged: {reason}")
            }
            KeyError::NewerKeysFile(version) => write!(
                formatter,
                "the keys file was written by a newer version of Atelier (format {version})"
            ),
            KeyError::Vault(reason) => write!(formatter, "the keychain failed: {reason}"),
        }
    }
}

impl std::error::Error for KeyError {}

/// Fills `bytes` with random bytes from the operating system.
fn random_bytes(bytes: &mut [u8]) -> Result<(), KeyError> {
    getrandom::fill(bytes).map_err(|error| KeyError::Random(error.to_string()))
}
