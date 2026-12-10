//! The reminders still to ring, found in the index without opening any
//! page (ADR 0054).

use super::Workspace;
use crate::dates::CalendarDate;
use crate::ids::DocumentId;

/// One reminder to come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpcomingReminder {
    /// The page holding the date.
    pub page: DocumentId,
    /// The day and time it rings, on the computer's clock.
    pub rings_at: CalendarDate,
}

impl Workspace {
    /// The reminders that ring after `now`, soonest first, once per page and
    /// minute. Pages in the Bin stay silent, as do ticked to-dos.
    pub fn upcoming_reminders(&self, now: CalendarDate) -> Vec<UpcomingReminder> {
        let default_time = self.settings().default_reminder_time;
        let mut upcoming: Vec<UpcomingReminder> = self
            .index
            .values()
            .filter(|info| !self.is_in_trash(info.id))
            .flat_map(|info| {
                info.reminders
                    .iter()
                    .filter_map(move |date| date.rings_at(default_time))
                    .map(|rings_at| UpcomingReminder {
                        page: info.id,
                        rings_at,
                    })
            })
            .filter(|reminder| reminder.rings_at > now)
            .collect();
        upcoming.sort_by_key(|reminder| (reminder.rings_at, reminder.page.0));
        upcoming.dedup();
        upcoming
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Caret, PropertyType, Reminder, TextDate, TimeOfDay};

    fn day(day: u8) -> CalendarDate {
        CalendarDate::new(2026, 12, day).unwrap()
    }

    fn reminded(start: CalendarDate) -> TextDate {
        TextDate {
            reminder: Some(Reminder::AtTime),
            ..start.into()
        }
    }

    #[test]
    fn upcoming_reminders_come_soonest_first_and_never_from_the_bin() {
        let mut workspace = Workspace::new();
        let later = workspace.create_page("Later");
        let sooner = workspace.create_page("Sooner");
        for (page, date) in [(later, day(20)), (sooner, day(10)), (sooner, day(1))] {
            workspace.edit_page(page, |page| {
                page.insert_date(Caret::new(1, 0), reminded(date))
            });
        }
        let now = day(8).with_time(TimeOfDay::new(12, 0));
        let upcoming = workspace.upcoming_reminders(now);
        let pages: Vec<DocumentId> = upcoming.iter().map(|reminder| reminder.page).collect();
        assert_eq!(pages, [sooner, later]);
        assert_eq!(
            upcoming[0].rings_at,
            day(10).with_time(TimeOfDay::new(8, 0))
        );

        workspace.move_to_trash(sooner);
        assert_eq!(workspace.upcoming_reminders(now).len(), 1);
    }

    #[test]
    fn the_date_property_of_a_row_rings_too() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let due = workspace
            .add_property(books, "Due", PropertyType::Date)
            .unwrap();
        let row = workspace.add_database_row(books, "Dune").unwrap();
        workspace
            .set_property_value(row, due, reminded(day(10)).into())
            .unwrap();
        let now = day(8);

        let upcoming = workspace.upcoming_reminders(now);
        assert_eq!(upcoming.len(), 1);
        assert_eq!(upcoming[0].page, row);

        workspace.clear_property_value(row, due).unwrap();
        assert!(workspace.upcoming_reminders(now).is_empty());
    }
}
