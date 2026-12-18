//! The text of a line: styles, links, equations, footnotes, HTML tags and
//! the attachments embedded in it.

use super::index::{FolderIndex, Target};
use crate::block::{INLINE_OBJECT_CHARACTER, TextMark, TextStyle, marks};
use crate::dates::{CalendarDate, Reminder, TextDate};
use crate::import::{ImportedNote, add_imported_note};

/// An attachment embedded in a line, shown as a block of its own.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Embed {
    pub export_path: String,
    pub path: String,
}

/// What reading a note's text gathers besides its blocks.
pub(super) struct Gathered<'index> {
    pub index: &'index FolderIndex,
    /// The note's path in the folder.
    pub from: &'index str,
    /// What was converted or left out, each once.
    pub notes: Vec<ImportedNote>,
    /// The position of the block about to be added: where a note is.
    pub next_block: usize,
    /// The attachments shown or linked to.
    pub used_files: Vec<String>,
    /// The footnotes written inside the text, numbered after the others.
    pub inline_footnotes: Vec<String>,
    /// The names of the footnotes referred to, in order of first use.
    pub footnote_names: Vec<String>,
}

impl Gathered<'_> {
    /// Notes a conversion of the block about to be added.
    pub fn note(&mut self, message: &str) {
        add_imported_note(&mut self.notes, message, Some(self.next_block));
    }

    /// Notes something that concerns the page as a whole.
    pub fn note_on_page(&mut self, message: &str) {
        add_imported_note(&mut self.notes, message, None);
    }

    /// The number shown for the footnote called `name`.
    fn footnote_number(&mut self, name: &str) -> usize {
        match self.footnote_names.iter().position(|known| known == name) {
            Some(position) => position + 1,
            None => {
                self.footnote_names.push(name.to_string());
                self.footnote_names.len()
            }
        }
    }
}

/// A line read: its text, styles, and the attachments to show after it.
#[derive(Debug, Default)]
pub(super) struct Line {
    pub text: String,
    pub marks: Vec<TextMark>,
    pub embeds: Vec<Embed>,
    /// Images shown from the web (`![](https://…)`): linked images, after
    /// the line's text.
    pub web_images: Vec<String>,
}

impl Line {
    /// Adds an object (mention, equation, date) at the end of the text.
    fn push_object(&mut self, style: TextStyle) {
        let start = self.text.len();
        self.text.push(INLINE_OBJECT_CHARACTER);
        self.marks
            .push(TextMark::new(start..self.text.len(), style));
    }

    /// Adds text with one style.
    fn push_styled(&mut self, text: &str, style: TextStyle) {
        let start = self.text.len();
        self.text.push_str(text);
        self.marks
            .push(TextMark::new(start..self.text.len(), style));
    }
}

/// A style marker that may pair with another: where it sits in the text.
struct Delimiter {
    start: usize,
    marker: &'static str,
    can_open: bool,
    can_close: bool,
}

/// The style of each marker; `None` for the highlight, which has none yet.
fn style_of(marker: &str) -> Option<TextStyle> {
    match marker {
        "**" | "__" => Some(TextStyle::Bold),
        "*" | "_" => Some(TextStyle::Italic),
        "~~" => Some(TextStyle::Strikethrough),
        _ => None,
    }
}

/// Reads one line, or several joined by line breaks.
pub(super) fn read(source: &str, gathered: &mut Gathered) -> Line {
    // Object characters come only from objects made here.
    let source = source.replace(INLINE_OBJECT_CHARACTER, "");
    let mut line = Line::default();
    let mut delimiters: Vec<Delimiter> = Vec::new();
    let mut position = 0;
    while let Some(next) = source[position..].chars().next() {
        let rest = &source[position..];
        if let Some(length) = read_object(rest, &mut line, gathered) {
            position += length;
            continue;
        }
        let marker = ["***", "**", "__", "~~", "==", "*", "_"]
            .into_iter()
            .find(|marker| rest.starts_with(marker));
        if let Some(marker) = marker {
            let before = source[..position].chars().next_back();
            let after = rest[marker.len()..].chars().next();
            let mut can_open = after.is_some_and(|character| !character.is_whitespace());
            let mut can_close = before.is_some_and(|character| !character.is_whitespace());
            if marker.starts_with('_') {
                // `snake_case` stays text.
                can_open &= !before.is_some_and(char::is_alphanumeric);
                can_close &= !after.is_some_and(char::is_alphanumeric);
            }
            delimiters.push(Delimiter {
                start: line.text.len(),
                marker,
                can_open,
                can_close,
            });
            line.text.push_str(marker);
            position += marker.len();
            continue;
        }
        line.text.push(next);
        position += next.len_utf8();
    }
    pair(&mut line, &delimiters, gathered);
    line
}

/// Reads what starts at `rest` if it is more than a character or a style
/// marker; returns the bytes read.
fn read_object(rest: &str, line: &mut Line, gathered: &mut Gathered) -> Option<usize> {
    if let Some(escaped) = rest.strip_prefix('\\') {
        let character = escaped.chars().next().filter(char::is_ascii_punctuation)?;
        line.text.push(character);
        return Some(1 + character.len_utf8());
    }
    if rest.starts_with('`') {
        let ticks = rest.len() - rest.trim_start_matches('`').len();
        let fence = &rest[..ticks];
        let Some(end) = rest[ticks..].find(fence) else {
            line.text.push_str(fence);
            return Some(ticks);
        };
        let code = &rest[ticks..ticks + end];
        // One space inside each fence only keeps backticks apart.
        let code = code
            .strip_prefix(' ')
            .and_then(|code| code.strip_suffix(' '))
            .unwrap_or(code);
        line.push_styled(code, TextStyle::Code);
        return Some(2 * ticks + end);
    }
    // Before links: `[due:: …]` also opens with a bracket.
    if let Some(length) = read_task_date(rest, line, gathered) {
        return Some(length);
    }
    if let Some(math) = rest.strip_prefix('$') {
        let end = math.find('$').filter(|&end| {
            let inside = &math[..end];
            // An equation of the text is on one line.
            !inside.is_empty()
                && !inside.contains(['\n', '\r'])
                && !inside.starts_with(char::is_whitespace)
                && !inside.ends_with(char::is_whitespace)
                && !math[end + 1..].starts_with(|next: char| next.is_ascii_digit())
        })?;
        line.push_object(TextStyle::Equation {
            latex: math[..end].to_string(),
        });
        return Some(end + 2);
    }
    for (opening, embedded) in [("![[", true), ("[[", false)] {
        if let Some(inside) = rest.strip_prefix(opening) {
            let end = inside.find("]]")?;
            read_wikilink(&inside[..end], embedded, line, gathered);
            return Some(opening.len() + end + 2);
        }
    }
    if let Some(inside) = rest.strip_prefix("^[") {
        let end = inside.find(']')?;
        let number = gathered.footnote_number(&format!("^{}", gathered.inline_footnotes.len()));
        gathered.inline_footnotes.push(inside[..end].to_string());
        line.text.push_str(&format!("[{number}]"));
        return Some(end + 3);
    }
    if let Some(inside) = rest.strip_prefix("[^") {
        let end = inside.find(']')?;
        let number = gathered.footnote_number(&inside[..end]);
        line.text.push_str(&format!("[{number}]"));
        return Some(end + 3);
    }
    if rest.starts_with("![") || rest.starts_with('[') {
        return read_markdown_link(rest, line, gathered);
    }
    if let Some(length) = read_bare_address(rest, line) {
        return Some(length);
    }
    if rest.starts_with('<') {
        return read_tag(rest, line, gathered);
    }
    None
}

/// A web address written as it is, outside any link: it becomes one. The
/// punctuation ending the sentence around it stays out.
fn read_bare_address(rest: &str, line: &mut Line) -> Option<usize> {
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|scheme| rest.starts_with(scheme))?;
    if line.text.ends_with(char::is_alphanumeric) {
        return None;
    }
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '['))
        .unwrap_or(rest.len());
    let mut address = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_', '~']);
    // A closing parenthesis belongs to the address only if one opened in it.
    while address.ends_with(')') && address.matches(')').count() > address.matches('(').count() {
        address = &address[..address.len() - 1];
    }
    if address.len() == scheme.len() {
        return None;
    }
    let url = address.to_string();
    line.push_styled(address, TextStyle::Link { url });
    Some(address.len())
}

/// The note an application address (`scheme://open?file=…`) names, as a
/// path of the folder.
fn named_by_app_address(address: &str) -> Option<String> {
    let (_, query) = address.split_once("://open?")?;
    query
        .split('&')
        .find_map(|parameter| parameter.strip_prefix("file="))
        .map(percent_decoded)
}

/// A date of a task: after its sign (created, scheduled, start, done,
/// cancelled), kept; after the due sign or `[due:: …]`, alone and with a
/// reminder (which stays silent once past, or ticked).
fn read_task_date(rest: &str, line: &mut Line, gathered: &mut Gathered) -> Option<usize> {
    let field = rest.strip_prefix("[due::");
    let sign = match field {
        Some(_) => None,
        None => rest.chars().next(),
    };
    if let Some(sign) = sign
        && !['➕', '⏳', '🛫', '✅', '❌', '📅'].contains(&sign)
    {
        return None;
    }
    let after = field.unwrap_or_else(|| &rest[sign.map_or(0, char::len_utf8)..]);
    let written = after.trim_start();
    let mut date = date_at_start(written)?;
    let mut length = rest.len() - written.len() + 10;
    let is_due = field.is_some() || sign == Some('📅');
    if field.is_some() {
        written[10..].strip_prefix(']')?;
        length += 1;
    }
    if is_due {
        date.reminder = Some(Reminder::AtTime);
        gathered.note("a task's due date became a date with a reminder");
    } else if let Some(sign) = sign {
        line.text.push(sign);
        line.text.push(' ');
    }
    line.push_object(TextStyle::Date { date });
    Some(length)
}

/// The date `YYYY-MM-DD` at the start of `text`.
pub(super) fn date_at_start(text: &str) -> Option<TextDate> {
    let written = text.get(..10)?;
    let mut parts = written.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    CalendarDate::new(year, month, day).map(TextDate::from)
}

/// `[[target#anchor|shown]]`, embedded (`!`) or not.
fn read_wikilink(inside: &str, embedded: bool, line: &mut Line, gathered: &mut Gathered) {
    // In a table, the bar is escaped.
    let inside = inside.replace("\\|", "|");
    let (link, shown) = match inside.split_once('|') {
        Some((link, shown)) => (link, Some(shown)),
        None => (inside.as_str(), None),
    };
    let (target, anchor) = match link.split_once('#') {
        Some((target, anchor)) => (target, Some(anchor)),
        None => (link, None),
    };
    if target.is_empty() {
        gathered.note("a link inside a note became its text");
        line.text
            .push_str(shown.unwrap_or(anchor.unwrap_or_default()));
        return;
    }
    match gathered.index.resolve(target, gathered.from) {
        Some(Target::Page(page)) => {
            if embedded {
                gathered.note("a note shown inside another became a mention");
            } else if anchor.is_some() {
                gathered.note("a link to a heading or a block now leads to its page");
            } else if shown.is_some() {
                gathered.note("a link's own text was replaced by the page's title");
            }
            line.push_object(TextStyle::Mention { page });
        }
        Some(Target::File { export_path, path }) => {
            if anchor.is_some() || (embedded && shown.is_some()) {
                gathered.note("the size or page of an embedded file was left out");
            }
            gathered.used_files.push(path.clone());
            // Linked or embedded, the file is shown after the text.
            line.embeds.push(Embed { export_path, path });
        }
        None => {
            gathered.note("a link to a note or file that doesn't exist became text");
            line.text.push_str(shown.unwrap_or(link));
        }
    }
}

/// `[label](address)` or `![label](address)`.
fn read_markdown_link(rest: &str, line: &mut Line, gathered: &mut Gathered) -> Option<usize> {
    let image = rest.starts_with('!');
    let opening = if image { 2 } else { 1 };
    let middle = opening + rest[opening..].find("](")?;
    let label = &rest[opening..middle];
    if label.contains('[') {
        return None;
    }
    let address_start = middle + 2;
    let (address, closing) = if let Some(bracketed) = rest[address_start..].strip_prefix('<') {
        let end = bracketed.find(">)")?;
        (&bracketed[..end], address_start + end + 3)
    } else {
        let end = rest[address_start..].find(')')?;
        (
            &rest[address_start..address_start + end],
            address_start + end + 1,
        )
    };
    if address.is_empty() {
        return None;
    }
    let web = ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| address.starts_with(scheme));
    if web {
        if image && let Ok(checked) = crate::page::check_image_address(address) {
            line.web_images.push(checked);
            return Some(closing);
        }
        if image {
            gathered.note("an image on the web was kept as a link");
        }
        // An image's label may be only a width (`|200`, or `200`).
        let label = label.split('|').next().unwrap_or_default();
        let shown = if label.is_empty() || label.parse::<u32>().is_ok() {
            address
        } else {
            label
        };
        let url = address.to_string();
        line.push_styled(shown, TextStyle::Link { url });
        return Some(closing);
    }
    // The address of another app opens nothing here: the note it names is
    // mentioned, if the folder has it.
    let decoded = if address.contains("://") {
        named_by_app_address(address).unwrap_or_default()
    } else {
        percent_decoded(address)
    };
    let target = decoded.split('#').next().unwrap_or_default();
    match gathered.index.resolve(target, gathered.from) {
        Some(Target::Page(page)) => line.push_object(TextStyle::Mention { page }),
        Some(Target::File { export_path, path }) => {
            gathered.used_files.push(path.clone());
            line.embeds.push(Embed { export_path, path });
        }
        None => {
            gathered.note("a link to a note or file that doesn't exist became text");
            line.text.push_str(label);
        }
    }
    Some(closing)
}

/// `%20` and the like, read back.
fn percent_decoded(address: &str) -> String {
    let mut bytes = Vec::with_capacity(address.len());
    let mut rest = address.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let code = after
            .get(..2)
            .filter(|_| first == b'%')
            .and_then(|code| std::str::from_utf8(code).ok())
            .and_then(|code| u8::from_str_radix(code, 16).ok());
        match code {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// An HTML tag: `<br>` breaks the line, an `<iframe>` becomes its link, an
/// underline is kept (`<u>` is a style marker), the others go. A `<` that
/// opens no tag stays text.
fn read_tag(rest: &str, line: &mut Line, gathered: &mut Gathered) -> Option<usize> {
    let end = rest.find('>')?;
    let inside = &rest[1..end];
    let name: String = inside
        .trim_start_matches('/')
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();
    let known = [
        "br", "u", "span", "div", "s", "b", "i", "em", "strong", "sub", "sup", "mark", "p",
        "center", "font", "iframe", "img", "a", "kbd",
    ];
    if !known.contains(&name.to_lowercase().as_str()) {
        return None;
    }
    match name.to_lowercase().as_str() {
        "br" => line.text.push('\n'),
        "u" => {
            if let Some(underlined) = rest[end + 1..].find("</u>")
                && inside == "u"
            {
                let text = &rest[end + 1..end + 1 + underlined];
                line.push_styled(text, TextStyle::Underline);
                return Some(end + 1 + underlined + 4);
            }
        }
        "iframe" => {
            if let Some(url) = inside
                .split_once("src=\"")
                .and_then(|(_, after)| after.split_once('"'))
                .map(|(url, _)| url)
            {
                gathered.note("an embedded web page became a link");
                let link = TextStyle::Link {
                    url: url.to_string(),
                };
                line.push_styled(url, link);
            }
        }
        _ => gathered.note("HTML formatting was left out"),
    }
    Some(end + 1)
}

/// Turns the markers that pair up into styles and takes them out of the
/// text; the others stay as typed.
fn pair(line: &mut Line, delimiters: &[Delimiter], gathered: &mut Gathered) {
    let mut openers: Vec<&Delimiter> = Vec::new();
    let mut pairs: Vec<(&Delimiter, &Delimiter)> = Vec::new();
    for delimiter in delimiters {
        let opener = openers
            .iter()
            .rposition(|opener| opener.marker == delimiter.marker);
        match opener {
            Some(position) if delimiter.can_close => {
                pairs.push((openers[position], delimiter));
                openers.truncate(position);
            }
            _ if delimiter.can_open => openers.push(delimiter),
            _ => {}
        }
    }
    let mut removed: Vec<(usize, usize)> = pairs
        .iter()
        .flat_map(|(opener, closer)| [opener, closer])
        .map(|delimiter| (delimiter.start, delimiter.marker.len()))
        .collect();
    removed.sort_unstable();
    // Where a place of the text lands once the markers are out.
    let moved = |place: usize| {
        place
            - removed
                .iter()
                .filter(|(start, length)| start + length <= place)
                .map(|(_, length)| length)
                .sum::<usize>()
    };
    let mut marks: Vec<TextMark> = line
        .marks
        .iter()
        .map(|mark| {
            TextMark::new(
                moved(mark.range.start)..moved(mark.range.end),
                mark.style.clone(),
            )
        })
        .collect();
    for (opener, closer) in &pairs {
        let range = moved(opener.start + opener.marker.len())..moved(closer.start);
        // Three stars are two styles at once.
        let styles: &[&str] = match opener.marker {
            "***" => &["**", "*"],
            "==" => &[],
            ref marker => std::slice::from_ref(marker),
        };
        if styles.is_empty() {
            gathered.note("highlighting was left out");
        }
        marks.extend(
            styles
                .iter()
                .filter_map(|&marker| style_of(marker))
                .map(|style| TextMark::new(range.clone(), style)),
        );
    }
    for &(start, length) in removed.iter().rev() {
        line.text.replace_range(start..start + length, "");
    }
    marks::normalize(&mut marks);
    line.marks = marks;
}
