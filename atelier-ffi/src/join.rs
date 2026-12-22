//! Joining a workspace another device holds, with its recovery phrase (ADR
//! 0086), from the iPad.
//!
//! 1. [`WorkspaceJoin::search`] looks for a device of the workspace: the
//!    app announces and browses with Bonjour, as for the sync.
//! 2. Once one is found, [`WorkspaceJoin::open_if_found`] makes the
//!    workspace, empty, and opens it.
//! 3. Its sync ([`AtelierWorkspace::start_sync`]) brings the documents:
//!    until the first are here,
//!    [`is_waiting_for_documents`](AtelierWorkspace::is_waiting_for_documents).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use atelier_core::{
    JoiningWorkspace, OpenedFolder, RecoveryPhrase, folder_with_phrase, open_workspace_folder,
};
use atelier_sync::{DeviceAddress, SyncConfig, SyncEvent, SyncService};

use crate::core_thread::CoreThread;
use crate::sync::{SyncAnnouncement, sockets};
use crate::vault::{ForeignKeyVault, SecretStore};
use crate::workspace::opened_state;
use crate::{AtelierWorkspace, FfiError};

/// The words of recovery phrases that start with `prefix`, at most `limit`:
/// offered while a word is typed.
#[uniffi::export]
pub fn phrase_words(prefix: String, limit: u32) -> Vec<String> {
    RecoveryPhrase::words_starting_with(&prefix.to_lowercase())
        .into_iter()
        .take(limit as usize)
        .map(str::to_string)
        .collect()
}

/// What the app hears while it looks for a workspace. Called on a thread of
/// the sync's: an implementation returns at once.
#[uniffi::export(with_foreign)]
pub trait JoinListener: Send + Sync {
    /// Something happened: try [`WorkspaceJoin::open_if_found`].
    fn something_happened(&self);
}

/// A folder waiting for the workspace another device holds. Nothing is
/// written in it before the workspace is found.
#[derive(uniffi::Object)]
pub struct WorkspaceJoin {
    secrets: Arc<dyn SecretStore>,
    announcement: SyncAnnouncement,
    /// `None` once the workspace is opened.
    search: Mutex<Option<Search>>,
}

struct Search {
    joining: JoiningWorkspace,
    service: SyncService,
}

#[uniffi::export]
impl WorkspaceJoin {
    /// Starts looking for the workspace whose recovery phrase is `phrase`,
    /// to join it in the empty `folder`.
    ///
    /// Fails with [`FfiError::AlreadyHere`] if one of `other_folders` (the
    /// workspaces already on this device) holds the workspace of `phrase`,
    /// with [`FfiError::Phrase`] if a word is missing or misspelt, and
    /// with [`FfiError::Unsupported`] if the folder holds a workspace. Any
    /// other valid phrase finds nothing: nobody can tell it is wrong.
    #[uniffi::constructor]
    pub fn search(
        folder: String,
        phrase: String,
        other_folders: Vec<String>,
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn JoinListener>,
    ) -> Result<Arc<Self>, FfiError> {
        let phrase = RecoveryPhrase::parse(&phrase)?;
        let others: Vec<PathBuf> = other_folders.into_iter().map(PathBuf::from).collect();
        if let Some(here) = folder_with_phrase(others.iter().map(PathBuf::as_path), &phrase)? {
            return Err(FfiError::AlreadyHere {
                folder: here.to_string_lossy().into_owned(),
            });
        }
        let mut vault = ForeignKeyVault::new(secrets.clone());
        let OpenedFolder::New(new_workspace) =
            open_workspace_folder(&PathBuf::from(folder), &mut vault)?
        else {
            return Err(FfiError::Unsupported {
                message: "a workspace can only be joined in an empty folder".to_string(),
            });
        };
        let joining = new_workspace.join(&phrase)?;
        let config = SyncConfig::for_joining(&joining, false)?;
        let service = SyncService::start_waking(config, move || listener.something_happened())
            .map_err(|error| FfiError::Store {
                message: error.to_string(),
            })?;
        Ok(Arc::new(Self {
            secrets,
            announcement: service.announcement().into(),
            search: Mutex::new(Some(Search { joining, service })),
        }))
    }

    /// What to announce with Bonjour while looking.
    pub fn announcement(&self) -> SyncAnnouncement {
        self.announcement.clone()
    }

    /// Bonjour found the service `name`: see
    /// [`AtelierWorkspace::device_found`].
    pub fn device_found(&self, name: String, addresses: Vec<String>, port: u16) {
        if let Some(search) = &*self.lock()
            && let Some(device) = DeviceAddress::announced(&name, sockets(&addresses, port))
        {
            search.service.found(&device);
        }
    }

    /// The service `name` left the network.
    pub fn device_lost(&self, name: String) {
        if let Some(search) = &*self.lock() {
            search.service.lost(&name);
        }
    }

    /// Once a device of the workspace answered, makes the workspace and
    /// opens it, still empty; `None` before that, and once opened. The search
    /// is over then: the app stops announcing it, and starts the workspace's
    /// own sync.
    ///
    /// Takes about as long as opening a workspace. If it fails, the folder is
    /// still empty: search again.
    pub fn open_if_found(&self) -> Result<Option<Arc<AtelierWorkspace>>, FfiError> {
        let mut search = self.lock();
        let found = search.as_ref().and_then(|search| {
            std::iter::from_fn(|| search.service.try_event()).find_map(|event| match event {
                SyncEvent::WorkspaceFound { workspace_id, .. } => Some(workspace_id),
                _ => None,
            })
        });
        let Some((
            workspace_id,
            Search {
                mut joining,
                service,
            },
        )) = found.zip(search.take_if(|_| found.is_some()))
        else {
            return Ok(None);
        };
        drop(service);
        let mut vault = ForeignKeyVault::new(self.secrets.clone());
        let core = CoreThread::start(move || {
            let workspace = joining.create(workspace_id, &mut vault)?;
            Ok(opened_state(workspace, None, &mut vault))
        })?;
        Ok(Some(Arc::new(AtelierWorkspace { core })))
    }
}

impl WorkspaceJoin {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Search>> {
        // A panic halfway leaves the search as it was, or gone.
        self.search.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
