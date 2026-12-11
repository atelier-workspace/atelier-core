//! The text of a block: one string holding its styles inline, close to
//! Markdown, with a few tags (`<u>`, `<font>`, `<mention>`).
//!
//! Anything that isn't well-formed markup stays text: an import never fails
//! on a text.

use serde_json::Value;

use super::super::ImportedTree;
use super::super::page_content::date_of;
use crate::block::{INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::dates::TextDate;
use crate::page::is_openable_address;

/// How a link to another document of the bundle is written.
const OBJECT_ADDRESS: &str = "anytype://object?objectId=";
/// The id of a day, written in mentions and link blocks.
pub(super) const DATE_ID: &str = "_date_";

/// A text read: what is shown, its styles and what was left out.
#[derive(Default)]
pub(super) struct Parsed {
    pub text: String,
    pub marks: Vec<TextMark>,
    pub notes: Vec<&'static str>,
}

/// A style opened and not closed yet.
struct Opening {
    kind: Delimiter,
    /// Where its text starts in the parsed text.
    start: usize,
    /// What was written, put back as text if it is never closed.
    written: String,
}

/// What opens a style.
#[derive(Clone, PartialEq)]
enum Delimiter {
    Bold,
    Italic,
    Strikethrough,
    Link,
    Underline,
    Font,
    /// A mention, of the document with this id.
    Mention(String),
}

/// The state of a text being parsed.
struct Parser<'a> {
    source: &'a str,
    position: usize,
    tree: &'a ImportedTree,
    open: Vec<Opening>,
    out: Parsed,
}

/// Reads the inline markup of `source`.
pub(super) fn parse(source: &str, tree: &ImportedTree) -> Parsed {
    let mut parser = Parser {
        source,
        position: 0,
        tree,
        open: Vec::new(),
        out: Parsed::default(),
    };
    while let Some(next) = parser.rest().chars().next() {
        parser.step(next);
    }
    parser.give_back_unclosed();
    parser.out
}

impl<'a> Parser<'a> {
    /// What is left to read.
    fn rest(&self) -> &'a str {
        &self.source[self.position..]
    }

    /// Reads one construct starting with `next`.
    fn step(&mut self, next: char) {
        let read = match next {
            '\\' => self.escape(),
            '&' => self.entity(),
            '`' => self.code(),
            '$' => self.equation(),
            '*' => self.stars(),
            '_' => self.underscores(),
            '~' => self.tildes(),
            '[' => {
                self.opens(Delimiter::Link, 1);
                true
            }
            ']' => self.link_end(),
            '<' => self.tag(),
            _ => false,
        };
        if !read {
            self.push(next);
            self.position += next.len_utf8();
        }
    }

    /// Adds a character of text.
    fn push(&mut self, character: char) {
        if character != INLINE_OBJECT_CHARACTER {
            self.out.text.push(character);
        }
    }

    /// Opens a style written on the next `length` bytes.
    fn opens(&mut self, kind: Delimiter, length: usize) {
        self.open.push(Opening {
            kind,
            start: self.out.text.len(),
            written: self.rest()[..length].to_string(),
        });
        self.position += length;
    }

    /// The innermost opening of `kind`, taken out of the open ones, and
    /// where it was: those from there on were opened inside it.
    fn take(&mut self, kind: impl Fn(&Delimiter) -> bool) -> Option<(usize, Opening)> {
        let index = self.open.iter().rposition(|opening| kind(&opening.kind))?;
        Some((index, self.open.remove(index)))
    }

    /// Whether the innermost opening is `kind`.
    fn innermost_is(&self, kind: &Delimiter) -> bool {
        self.open
            .last()
            .is_some_and(|opening| &opening.kind == kind)
    }

    /// Puts `style` from `start` to the end of the text.
    fn mark(&mut self, start: usize, style: TextStyle) {
        if start < self.out.text.len() {
            self.out
                .marks
                .push(TextMark::new(start..self.out.text.len(), style));
        }
    }

    fn escape(&mut self) -> bool {
        let Some(escaped) = self.rest()[1..].chars().next() else {
            return false;
        };
        if !escaped.is_ascii_punctuation() {
            return false;
        }
        self.push(escaped);
        self.position += 1 + escaped.len_utf8();
        true
    }

    fn entity(&mut self) -> bool {
        let Some((character, length)) = entity_at(self.rest()) else {
            return false;
        };
        self.push(character);
        self.position += length;
        true
    }

    /// A code span: its content is taken as written.
    fn code(&mut self) -> bool {
        let rest = self.rest();
        let ticks = rest.len() - rest.trim_start_matches('`').len();
        let content = &rest[ticks..];
        let mut from = 0;
        while let Some(found) = content[from..].find('`') {
            let start = from + found;
            let run = content[start..].len() - content[start..].trim_start_matches('`').len();
            if run == ticks {
                let mut code = &content[..start];
                let padded = code.starts_with(' ') && code.ends_with(' ');
                if padded && !code.trim().is_empty() {
                    code = &code[1..code.len() - 1];
                }
                let at = self.out.text.len();
                code.chars().for_each(|character| self.push(character));
                self.mark(at, TextStyle::Code);
                self.position += ticks + start + run;
                return true;
            }
            from = start + run;
        }
        // Never closed: the backticks are text.
        self.out.text.push_str(&rest[..ticks]);
        self.position += ticks;
        true
    }

    /// A formula between dollars. Prices stay text: nothing but the formula
    /// touches the dollars, and no digit follows the closing one.
    fn equation(&mut self) -> bool {
        let inside = &self.rest()[1..];
        let Some(end) = inside.find('$') else {
            return false;
        };
        let latex = &inside[..end];
        let touching = !latex.starts_with(char::is_whitespace)
            && !latex.ends_with(char::is_whitespace)
            && !inside[end + 1..].starts_with(|c: char| c.is_ascii_digit());
        if latex.is_empty() || latex.contains('\n') || latex.ends_with('\\') || !touching {
            return false;
        }
        let start = self.out.text.len();
        self.out.text.push(INLINE_OBJECT_CHARACTER);
        let latex = latex.to_string();
        self.position += end + 2;
        self.mark(start, TextStyle::Equation { latex });
        true
    }

    /// `*` is italic, `**` bold, `***` both.
    fn stars(&mut self) -> bool {
        let rest = self.rest();
        let mut run = rest.len() - rest.trim_start_matches('*').len();
        let before = self.source[..self.position].chars().next_back();
        let after = rest[run..].chars().next();
        if before.is_some_and(|before| !before.is_whitespace()) {
            loop {
                if run >= 2 && self.innermost_is(&Delimiter::Bold) {
                    self.close_style(Delimiter::Bold, TextStyle::Bold, 2);
                    run -= 2;
                } else if run >= 1 && self.innermost_is(&Delimiter::Italic) {
                    self.close_style(Delimiter::Italic, TextStyle::Italic, 1);
                    run -= 1;
                } else {
                    break;
                }
            }
        }
        if after.is_some_and(|after| !after.is_whitespace()) {
            while run >= 2 {
                self.opens(Delimiter::Bold, 2);
                run -= 2;
            }
            if run == 1 {
                self.opens(Delimiter::Italic, 1);
                run = 0;
            }
        }
        for _ in 0..run {
            self.push('*');
            self.position += 1;
        }
        true
    }

    /// Like stars, but never inside a word (`snake_case` stays text).
    fn underscores(&mut self) -> bool {
        let rest = self.rest();
        let run = rest.len() - rest.trim_start_matches('_').len();
        let before = self.source[..self.position].chars().next_back();
        let after = rest[run..].chars().next();
        let in_word = |character: Option<char>| character.is_some_and(char::is_alphanumeric);
        let (kind, style) = match run {
            1 => (Delimiter::Italic, TextStyle::Italic),
            2 => (Delimiter::Bold, TextStyle::Bold),
            _ => {
                rest[..run]
                    .chars()
                    .for_each(|character| self.push(character));
                self.position += run;
                return true;
            }
        };
        if !in_word(after) && self.innermost_is(&kind) {
            self.close_style(kind, style, run);
        } else if !in_word(before) && after.is_some_and(|after| !after.is_whitespace()) {
            self.opens(kind, run);
        } else {
            rest[..run]
                .chars()
                .for_each(|character| self.push(character));
            self.position += run;
        }
        true
    }

    /// `~~` is strikethrough; any other run of tildes is text.
    fn tildes(&mut self) -> bool {
        let rest = self.rest();
        let run = rest.len() - rest.trim_start_matches('~').len();
        if run != 2 {
            self.out.text.push_str(&rest[..run]);
            self.position += run;
        } else if self.innermost_is(&Delimiter::Strikethrough) {
            self.close_style(Delimiter::Strikethrough, TextStyle::Strikethrough, 2);
        } else {
            self.opens(Delimiter::Strikethrough, 2);
        }
        true
    }

    /// Closes the innermost `kind`, whose closing is `length` bytes.
    fn close_style(&mut self, kind: Delimiter, style: TextStyle, length: usize) {
        if let Some((_, opening)) = self.take(|open| *open == kind) {
            self.mark(opening.start, style);
        }
        self.position += length;
    }

    /// `](address)` closing a link.
    fn link_end(&mut self) -> bool {
        if !self.open.iter().any(|open| open.kind == Delimiter::Link) {
            return false;
        }
        let Some((address, length)) = destination(&self.rest()[1..]) else {
            // A `[` without its address is text.
            if let Some((index, opening)) = self.take(|open| *open == Delimiter::Link) {
                self.give_back(index, opening);
            }
            return false;
        };
        let Some((inner, opening)) = self.take(|open| *open == Delimiter::Link) else {
            return false;
        };
        self.position += 1 + length;
        if let Some(object) = address.strip_prefix(OBJECT_ADDRESS) {
            self.mention(opening.start, inner, object);
        } else if is_openable_address(&address) {
            self.mark(opening.start, TextStyle::Link { url: address });
        } else if self.out.text[opening.start..] != address {
            self.out.text.push_str(&format!(" ({address})"));
        }
        true
    }

    /// One of the tags; any other `<` is text.
    fn tag(&mut self) -> bool {
        let rest = self.rest();
        let Some(end) = rest.find('>') else {
            return false;
        };
        let inside = &rest[1..end];
        let length = end + 1;
        match inside {
            "u" => self.opens(Delimiter::Underline, length),
            "/u" => {
                let Some((_, opening)) = self.take(|open| *open == Delimiter::Underline) else {
                    return false;
                };
                self.mark(opening.start, TextStyle::Underline);
                self.position += length;
            }
            "/font" => {
                if self.take(|open| *open == Delimiter::Font).is_none() {
                    return false;
                }
                self.out.notes.push("colours were left out");
                self.position += length;
            }
            "/mention" => {
                let mention = |open: &Delimiter| matches!(open, Delimiter::Mention(_));
                let Some((inner, opening)) = self.take(mention) else {
                    return false;
                };
                self.position += length;
                if let Delimiter::Mention(object) = opening.kind {
                    self.mention(opening.start, inner, &object);
                }
            }
            _ if inside.starts_with("font ") => self.opens(Delimiter::Font, length),
            _ if inside.starts_with("mention ") => {
                let Some(object) = attribute(inside, "object_id") else {
                    return false;
                };
                self.opens(Delimiter::Mention(object), length);
            }
            _ => return false,
        }
        true
    }

    /// Replaces the text from `start` by a mention of `object`: a document
    /// of the bundle, or a day. The styles left open inside, the openings
    /// from `inner` on, go with the replaced text.
    fn mention(&mut self, start: usize, inner: usize, object: &str) {
        let style = match object.strip_prefix(DATE_ID) {
            Some(day) => date_of(day).map(|date| TextStyle::Date {
                date: TextDate::from(date),
            }),
            None => self
                .tree
                .find(object)
                .map(|document| TextStyle::Mention { page: document.id }),
        };
        let Some(style) = style else {
            self.out
                .notes
                .push("a mention of a page that isn't imported became text");
            return;
        };
        self.open.truncate(inner);
        self.out.text.truncate(start);
        self.out.marks.retain_mut(|mark| {
            mark.range.end = mark.range.end.min(start);
            mark.range.start < mark.range.end
        });
        self.out.text.push(INLINE_OBJECT_CHARACTER);
        self.mark(start, style);
    }

    /// Puts an opening that was never closed back into the text. The
    /// openings from `inner` on come after it.
    fn give_back(&mut self, inner: usize, opening: Opening) {
        let at = opening.start;
        let length = opening.written.len();
        self.out.text.insert_str(at, &opening.written);
        for mark in &mut self.out.marks {
            if mark.range.start >= at {
                mark.range.start += length;
                mark.range.end += length;
            } else if mark.range.end > at {
                mark.range.end += length;
            }
        }
        for (index, other) in self.open.iter_mut().enumerate() {
            if other.start > at || (index >= inner && other.start == at) {
                other.start += length;
            }
        }
    }

    fn give_back_unclosed(&mut self) {
        while let Some(opening) = self.open.pop() {
            self.give_back(self.open.len(), opening);
        }
    }
}

/// The `(address)` at the start of `rest`, and how many bytes it takes.
fn destination(rest: &str) -> Option<(String, usize)> {
    let inside = rest.strip_prefix('(')?;
    let mut address = String::new();
    let mut depth = 0;
    let mut angled = false;
    let mut characters = inside.char_indices().peekable();
    while let Some((at, character)) = characters.next() {
        match character {
            '\\' if characters
                .peek()
                .is_some_and(|(_, c)| c.is_ascii_punctuation()) =>
            {
                address.extend(characters.next().map(|(_, c)| c));
            }
            '<' if at == 0 => angled = true,
            '>' if angled => angled = false,
            '(' if !angled => {
                depth += 1;
                address.push(character);
            }
            ')' if !angled && depth == 0 => return Some((address, at + 2)),
            ')' if !angled => {
                depth -= 1;
                address.push(character);
            }
            _ => address.push(character),
        }
    }
    None
}

/// The character an entity at the start of `rest` stands for, and its
/// length.
fn entity_at(rest: &str) -> Option<(char, usize)> {
    let end = rest.find(';').filter(|&end| end <= 10)?;
    let character = match &rest[1..end] {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        number => {
            let number = number.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hexadecimal) => u32::from_str_radix(hexadecimal, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    };
    Some((character, end + 1))
}

/// The value of an attribute of a tag, between quotes.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let after = tag.split_once(name)?.1.trim_start().strip_prefix('=')?;
    let after = after.trim_start();
    let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let value = &after[1..];
    value.find(quote).map(|end| value[..end].to_string())
}

/// A JSON value as a text, empty when it isn't one.
pub(super) fn text_of(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
