//! What an image, a linked image or a file keeps about how it is shown and
//! where it comes from (ADR 0080): where it sits in the text, how wide it
//! is, the name of the file it was added from and the computer it was
//! added on.

use serde::{Deserialize, Serialize};

use super::EmbedAlign;

/// The longest name kept, in bytes: longer names are cut.
pub const MAX_MEDIA_ORIGIN_BYTES: usize = 255;

/// The layout and the origin of a media block. A block without one is
/// shown at its natural size, against the left edge, with an unknown origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockMedia {
    /// Where it sits in the text's width.
    pub align: EmbedAlign,
    /// Its width in pixels at 100% zoom, unless it is
    /// [`EmbedAlign::Full`]. `None`: its natural size, as wide as the text
    /// at most. The height follows the proportions of an image.
    pub width: Option<u16>,
    /// The name of the file it was added from. Empty when unknown, and
    /// for an image added from a web address.
    pub source_file: String,
    /// The name of the computer it was added on. Empty when unknown.
    pub computer: String,
}

impl Default for BlockMedia {
    /// Against the left edge, at the natural size, origin unknown.
    fn default() -> Self {
        Self {
            align: EmbedAlign::Left,
            width: None,
            source_file: String::new(),
            computer: String::new(),
        }
    }
}

impl BlockMedia {
    /// The smallest width: below it, nothing would be readable.
    pub const MIN_WIDTH: u16 = 80;
    /// The largest width: far beyond a screen, but it keeps a corrupted
    /// file from asking for a huge picture.
    pub const MAX_WIDTH: u16 = 4_000;

    /// Whether the width and the names are inside the limits.
    pub fn is_valid(&self) -> bool {
        self.width
            .is_none_or(|width| (Self::MIN_WIDTH..=Self::MAX_WIDTH).contains(&width))
            && self.source_file.len() <= MAX_MEDIA_ORIGIN_BYTES
            && self.computer.len() <= MAX_MEDIA_ORIGIN_BYTES
            && !self.source_file.contains(['\n', '\r'])
            && !self.computer.contains(['\n', '\r'])
    }

    /// Whether it says nothing more than "natural size, on the left, origin
    /// unknown": such a block keeps no [`BlockMedia`] at all.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The same, with the width brought inside the limits and the names
    /// cleaned: what the page keeps, so it never gets invalid.
    #[must_use]
    pub fn cleaned(mut self) -> Self {
        self.width = self
            .width
            .map(|width| width.clamp(Self::MIN_WIDTH, Self::MAX_WIDTH));
        self.source_file = clean_name(&self.source_file);
        self.computer = clean_name(&self.computer);
        self
    }
}

/// `name` on one line, cut to [`MAX_MEDIA_ORIGIN_BYTES`] at a character.
fn clean_name(name: &str) -> String {
    let one_line: String = name
        .chars()
        .filter(|character| !matches!(character, '\n' | '\r'))
        .collect();
    let mut end = one_line.len().min(MAX_MEDIA_ORIGIN_BYTES);
    while !one_line.is_char_boundary(end) {
        end -= 1;
    }
    one_line[..end].trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_media_is_default_and_valid() {
        let media = BlockMedia::default();
        assert!(media.is_default());
        assert!(media.is_valid());
    }

    #[test]
    fn cleaning_brings_the_width_inside_the_limits_and_cuts_long_names() {
        let media = BlockMedia {
            align: EmbedAlign::Right,
            width: Some(1),
            source_file: "é".repeat(300),
            computer: "My\nlaptop ".to_string(),
        }
        .cleaned();
        assert_eq!(media.width, Some(BlockMedia::MIN_WIDTH));
        assert!(media.source_file.len() <= MAX_MEDIA_ORIGIN_BYTES);
        assert_eq!(media.computer, "Mylaptop");
        assert_eq!(media.align, EmbedAlign::Right);
        assert!(media.is_valid());
    }

    #[test]
    fn a_name_with_a_line_break_is_not_valid() {
        let media = BlockMedia {
            computer: "a\nb".to_string(),
            ..BlockMedia::default()
        };
        assert!(!media.is_valid());
    }
}
