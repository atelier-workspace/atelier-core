//! The workspace key: what SQLCipher encrypts the database with.

use std::fmt;

use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{KeyError, random_bytes};

/// Length of a workspace key, in bytes (256 bits).
pub const KEY_LENGTH: usize = 32;

/// The key that encrypts a workspace's database: 32 random bytes, created
/// with the workspace and never changed (ADR 0007).
///
/// It is wiped from memory when dropped, and never printed: `{:?}` shows
/// `WorkspaceKey(hidden)`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct WorkspaceKey([u8; KEY_LENGTH]);

impl WorkspaceKey {
    /// A new random key, from the operating system's random generator.
    pub fn generate() -> Result<Self, KeyError> {
        let mut key = Self([0; KEY_LENGTH]);
        random_bytes(&mut key.0)?;
        Ok(key)
    }

    /// A key read back from where it was stored (the keychain). Fails if the
    /// bytes don't have the length of a key.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, KeyError> {
        let bytes: [u8; KEY_LENGTH] = bytes.try_into().map_err(|_| {
            KeyError::Vault(format!(
                "a stored key has {} bytes instead of {KEY_LENGTH}",
                bytes.len()
            ))
        })?;
        Ok(Self(bytes))
    }

    /// The key's bytes, to store it.
    pub fn as_bytes(&self) -> &[u8; KEY_LENGTH] {
        &self.0
    }

    /// The key as SQLCipher expects a raw key: `x'…'` with 64 hexadecimal
    /// digits. A raw key is used as is, so opening the database doesn't
    /// spend time hardening a password.
    pub(crate) fn sqlcipher_raw_key(&self) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(3 + 2 * KEY_LENGTH));
        text.push_str("x'");
        for byte in self.0 {
            text.push_str(&format!("{byte:02x}"));
        }
        text.push('\'');
        text
    }
}

impl fmt::Debug for WorkspaceKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WorkspaceKey(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_new_keys_are_different() {
        let first = WorkspaceKey::generate().unwrap();
        let second = WorkspaceKey::generate().unwrap();
        assert_ne!(first.as_bytes(), second.as_bytes());
        assert_ne!(first.as_bytes(), &[0; KEY_LENGTH]);
    }

    #[test]
    fn a_key_is_never_printed() {
        let key = WorkspaceKey::from_bytes(&[0xab; KEY_LENGTH]).unwrap();
        assert_eq!(format!("{key:?}"), "WorkspaceKey(hidden)");
    }

    #[test]
    fn a_stored_key_of_the_wrong_length_is_refused() {
        assert!(matches!(
            WorkspaceKey::from_bytes(&[1; 31]),
            Err(KeyError::Vault(_))
        ));
    }

    #[test]
    fn the_raw_key_for_sqlcipher_is_64_hexadecimal_digits() {
        let key = WorkspaceKey::from_bytes(&[0xab; KEY_LENGTH]).unwrap();
        let raw = key.sqlcipher_raw_key();
        assert_eq!(raw.len(), 67);
        assert!(raw.starts_with("x'abab"));
        assert!(raw.ends_with("ab'"));
    }
}
