//! The workspaces on this iPad: listing them, making a new one once its
//! recovery phrase was seen and checked, and taking one off the iPad.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use atelier_core::{
    NewWorkspace, OpenedFolder, WorkspaceSummary, open_workspace_folder, remove_workspace_folder,
    workspace_summary, workspaces_in,
};

use crate::core_thread::CoreThread;
use crate::sample::fill_sample_workspace;
use crate::vault::{ForeignKeyVault, SecretStore};
use crate::workspace::{backups_path, opened_state};
use crate::{AtelierWorkspace, FfiError};

/// A workspace kept on this iPad, seen without opening it.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceOnDevice {
    /// Its folder.
    pub folder: String,
    /// The workspace's id.
    pub id: String,
    /// The name the user gave it, empty if none; `nil` if it can't be read
    /// now (it is open, or its key isn't on this iPad).
    pub name: Option<String>,
    /// Whether this copy ever connected to another device; `nil` like
    /// `name`. If `false`, it may be the only copy.
    pub has_synced: Option<bool>,
}

impl From<WorkspaceSummary> for WorkspaceOnDevice {
    fn from(summary: WorkspaceSummary) -> Self {
        let (name, has_synced) = summary
            .contents
            .map(|contents| (contents.name, contents.has_synced))
            .unzip();
        Self {
            folder: summary.folder.to_string_lossy().into_owned(),
            id: summary.workspace_id.0.to_string(),
            name,
            has_synced,
        }
    }
}

/// The workspace in `folder`, `nil` if it holds none.
#[uniffi::export]
pub fn workspace_at(
    folder: String,
    secrets: Arc<dyn SecretStore>,
) -> Result<Option<WorkspaceOnDevice>, FfiError> {
    let vault = ForeignKeyVault::new(secrets);
    Ok(workspace_summary(&PathBuf::from(folder), &vault)?.map(Into::into))
}

/// The workspaces in the folders directly under `root`.
#[uniffi::export]
pub fn workspaces_under(
    root: String,
    secrets: Arc<dyn SecretStore>,
) -> Result<Vec<WorkspaceOnDevice>, FfiError> {
    let vault = ForeignKeyVault::new(secrets);
    let listed = workspaces_in(&PathBuf::from(root), &vault)?;
    Ok(listed.into_iter().map(Into::into).collect())
}

/// Takes the workspace in `folder` off this iPad: its folder, its backups
/// and its keys. The other devices keep their copies.
///
/// Fails if the workspace is open: the app closes it first.
#[uniffi::export]
pub fn remove_workspace(folder: String, secrets: Arc<dyn SecretStore>) -> Result<(), FfiError> {
    let folder = PathBuf::from(folder);
    let mut vault = ForeignKeyVault::new(secrets);
    let summary = workspace_summary(&folder, &vault)?;
    remove_workspace_folder(&folder, &mut vault)?;
    if let Some(summary) = summary {
        let backups = backups_path(&folder, summary.workspace_id);
        match std::fs::remove_dir_all(&backups) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(FfiError::Store {
                    message: format!("the backups could not be deleted: {error}"),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// A workspace about to be made: its recovery phrase is shown, and checked,
/// before anything of it is written.
#[derive(uniffi::Object)]
pub struct WorkspaceDraft {
    secrets: Arc<dyn SecretStore>,
    phrase: String,
    /// `None` once the workspace is made.
    new_workspace: Arc<Mutex<Option<NewWorkspace>>>,
}

#[uniffi::export]
impl WorkspaceDraft {
    /// Draws the recovery phrase of a workspace to make in the empty
    /// `folder`.
    ///
    /// Fails with [`FfiError::Unsupported`] if the folder holds a workspace.
    #[uniffi::constructor]
    pub fn new(folder: String, secrets: Arc<dyn SecretStore>) -> Result<Arc<Self>, FfiError> {
        let mut vault = ForeignKeyVault::new(secrets.clone());
        let OpenedFolder::New(new_workspace) =
            open_workspace_folder(&PathBuf::from(folder), &mut vault)?
        else {
            return Err(FfiError::Unsupported {
                message: "a workspace can only be made in an empty folder".to_string(),
            });
        };
        Ok(Arc::new(Self {
            secrets,
            phrase: new_workspace.phrase().words().join(" "),
            new_workspace: Arc::new(Mutex::new(Some(new_workspace))),
        }))
    }

    /// The recovery phrase, its words apart by spaces.
    pub fn phrase(&self) -> String {
        self.phrase.clone()
    }

    /// Makes the workspace and opens it, empty or `with_sample` documents.
    ///
    /// Fails if it was already made. After another failure it can be tried
    /// again, with the same phrase.
    pub fn create(&self, with_sample: bool) -> Result<Arc<AtelierWorkspace>, FfiError> {
        let draft = self.new_workspace.clone();
        let mut vault = ForeignKeyVault::new(self.secrets.clone());
        let core = CoreThread::start(move || {
            // A panic halfway leaves the draft as it was.
            let mut draft = draft.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(new_workspace) = draft.as_mut() else {
                return Err(FfiError::Unsupported {
                    message: "this workspace was already made".to_string(),
                });
            };
            let mut workspace = new_workspace.create(&mut vault)?;
            *draft = None;
            if with_sample {
                fill_sample_workspace(&mut workspace)?;
            }
            Ok(opened_state(workspace, None, &mut vault))
        })?;
        Ok(Arc::new(AtelierWorkspace { core }))
    }
}
