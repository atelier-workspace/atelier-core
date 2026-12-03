//! Which versions of Atelier made and changed a workspace: what Settings ›
//! About shows (ADR 0039 in the docs repository).
//!
//! The database keeps them in its `meta` table: `created_by_version` when
//! it is created, then, at each upgrade (ADR 0037), `written_by_version`
//! (the version that upgraded it), `upgraded_from_version` and
//! `upgraded_at`. Workspaces made before these rows existed simply don't
//! say.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jiff::tz::TimeZone;

use crate::storage::SCHEMA_VERSION;

/// The versions behind a workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceVersions {
    /// Its format: the layout version of its database
    /// ([`SCHEMA_VERSION`] once open).
    pub format: u32,
    /// The version of Atelier that created it, if it says.
    pub created_by: Option<String>,
    /// Its last upgrade to a newer format, if it had one.
    pub last_upgrade: Option<WorkspaceUpgrade>,
}

impl Default for WorkspaceVersions {
    /// A workspace in this build's format, with no history (one in memory).
    fn default() -> Self {
        Self {
            format: SCHEMA_VERSION,
            created_by: None,
            last_upgrade: None,
        }
    }
}

/// An upgrade of the workspace to a newer format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceUpgrade {
    /// The version of Atelier that did it.
    pub by: String,
    /// The version that wrote the workspace before, if it said.
    pub from: Option<String>,
    /// When, if it was written down.
    pub at: Option<SystemTime>,
}

impl WorkspaceUpgrade {
    /// The day of the upgrade in the computer's time zone, as Settings
    /// shows it: "14 December 2026". `None` if the time isn't known.
    pub fn date_text(&self) -> Option<String> {
        let timestamp = jiff::Timestamp::try_from(self.at?).ok()?;
        let local_time = TimeZone::system().to_datetime(timestamp);
        Some(local_time.strftime("%-d %B %Y").to_string())
    }
}

/// How `upgraded_at` is written in the database: whole seconds since
/// 1970, as text.
pub(crate) fn time_to_text(time: SystemTime) -> String {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

/// Reads `upgraded_at` back; `None` if it isn't a number of seconds.
pub(crate) fn time_from_text(text: &str) -> Option<SystemTime> {
    let seconds: u64 = text.parse().ok()?;
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upgrade_time_reads_back_to_the_second() {
        let time = UNIX_EPOCH + Duration::from_secs(1_797_000_000);
        assert_eq!(time_from_text(&time_to_text(time)), Some(time));
        assert_eq!(time_from_text("yesterday"), None);
    }

    #[test]
    fn the_date_is_written_day_month_year() {
        let upgrade = WorkspaceUpgrade {
            by: "0.2.0".to_string(),
            from: Some("0.1.0".to_string()),
            // Midday UTC: the same day from UTC-11 to UTC+11.
            at: Some(UNIX_EPOCH + Duration::from_secs(1_797_249_600)),
        };
        assert_eq!(upgrade.date_text().as_deref(), Some("14 December 2026"));
        let unknown_time = WorkspaceUpgrade {
            at: None,
            ..upgrade
        };
        assert_eq!(unknown_time.date_text(), None);
    }
}
