//! The frame of a whiteboard preview in a page (`BlockKind::WhiteboardEmbed`,
//! ADR 0078): how it sits in the text column and how big it is.

use serde::{Deserialize, Serialize};

/// Where a whiteboard preview sits in the width of the text. New values go
/// last: saved pages store them by position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmbedAlign {
    /// Against the left edge of the text.
    Left,
    /// Centred in the text.
    Centre,
    /// Against the right edge of the text.
    Right,
    /// As wide as the text: the frame's width is ignored.
    #[default]
    Full,
}

/// The size and place of a whiteboard preview, in pixels at 100% zoom.
///
/// The content is fitted inside the frame, never cropped by the frame's
/// proportions: the frame's size is the user's choice, not the scene's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedFrame {
    /// Where the frame sits in the text's width.
    pub align: EmbedAlign,
    /// Its width, unless it is [`EmbedAlign::Full`].
    pub width: u16,
    /// Its height.
    pub height: u16,
}

impl EmbedFrame {
    /// Width of a new frame, used when it isn't [`EmbedAlign::Full`].
    pub const DEFAULT_WIDTH: u16 = 560;
    /// Height of a new frame.
    pub const DEFAULT_HEIGHT: u16 = 320;
    /// The smallest width: below it, nothing would be readable.
    pub const MIN_WIDTH: u16 = 160;
    /// The smallest height.
    pub const MIN_HEIGHT: u16 = 120;
    /// The largest width or height: far beyond a screen, but it keeps a
    /// corrupted file from asking for a huge picture.
    pub const MAX_SIDE: u16 = 4_000;

    /// Whether the size is inside the limits above.
    pub fn is_valid(self) -> bool {
        (Self::MIN_WIDTH..=Self::MAX_SIDE).contains(&self.width)
            && (Self::MIN_HEIGHT..=Self::MAX_SIDE).contains(&self.height)
    }

    /// The same frame with its size brought inside the limits: what a
    /// resize by dragging calls, so the frame never gets invalid.
    #[must_use]
    pub fn clamped(self) -> Self {
        Self {
            align: self.align,
            width: self.width.clamp(Self::MIN_WIDTH, Self::MAX_SIDE),
            height: self.height.clamp(Self::MIN_HEIGHT, Self::MAX_SIDE),
        }
    }
}

impl Default for EmbedFrame {
    /// As wide as the text, at the default height.
    fn default() -> Self {
        Self {
            align: EmbedAlign::Full,
            width: Self::DEFAULT_WIDTH,
            height: Self::DEFAULT_HEIGHT,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_frame_is_valid_and_as_wide_as_the_text() {
        let frame = EmbedFrame::default();
        assert!(frame.is_valid());
        assert_eq!(frame.align, EmbedAlign::Full);
    }

    #[test]
    fn clamping_brings_a_size_inside_the_limits_and_keeps_the_alignment() {
        let frame = EmbedFrame {
            align: EmbedAlign::Right,
            width: 1,
            height: u16::MAX,
        }
        .clamped();
        assert_eq!(frame.align, EmbedAlign::Right);
        assert_eq!(frame.width, EmbedFrame::MIN_WIDTH);
        assert_eq!(frame.height, EmbedFrame::MAX_SIDE);
        assert!(frame.is_valid());
    }
}
