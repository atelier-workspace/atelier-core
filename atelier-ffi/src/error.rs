//! The one error type Swift sees: every failure of the core arrives as a
//! Swift `Error` with a message, never as a crash.

use std::fmt;

use atelier_core::{KeyError, StoreError};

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
    /// recovery phrase is needed
    /// ([`AtelierWorkspace::unlock`](crate::AtelierWorkspace::unlock)).
    Locked,
    /// The recovery phrase typed is not one (a word missing or misspelt), or
    /// not this workspace's.
    Phrase {
        /// What is wrong with it.
        message: String,
    },
    /// The folder holds something this version doesn't open (an older or
    /// newer database, a missing database…).
    Unsupported {
        /// What was found.
        message: String,
    },
    /// The workspace to join is already on this device.
    AlreadyHere {
        /// The folder that holds it.
        folder: String,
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
            Self::Phrase { message } => write!(formatter, "recovery phrase: {message}"),
            Self::Unsupported { message } => write!(formatter, "unsupported: {message}"),
            Self::AlreadyHere { folder } => {
                write!(formatter, "this workspace is already here, in {folder}")
            }
            Self::CoreThreadStopped => write!(formatter, "the core thread has stopped"),
            Self::Callback { message } => write!(formatter, "callback failed: {message}"),
        }
    }
}

impl std::error::Error for FfiError {}

impl From<KeyError> for FfiError {
    fn from(error: KeyError) -> Self {
        let message = error.to_string();
        match error {
            KeyError::InvalidPhrase(_) | KeyError::WrongPhrase => Self::Phrase { message },
            _ => Self::Store { message },
        }
    }
}

impl From<StoreError> for FfiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Key(error @ (KeyError::InvalidPhrase(_) | KeyError::WrongPhrase)) => {
                Self::from(error)
            }
            error => Self::Store {
                message: error.to_string(),
            },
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
