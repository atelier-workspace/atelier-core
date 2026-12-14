//! Text styles inside a block (ADR 0013): bold, italic, underline,
//! strikethrough, inline code, links, and the inline objects (page
//! mentions, equations, dates and scenes).
//!
//! A block's text stays plain text; its styles are **marks** beside it,
//! each one a byte range of the text and a [`TextStyle`]. The cursor, words,
//! text input and search keep working on plain text; only the marks have to
//! follow when the text changes, which the functions here do:
//!
//! - [`shift_for_replacement`]: typing, deleting and pasting move the marks
//!   after the change, and typing right after bold text continues it;
//! - [`split_off`] and [`append`]: Enter splits a block's marks, a merge
//!   joins them;
//! - [`set_style`]: Cmd+B and the others put a style on a range, or take it
//!   off.
//!
//! Marks are kept **normalized** ([`normalize`]): no empty mark, two marks
//! of the same style never overlap nor touch (they are one mark), and they
//! are sorted. `Page::validate` checks it.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::dates::TextDate;
use crate::ids::{DocumentId, SceneId};

/// The character that stands for an inline object in a block's text: a
/// page mention, an equation or a date (U+FFFC, "object replacement
/// character"). It is one character for the cursor, and its mark says what
/// it is; the app draws the page's title, the equation or the date in its
/// place. Only `Page::insert_mention`, `Page::insert_date` and the equation
/// functions put one in a text; typed or pasted ones are removed.
pub const INLINE_OBJECT_CHARACTER: char = '\u{FFFC}';

/// A style of a piece of text. New styles go last: saved pages store a
/// style by its position in this list.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TextStyle {
    /// Bold (Cmd+B).
    Bold,
    /// Italic (Cmd+I).
    Italic,
    /// Underlined (Cmd+U).
    Underline,
    /// Struck through (Cmd+Shift+S).
    Strikethrough,
    /// Inline code, in a fixed-width font (Cmd+E).
    Code,
    /// A link to a web address (Cmd+K). Two links side by side with
    /// different addresses stay two marks.
    Link {
        /// Where the link goes, as typed or pasted (`https://…`).
        url: String,
    },
    /// A mention of a page (`@Page`), on exactly one
    /// [`INLINE_OBJECT_CHARACTER`]. Two mentions side by side stay two marks.
    Mention {
        /// The mentioned page. It may have been deleted since.
        page: DocumentId,
    },
    /// An inline equation (Cmd+Shift+E), on exactly one
    /// [`INLINE_OBJECT_CHARACTER`]: its LaTeX source. Two equations side
    /// by side stay two marks.
    Equation {
        /// The LaTeX source, on one line, never empty (`x^2 + y^2`).
        latex: String,
    },
    /// A date (`@tomorrow`, ADR 0014), on exactly one
    /// [`INLINE_OBJECT_CHARACTER`]. Two dates side by side stay two marks.
    Date {
        /// The day or period, with its reminder; always valid.
        date: TextDate,
    },
    /// A scene of a whiteboard (`/scene`, ADR 0069), on exactly one
    /// [`INLINE_OBJECT_CHARACTER`]: a click opens the board on it. It
    /// counts as a mention of the board.
    Scene {
        /// The board. It may have been deleted since.
        whiteboard: DocumentId,
        /// The scene. It may have been removed from the board since.
        scene: SceneId,
    },
}

impl TextStyle {
    /// Whether text typed right after a piece of text with this style takes
    /// it too, as in every text editor. Inline code and links don't: typing
    /// after them gets back to plain text.
    pub fn continues_when_typing(&self) -> bool {
        !matches!(
            self,
            TextStyle::Code
                | TextStyle::Link { .. }
                | TextStyle::Mention { .. }
                | TextStyle::Equation { .. }
                | TextStyle::Date { .. }
                | TextStyle::Scene { .. }
        )
    }

    /// Whether this style makes an inline object (a mention, an equation,
    /// a date, a scene): it sits on exactly one [`INLINE_OBJECT_CHARACTER`], and
    /// only the functions making objects create it.
    pub fn is_inline_object(&self) -> bool {
        matches!(
            self,
            TextStyle::Mention { .. }
                | TextStyle::Equation { .. }
                | TextStyle::Date { .. }
                | TextStyle::Scene { .. }
        )
    }

    /// The text an inline object leaves when its block can't keep styles
    /// (turned into code, merged into the title): an equation its source,
    /// a date its ISO form (`2026-12-25`). `None` for a mention
    /// and a scene, which go
    /// (the core doesn't know how the app names pages), and for the other
    /// styles.
    pub fn text_without_object(&self) -> Option<String> {
        match self {
            TextStyle::Equation { latex } => Some(latex.clone()),
            TextStyle::Date { date } => Some(date.to_string()),
            _ => None,
        }
    }

    /// The date of a date object, `None` for other styles.
    pub fn date(&self) -> Option<TextDate> {
        match self {
            TextStyle::Date { date } => Some(*date),
            _ => None,
        }
    }

    /// The LaTeX source of an equation, `None` for other styles.
    pub fn equation_source(&self) -> Option<&str> {
        match self {
            TextStyle::Equation { latex } => Some(latex),
            _ => None,
        }
    }

    /// The document this style mentions (a scene mentions its board),
    /// `None` for other styles.
    pub fn mentioned_page(&self) -> Option<DocumentId> {
        match self {
            TextStyle::Mention { page } => Some(*page),
            TextStyle::Scene { whiteboard, .. } => Some(*whiteboard),
            _ => None,
        }
    }

    /// Whether this is a link, whatever its address.
    pub fn is_link(&self) -> bool {
        matches!(self, TextStyle::Link { .. })
    }
}

/// A style on a range of a block's text, in bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMark {
    /// The styled bytes of the text; never empty, always on character
    /// boundaries.
    pub range: Range<usize>,
    /// The style.
    pub style: TextStyle,
}

impl TextMark {
    /// A mark of `style` on `range`.
    pub fn new(range: Range<usize>, style: TextStyle) -> Self {
        Self { range, style }
    }
}

/// Sorts the marks, removes the empty ones, and joins those of the same
/// style that overlap or touch.
pub(crate) fn normalize(marks: &mut Vec<TextMark>) {
    marks.retain(|mark| !mark.range.is_empty());
    marks.sort_by(|first, second| {
        (&first.style, first.range.start).cmp(&(&second.style, second.range.start))
    });
    let mut joined: Vec<TextMark> = Vec::with_capacity(marks.len());
    for mark in marks.drain(..) {
        // Two objects side by side are two objects, never one.
        let joins = !mark.style.is_inline_object();
        match joined.last_mut() {
            Some(previous)
                if joins
                    && previous.style == mark.style
                    && mark.range.start <= previous.range.end =>
            {
                previous.range.end = previous.range.end.max(mark.range.end);
            }
            _ => joined.push(mark),
        }
    }
    joined.sort_by(|first, second| {
        (first.range.start, first.range.end, &first.style).cmp(&(
            second.range.start,
            second.range.end,
            &second.style,
        ))
    });
    *marks = joined;
}

/// Whether marks are normalized (see [`normalize`]) and fit `text`: inside
/// it, on character boundaries.
pub(crate) fn are_valid(marks: &[TextMark], text: &str) -> bool {
    let fits = marks.iter().all(|mark| {
        mark.range.start < mark.range.end
            && mark.range.end <= text.len()
            && text.is_char_boundary(mark.range.start)
            && text.is_char_boundary(mark.range.end)
    });
    let mut normalized = marks.to_vec();
    normalize(&mut normalized);
    // Each object is on exactly one object character, and each object
    // character has exactly one object. An equation is never empty, and a
    // date is a day of the calendar.
    let object_ranges: Vec<&Range<usize>> = marks
        .iter()
        .filter(|mark| mark.style.is_inline_object())
        .map(|mark| &mark.range)
        .collect();
    let objects_fit = object_ranges.iter().all(|range| {
        text.get((*range).clone())
            .is_some_and(|object| object.chars().eq([INLINE_OBJECT_CHARACTER]))
    });
    let every_character_an_object =
        text.match_indices(INLINE_OBJECT_CHARACTER)
            .all(|(start, _)| {
                object_ranges
                    .iter()
                    .filter(|range| range.start == start)
                    .count()
                    == 1
            });
    let equations_have_a_source = marks
        .iter()
        .filter_map(|mark| mark.style.equation_source())
        .all(|latex| !latex.trim().is_empty() && !latex.contains(['\n', '\r']));
    let dates_are_valid = marks
        .iter()
        .filter_map(|mark| mark.style.date())
        .all(TextDate::is_valid);
    fits && normalized == marks
        && objects_fit
        && every_character_an_object
        && equations_have_a_source
        && dates_are_valid
}

/// Moves the marks after the bytes `replaced` were replaced by
/// `inserted_length` bytes of new text. Marks after the change move with
/// it; the parts of marks inside the replaced bytes go. Text inserted right
/// at the end of a mark takes its style if it continues when typing (see
/// [`TextStyle::continues_when_typing`]); text inserted at its start doesn't.
pub(crate) fn shift_for_replacement(
    marks: &mut Vec<TextMark>,
    replaced: Range<usize>,
    inserted_length: usize,
) {
    let inserted_end = replaced.start + inserted_length;
    let moved = |position: usize| {
        if position >= replaced.end {
            position - replaced.end + inserted_end
        } else {
            position.min(replaced.start)
        }
    };
    for mark in marks.iter_mut() {
        let new_start = if mark.range.start >= replaced.start && mark.range.start < replaced.end {
            // The beginning of the mark was replaced: the new text isn't
            // styled.
            inserted_end
        } else {
            moved(mark.range.start)
        };
        let ends_where_text_goes = mark.range.start < replaced.start
            && mark.range.end >= replaced.start
            && mark.range.end <= replaced.end;
        let new_end = if ends_where_text_goes {
            // The mark ended inside the change, or right where text goes:
            // over the new text if its style continues, before it if not.
            if mark.style.continues_when_typing() {
                inserted_end
            } else {
                replaced.start
            }
        } else {
            moved(mark.range.end)
        };
        mark.range = new_start..new_end.max(new_start);
    }
    normalize(marks);
}

/// Splits the marks at byte `at` of the text (Enter): returns the marks of
/// the text after it, counted from its start; `marks` keeps the rest.
pub(crate) fn split_off(marks: &mut Vec<TextMark>, at: usize) -> Vec<TextMark> {
    let mut after = Vec::new();
    for mark in marks.iter_mut() {
        if mark.range.end > at {
            let start_after = mark.range.start.max(at) - at;
            after.push(TextMark::new(
                start_after..mark.range.end - at,
                mark.style.clone(),
            ));
            mark.range.end = mark.range.end.min(at).max(mark.range.start);
        }
    }
    normalize(marks);
    normalize(&mut after);
    after
}

/// Adds the marks of a text joined at byte `offset` of this one (a merge).
pub(crate) fn append(marks: &mut Vec<TextMark>, joined_marks: Vec<TextMark>, offset: usize) {
    marks.extend(joined_marks.into_iter().map(|mark| {
        TextMark::new(
            mark.range.start + offset..mark.range.end + offset,
            mark.style,
        )
    }));
    normalize(marks);
}

/// Puts `style` on `range` (`on`), or takes it off (the marks of that style
/// are cut around the range).
pub(crate) fn set_style(
    marks: &mut Vec<TextMark>,
    range: Range<usize>,
    style: &TextStyle,
    on: bool,
) {
    if on {
        marks.push(TextMark::new(range, style.clone()));
    } else {
        let mut kept = Vec::with_capacity(marks.len() + 1);
        for mark in marks.drain(..) {
            let overlaps = mark.range.start < range.end && range.start < mark.range.end;
            if mark.style != *style || !overlaps {
                kept.push(mark);
                continue;
            }
            if mark.range.start < range.start {
                kept.push(TextMark::new(
                    mark.range.start..range.start,
                    mark.style.clone(),
                ));
            }
            if range.end < mark.range.end {
                kept.push(TextMark::new(range.end..mark.range.end, mark.style));
            }
        }
        *marks = kept;
    }
    normalize(marks);
}

/// Whether every byte of `range` has `style` (marks being normalized, one
/// mark of that style must hold the whole range).
pub(crate) fn covers(marks: &[TextMark], range: &Range<usize>, style: &TextStyle) -> bool {
    marks.iter().any(|mark| {
        mark.style == *style && mark.range.start <= range.start && range.end <= mark.range.end
    })
}

/// The styles that text typed at byte `offset` takes (what the editor shows
/// as active): those of a mark around it, or ending right there if they
/// continue when typing.
pub(crate) fn styles_at(marks: &[TextMark], offset: usize) -> Vec<TextStyle> {
    let mut styles: Vec<TextStyle> = marks
        .iter()
        .filter(|mark| {
            let inside = mark.range.start < offset && offset < mark.range.end;
            let at_end = mark.range.start < offset
                && offset == mark.range.end
                && mark.style.continues_when_typing();
            inside || at_end
        })
        .map(|mark| mark.style.clone())
        .collect();
    styles.sort();
    styles.dedup();
    styles
}

#[cfg(test)]
mod tests {
    use super::*;

    use TextStyle::{Bold, Code, Italic};

    fn mark(range: Range<usize>, style: TextStyle) -> TextMark {
        TextMark::new(range, style)
    }

    #[test]
    fn normalizing_joins_touching_marks_of_a_style_and_drops_empty_ones() {
        let mut marks = vec![
            mark(4..6, Bold),
            mark(0..4, Bold),
            mark(2..2, Italic),
            mark(1..3, Italic),
        ];
        normalize(&mut marks);
        assert_eq!(marks, [mark(0..6, Bold), mark(1..3, Italic)]);
        assert!(are_valid(&marks, "abcdef"));
        assert!(
            !are_valid(&[mark(0..2, Bold), mark(2..3, Bold)], "abc"),
            "touching"
        );
        assert!(!are_valid(&[mark(0..7, Bold)], "abc"), "past the text");
        assert!(!are_valid(&[mark(0..1, Bold)], "é"), "inside a character");
    }

    #[test]
    fn typing_after_bold_continues_it_but_not_after_code() {
        // "ab" bold, "cd" code, in "abcdX".
        let mut marks = vec![mark(0..2, Bold), mark(2..4, Code)];
        shift_for_replacement(&mut marks, 2..2, 1);
        assert_eq!(
            marks,
            [mark(0..3, Bold), mark(3..5, Code)],
            "typed after \"ab\""
        );
        shift_for_replacement(&mut marks, 5..5, 1);
        assert_eq!(
            marks,
            [mark(0..3, Bold), mark(3..5, Code)],
            "typed after the code"
        );
    }

    #[test]
    fn typing_at_the_start_of_a_mark_moves_it() {
        let mut marks = vec![mark(2..4, Bold)];
        shift_for_replacement(&mut marks, 2..2, 3);
        assert_eq!(marks, [mark(5..7, Bold)]);
    }

    #[test]
    fn deleting_text_shrinks_or_removes_the_marks_in_it() {
        let mut marks = vec![mark(0..4, Bold), mark(6..8, Italic), mark(9..10, Code)];
        // Delete bytes 2..7: the end of the bold and the start of the italic.
        shift_for_replacement(&mut marks, 2..7, 0);
        assert_eq!(
            marks,
            [mark(0..2, Bold), mark(2..3, Italic), mark(4..5, Code)]
        );
        shift_for_replacement(&mut marks, 0..5, 0);
        assert!(marks.is_empty(), "everything deleted");
    }

    #[test]
    fn splitting_cuts_the_marks_that_cross_the_cursor() {
        let mut marks = vec![mark(0..2, Italic), mark(1..5, Bold)];
        let after = split_off(&mut marks, 3);
        assert_eq!(marks, [mark(0..2, Italic), mark(1..3, Bold)]);
        assert_eq!(after, [mark(0..2, Bold)]);
    }

    #[test]
    fn appending_shifts_the_joined_marks_and_joins_them() {
        let mut marks = vec![mark(0..3, Bold)];
        append(&mut marks, vec![mark(0..2, Bold), mark(1..2, Code)], 3);
        assert_eq!(marks, [mark(0..5, Bold), mark(4..5, Code)]);
    }

    #[test]
    fn a_style_put_on_then_taken_off_a_range_cuts_the_mark_around_it() {
        let mut marks = Vec::new();
        set_style(&mut marks, 0..6, &Bold, true);
        assert!(covers(&marks, &(1..4), &Bold));
        set_style(&mut marks, 2..4, &Bold, false);
        assert_eq!(marks, [mark(0..2, Bold), mark(4..6, Bold)]);
        assert!(!covers(&marks, &(1..4), &Bold));
    }

    #[test]
    fn typed_text_takes_the_styles_around_the_cursor() {
        let marks = vec![mark(0..3, Bold), mark(3..5, Code), mark(1..4, Italic)];
        assert_eq!(styles_at(&marks, 0), [], "before everything");
        assert_eq!(styles_at(&marks, 2), [Bold, Italic]);
        assert_eq!(
            styles_at(&marks, 3),
            [Bold, Italic],
            "at the end of the bold"
        );
        assert_eq!(styles_at(&marks, 5), [], "after the code");
    }
}
