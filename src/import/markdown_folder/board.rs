//! A note laid out as a board: a heading per column, a task per card. It
//! becomes a database with a board view.

use super::blocks::{indentation_width, without_block_identifier};
use super::frontmatter::{self, Frontmatter};
use super::inline::date_at_start;
use crate::database::{OptionColor, PropertyType, PropertyValue, SelectOption};
use crate::dates::{Reminder, TimeOfDay};
use crate::import::{
    ImportedDatabase, ImportedLayout, ImportedProperty, ImportedRow, ImportedView,
};

/// The colours given to the columns, in turn.
const COLUMN_COLORS: [OptionColor; 5] = [
    OptionColor::Gray,
    OptionColor::Blue,
    OptionColor::Green,
    OptionColor::Orange,
    OptionColor::Purple,
];

/// One card of a board.
#[derive(Debug)]
pub(super) struct Card {
    /// Its first line, without any formatting.
    pub title: String,
    /// What its page holds: empty when the title says it all.
    pub text: String,
    /// Its column, in [`Board::columns`].
    column: usize,
    done: bool,
    date: Option<crate::dates::CalendarDate>,
}

/// A board read from a note.
#[derive(Debug, Default)]
pub(super) struct Board {
    columns: Vec<String>,
    cards: Vec<Card>,
}

impl Board {
    /// The board a note describes, if its properties say it is one.
    pub fn read(note: &str) -> Option<Self> {
        let (Frontmatter::Properties(properties), body) = frontmatter::split(note) else {
            return None;
        };
        properties
            .iter()
            .find(|(name, _)| name == "kanban-plugin")?;
        let mut board = Self::default();
        // The lines of the card being read.
        let mut card: Option<(bool, Vec<&str>)> = None;
        for line in body.lines() {
            // The board's own settings end it.
            if line.starts_with("%%") {
                break;
            }
            if let Some(column) = line.strip_prefix("## ") {
                board.end_card(card.take());
                board.columns.push(column.trim().to_string());
            } else if let Some(item) = line.strip_prefix("- [") {
                board.end_card(card.take());
                let mut characters = item.chars();
                let state = characters.next().unwrap_or(' ');
                let first = characters.as_str().strip_prefix(']').unwrap_or_default();
                if !board.columns.is_empty() {
                    card = Some((state != ' ', vec![first.trim()]));
                }
            } else if indentation_width(line) >= 2
                && let Some((_, lines)) = &mut card
            {
                lines.push(line.trim());
            } else {
                board.end_card(card.take());
            }
        }
        board.end_card(card.take());
        Some(board)
    }

    /// Its cards, column after column.
    pub fn cards(&self) -> &[Card] {
        &self.cards
    }

    fn end_card(&mut self, card: Option<(bool, Vec<&str>)>) {
        let Some((done, lines)) = card else {
            return;
        };
        let mut date = None;
        let mut time = None;
        let mut kept = Vec::new();
        for line in lines {
            let (line, found) = without_marker(without_block_identifier(line), "@{");
            date = date.or_else(|| found.and_then(|found| date_at_start(&found)));
            let (line, found) = without_marker(&line, "@@{");
            time = time.or_else(|| found.and_then(|found| time_of(&found)));
            kept.push(line.trim().to_string());
        }
        // A card's line breaks are written as tags.
        let text = kept.join("\n").replace("<br>", "\n").trim().to_string();
        let title = plain(text.lines().next().unwrap_or_default());
        let date = date.map(|date| {
            let day = date.start;
            day.with_time(time)
        });
        self.cards.push(Card {
            text: if text == title { String::new() } else { text },
            title,
            column: self.columns.len() - 1,
            done,
            date,
        });
    }

    /// The database holding the cards, whose pages are `rows`, in the same
    /// order.
    pub fn database(&self, rows: &[usize]) -> ImportedDatabase {
        let options: Vec<SelectOption> = self
            .columns
            .iter()
            .zip(COLUMN_COLORS.iter().cycle())
            .map(|(name, &color)| SelectOption::new(name.clone(), color))
            .collect();
        let has_dates = self.cards.iter().any(|card| card.date.is_some());
        let has_done = self.cards.iter().any(|card| card.done);
        let mut properties = vec![ImportedProperty {
            name: "Status".to_string(),
            kind: PropertyType::Select {
                options: options.clone(),
            },
        }];
        let date_property = has_dates.then(|| {
            properties.push(ImportedProperty {
                name: "Date".to_string(),
                kind: PropertyType::Date,
            });
            properties.len() - 1
        });
        let done_property = has_done.then(|| {
            properties.push(ImportedProperty {
                name: "Done".to_string(),
                kind: PropertyType::Checkbox,
            });
            properties.len() - 1
        });
        let rows = self
            .cards
            .iter()
            .zip(rows)
            .map(|(card, &document)| {
                let mut values = vec![(0, PropertyValue::Select(options[card.column].id))];
                if let (Some(property), Some(start)) = (date_property, card.date) {
                    let rings = !card.done && self.columns[card.column] != "Archive";
                    let value = PropertyValue::Date {
                        start,
                        end: None,
                        reminder: rings.then_some(Reminder::AtTime),
                    };
                    values.push((property, value));
                }
                if let (Some(property), true) = (done_property, card.done) {
                    values.push((property, PropertyValue::Checkbox(true)));
                }
                ImportedRow {
                    document,
                    values,
                    files: Vec::new(),
                }
            })
            .collect();
        ImportedDatabase {
            title_name: "Name".to_string(),
            properties,
            rows,
            views: vec![ImportedView {
                name: Some("Board".to_string()),
                layout: ImportedLayout::Board { group_by: Some(0) },
                ..ImportedView::default()
            }],
            notes: vec!["a board became a database shown in columns".to_string()],
        }
    }
}

/// A line without its first `marker…}`, and what was between.
fn without_marker(line: &str, marker: &str) -> (String, Option<String>) {
    if let Some((before, after)) = line.split_once(marker)
        && let Some((inside, rest)) = after.split_once('}')
    {
        return (
            format!("{}{rest}", before.trim_end()),
            Some(inside.to_string()),
        );
    }
    (line.to_string(), None)
}

/// `HH:mm` as a time of day.
fn time_of(written: &str) -> Option<TimeOfDay> {
    let (hour, minute) = written.split_once(':')?;
    TimeOfDay::new(hour.parse().ok()?, minute.parse().ok()?)
}

/// A line as a title: links as their names, no style markers, no
/// embedded files.
pub(super) fn plain(line: &str) -> String {
    let mut title = String::new();
    let mut rest = line;
    while let Some(next) = rest.chars().next() {
        let embedded = rest.starts_with("![[");
        if let Some(inside) = rest.strip_prefix("![[").or_else(|| rest.strip_prefix("[["))
            && let Some((link, after)) = inside.split_once("]]")
        {
            if !embedded {
                let name = link.rsplit_once('|').map_or_else(
                    || link.rsplit('/').next().unwrap_or(link),
                    |(_, shown)| shown,
                );
                title.push_str(name);
            }
            rest = after;
            continue;
        }
        if let Some(after) = ["**", "__", "~~", "==", "`"]
            .iter()
            .find_map(|marker| rest.strip_prefix(marker))
        {
            rest = after;
            continue;
        }
        title.push(next);
        rest = &rest[next.len_utf8()..];
    }
    title.trim().to_string()
}
