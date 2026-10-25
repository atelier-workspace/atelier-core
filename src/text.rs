//! Cursor movement inside the text of a block.
//!
//! Arrow keys and Backspace move by *graphemes*, what a person sees as one
//! character, never by bytes: "👍🏽" (a thumbs-up and a skin tone) or an
//! accented letter written as "e" + accent must be crossed or deleted in one
//! step. Word movement follows the Unicode rules for word boundaries, so it
//! also works for languages without spaces.

use unicode_segmentation::UnicodeSegmentation;

/// Byte offset of the grapheme boundary before `offset` (Left arrow,
/// Backspace). Returns 0 at the start of the text.
pub fn previous_boundary(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .rev()
        .find_map(|(index, _)| (index < offset).then_some(index))
        .unwrap_or(0)
}

/// Byte offset of the grapheme boundary after `offset` (Right arrow,
/// Delete). Returns the text length at the end.
pub fn next_boundary(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .find_map(|(index, _)| (index > offset).then_some(index))
        .unwrap_or(text.len())
}

/// Start of the word before `offset` (Option+Left on macOS, Ctrl+Left
/// elsewhere). Spaces and punctuation between words are skipped.
pub fn previous_word_start(text: &str, offset: usize) -> usize {
    text.split_word_bound_indices()
        .rev()
        .find(|(start, word)| *start < offset && !word.trim().is_empty())
        .map(|(start, _)| start)
        .unwrap_or(0)
}

/// End of the word after `offset` (Option+Right on macOS, Ctrl+Right
/// elsewhere).
pub fn next_word_end(text: &str, offset: usize) -> usize {
    text.split_word_bound_indices()
        .find(|(start, word)| start + word.len() > offset && !word.trim().is_empty())
        .map(|(start, word)| start + word.len())
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emoji_with_skin_tone_is_one_step() {
        let text = "a👍🏽b";
        assert_eq!(next_boundary(text, 1), 1 + "👍🏽".len());
        assert_eq!(previous_boundary(text, text.len() - 1), 1);
    }

    #[test]
    fn boundaries_stop_at_both_ends() {
        assert_eq!(previous_boundary("abc", 0), 0);
        assert_eq!(next_boundary("abc", 3), 3);
        assert_eq!(previous_boundary("", 0), 0);
        assert_eq!(next_boundary("", 0), 0);
    }

    #[test]
    fn word_movement_skips_spaces() {
        let text = "Bonjour le monde";
        assert_eq!(previous_word_start(text, 16), 11);
        assert_eq!(next_word_end(text, 7), 10);
    }
}
