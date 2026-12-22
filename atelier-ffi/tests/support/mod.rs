//! A keychain in memory for the integration tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use atelier_ffi::{FfiError, SecretStore};

#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, Vec<u8>>>);

impl MemorySecrets {
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The names of what is kept.
    pub fn accounts(&self) -> Vec<String> {
        self.0.lock().unwrap().keys().cloned().collect()
    }
}

impl SecretStore for MemorySecrets {
    fn read_secret(&self, account: String) -> Result<Option<Vec<u8>>, FfiError> {
        Ok(self.0.lock().unwrap().get(&account).cloned())
    }

    fn write_secret(&self, account: String, secret: Vec<u8>) -> Result<(), FfiError> {
        self.0.lock().unwrap().insert(account, secret);
        Ok(())
    }

    fn delete_secret(&self, account: String) -> Result<(), FfiError> {
        self.0.lock().unwrap().remove(&account);
        Ok(())
    }
}
