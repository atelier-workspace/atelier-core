//! The text of a block: a list of runs, each a piece of text with its
//! styles.

use serde::Deserialize;
use serde_json::{Map, Value};

use super::super::ImportedTree;
use super::super::page_content::date_of;
use crate::block::{INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::dates::TextDate;
use crate::page::is_openable_address;

/// One run of text.
#[derive(Deserialize)]
pub(super) struct Run {
    insert: String,
    #[serde(default)]
    attributes: Map<String, Value>,
}

/// A text being built from runs.
#[derive(Default)]
pub(super) struct Text {
    pub text: String,
    pub marks: Vec<TextMark>,
    /// What was left out, for the report.
    pub notes: Vec<&'static str>,
}

impl Text {
    /// Adds plain text.
    pub fn push_plain(&mut self, plain: &str) {
        self.text
            .extend(plain.chars().filter(|&c| c != INLINE_OBJECT_CHARACTER));
    }

    /// Adds text linking to `address`, or followed by it when it can't be
    /// opened from Atelier.
    pub fn push_link(&mut self, shown: &str, address: &str) {
        let start = self.text.len();
        self.push_plain(if shown.is_empty() { address } else { shown });
        if is_openable_address(address) {
            self.mark(
                start,
                TextStyle::Link {
                    url: address.to_string(),
                },
            );
        } else if !shown.is_empty() && shown != address {
            self.push_plain(&format!(" ({address})"));
        }
    }

    /// Adds one run, with its styles and its mention or equation.
    pub fn push_run(&mut self, run: &Run, tree: &ImportedTree) {
        let attributes = &run.attributes;
        if let Some(mention) = attributes.get("mention") {
            return self.push_mention(mention, tree);
        }
        if let Some(latex) = attributes.get("formula").and_then(Value::as_str) {
            let latex = latex.replace(['\n', '\r'], " ");
            if !latex.trim().is_empty() {
                return self.push_object(TextStyle::Equation { latex });
            }
        }
        let start = self.text.len();
        self.push_plain(&run.insert);
        for (name, style) in [
            ("bold", TextStyle::Bold),
            ("italic", TextStyle::Italic),
            ("underline", TextStyle::Underline),
            ("strikethrough", TextStyle::Strikethrough),
            ("code", TextStyle::Code),
        ] {
            if attributes.get(name) == Some(&Value::Bool(true)) {
                self.mark(start, style);
            }
        }
        if let Some(address) = attributes.get("href").and_then(Value::as_str)
            && is_openable_address(address)
        {
            self.mark(
                start,
                TextStyle::Link {
                    url: address.to_string(),
                },
            );
        }
        if attributes.contains_key("font_color") || attributes.contains_key("bg_color") {
            self.notes.push("colours were left out");
        }
    }

    /// A mention of a page or of a date.
    fn push_mention(&mut self, mention: &Value, tree: &ImportedTree) {
        if let Some(page) = mention["page_id"].as_str() {
            match tree.find(page) {
                Some(document) => self.push_object(TextStyle::Mention { page: document.id }),
                None => {
                    self.push_plain("(page not imported)");
                    self.notes
                        .push("a mention of a page that isn't imported became text");
                }
            }
        } else if let Some(written) = mention["date"].as_str() {
            match date_of(written) {
                Some(date) => {
                    let date = match mention["include_time"] {
                        Value::Bool(true) => date,
                        _ => date.with_time(None),
                    };
                    self.push_object(TextStyle::Date {
                        date: TextDate::from(date),
                    });
                    if !mention["reminder_id"].is_null() {
                        self.notes.push("reminders on dates were left out");
                    }
                }
                None => self.push_plain(written),
            }
        } else if let Some(address) = mention["url"].as_str() {
            self.push_link("", address);
        } else {
            self.notes.push("a mention of an unknown kind was left out");
        }
    }

    /// An object (mention, date, equation), on one character.
    fn push_object(&mut self, style: TextStyle) {
        let start = self.text.len();
        self.text.push(INLINE_OBJECT_CHARACTER);
        self.mark(start, style);
    }

    /// Puts `style` from `start` to the end of the text.
    fn mark(&mut self, start: usize, style: TextStyle) {
        if start < self.text.len() {
            self.marks
                .push(TextMark::new(start..self.text.len(), style));
        }
    }
}
