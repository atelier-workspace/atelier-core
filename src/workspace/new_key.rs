//! What a device gives another one that hasn't heard yet of the atelier's
//! new recovery phrase (ADR 0106 §10).

use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::{FormerKey, SyncDeviceId};
use crate::crypto::{KEY_LENGTH, KeyError, RecoveryPhrase, WorkspaceKey};

/// The atelier's new recovery phrase, which gives its key, and the keys it
/// replaced. Never printed: `{:?}` shows `NewKey(hidden)`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct NewKey {
    phrase: Vec<u8>,
    former: Vec<Former>,
}

/// A [`FormerKey`], as it is sent.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct Former {
    key: [u8; KEY_LENGTH],
    devices: Vec<[u8; 32]>,
}

impl fmt::Debug for NewKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("NewKey(hidden)")
    }
}

impl NewKey {
    pub(crate) fn new(phrase: &RecoveryPhrase, former_keys: &[FormerKey]) -> Self {
        NewKey {
            phrase: phrase.secret().to_vec(),
            former: former_keys
                .iter()
                .map(|former| Former {
                    key: *former.key.as_bytes(),
                    devices: former.devices.iter().map(|device| device.0).collect(),
                })
                .collect(),
        }
    }

    /// The new recovery phrase.
    pub(crate) fn phrase(&self) -> Result<RecoveryPhrase, KeyError> {
        RecoveryPhrase::from_secret(&self.phrase)
    }

    /// The keys it replaced, the last one included.
    ///
    /// # Errors
    ///
    /// None for a key made by [`Atelier::new_key`](crate::Atelier::new_key).
    pub fn former_keys(&self) -> Result<Vec<FormerKey>, KeyError> {
        self.former
            .iter()
            .map(|former| {
                Ok(FormerKey {
                    key: WorkspaceKey::from_bytes(&former.key)?,
                    devices: former.devices.iter().copied().map(SyncDeviceId).collect(),
                })
            })
            .collect()
    }

    /// Which of two new keys every device keeps, when two devices changed
    /// the phrase without hearing of each other. Nothing says which came
    /// first, so any order does, as long as all devices agree on it.
    pub fn wins_over(&self, other: &NewKey) -> bool {
        self.phrase > other.phrase
    }
}
