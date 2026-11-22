//! The settings of a workspace (ADR 0014): choices the user makes once,
//! shown on the app's Settings page.
//!
//! They live **in the workspace**, saved in its encrypted database with the
//! pages, not in a file of the app: each workspace has its own, and they
//! will follow the pages when sync comes. Changing a setting is saved like
//! an edit, but is not a step of undo (as in every app's settings).

use serde::{Deserialize, Serialize};

use crate::dates::TimeOfDay;

/// The time a reminder on a date without a time rings, until the user
/// changes it: 8:00 AM.
const DEFAULT_REMINDER_HOUR: u8 = 8;

/// The settings of a workspace. A new workspace starts with
/// [`WorkspaceSettings::default`].
///
/// Saved with a format version (see `storage::format`): a new field needs
/// a new version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSettings {
    /// When a reminder on a date without a time rings, on the day (or the
    /// days before) it is set for. 8:00 AM by default.
    pub default_reminder_time: TimeOfDay,
}

impl WorkspaceSettings {
    /// Whether every setting is in its range. Always true, except for
    /// settings read from a damaged database.
    pub(crate) fn is_valid(&self) -> bool {
        self.default_reminder_time.is_valid()
    }
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            default_reminder_time: TimeOfDay::new(DEFAULT_REMINDER_HOUR, 0)
                .expect("8:00 is a time of day"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caret::Caret;
    use crate::workspace::{PageCaret, Workspace};

    fn half_past_nine() -> WorkspaceSettings {
        WorkspaceSettings {
            default_reminder_time: TimeOfDay::new(9, 30).unwrap(),
        }
    }

    #[test]
    fn a_new_workspace_has_the_default_settings() {
        assert_eq!(*Workspace::new().settings(), WorkspaceSettings::default());
    }

    #[test]
    fn changing_a_setting_is_saved_but_never_undone() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        workspace.save_changes().unwrap();
        let revision = workspace.revision();

        workspace.set_settings(half_past_nine());
        assert_eq!(*workspace.settings(), half_past_nine());
        assert!(workspace.has_unsaved_changes());
        assert!(workspace.revision() > revision, "the autosave notices it");

        let caret = PageCaret {
            page,
            caret: Caret::new(0, 0),
        };
        workspace.undo(caret);
        assert_eq!(*workspace.settings(), half_past_nine(), "not an undo step");
        workspace.save_changes().unwrap();
        assert!(!workspace.has_unsaved_changes());
    }

    #[test]
    fn setting_the_same_settings_changes_nothing() {
        let mut workspace = Workspace::new();
        let revision = workspace.revision();
        workspace.set_settings(WorkspaceSettings::default());
        assert!(!workspace.has_unsaved_changes());
        assert_eq!(workspace.revision(), revision);
    }

    #[test]
    fn reminders_ring_at_eight_by_default() {
        let settings = WorkspaceSettings::default();
        assert_eq!(
            settings.default_reminder_time,
            TimeOfDay::new(8, 0).unwrap()
        );
    }
}
