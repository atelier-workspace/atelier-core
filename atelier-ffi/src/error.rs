//! The one error type Swift sees: every failure of the core arrives as a
//! Swift `Error` with a message, never as a crash.

use std::fmt;

/// Why a call into Atelier failed.
#[derive(Debug, uniffi::Error)]
pub enum FfiError {
    /// The workspace could not be opened, read or saved. The message comes
    /// from the core (SQLite, the file system, the key vault).
    Store {
        /// What went wrong, in the core's words.
        message: String,
    },
    /// The workspace exists but its key is not on this device: the
    /// recovery phrase is needed (joining from it is not offered yet).
    Locked,
    /// The folder holds something this version doesn't open (an older or
    /// newer database, a missing database…).
    Unsupported {
        /// What was found.
        message: String,
    },
    /// The thread that owns the workspace has stopped (it panicked).
    CoreThreadStopped,
    /// The Swift side of a callback failed (the Keychain refused…).
    Callback {
        /// What the Swift side said.
        message: String,
    },
}

impl fmt::Display for FfiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store { message } => write!(formatter, "store error: {message}"),
            Self::Locked => write!(formatter, "the workspace needs its recovery phrase"),
            Self::Unsupported { message } => write!(formatter, "unsupported: {message}"),
            Self::CoreThreadStopped => write!(formatter, "the core thread has stopped"),
            Self::Callback { message } => write!(formatter, "callback failed: {message}"),
        }
    }
}

impl std::error::Error for FfiError {}

impl From<atelier_core::StoreError> for FfiError {
    fn from(error: atelier_core::StoreError) -> Self {
        Self::Store {
            message: error.to_string(),
        }
    }
}

/// A Swift implementation of a callback that failed in a way its signature
/// doesn't describe (it threw an unexpected error type).
impl From<uniffi::UnexpectedUniFFICallbackError> for FfiError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Callback {
            message: error.reason,
        }
    }
}
