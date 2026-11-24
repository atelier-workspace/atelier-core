//! How a page presents itself above its title: its icon and its cover.
//!
//! An icon is an emoji, or a symbol of the set shipped with the apps, saved
//! by its stable name (`airplane`): each app draws that name its own way.
//! A cover is an image of the workspace, kept apart from the page's blocks
//! (see `AssetId`), with the height it is framed at.

use serde::{Deserialize, Serialize};

use crate::ids::AssetId;

/// How the page index writes an emoji icon in its text column.
const STORED_EMOJI_PREFIX: &str = "emoji:";
/// How the page index writes a symbol icon in its text column.
const STORED_SYMBOL_PREFIX: &str = "symbol:";

/// The highest [`PageCover::vertical_position`]: the bottom of the image.
pub const COVER_POSITION_MAX: u8 = 100;

/// The icon of a page. New variants go last: saved pages store a variant by
/// its position.
///
/// ```
/// use atelier_core::PageIcon;
///
/// assert_eq!(PageIcon::emoji("🌍").as_emoji(), Some("🌍"));
/// assert_eq!(PageIcon::symbol("airplane").as_symbol(), Some("airplane"));
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PageIcon {
    /// An emoji, never blank.
    Emoji(String),
    /// A symbol of the apps' icon set, by its name: lowercase letters,
    /// digits and hyphens.
    Symbol(String),
}

impl PageIcon {
    /// An emoji icon.
    pub fn emoji(emoji: impl Into<String>) -> Self {
        Self::Emoji(emoji.into())
    }

    /// A symbol icon, by its name in the apps' icon set.
    pub fn symbol(name: impl Into<String>) -> Self {
        Self::Symbol(name.into())
    }

    /// The emoji, `None` for a symbol.
    pub fn as_emoji(&self) -> Option<&str> {
        match self {
            Self::Emoji(emoji) => Some(emoji),
            Self::Symbol(_) => None,
        }
    }

    /// The symbol's name, `None` for an emoji.
    pub fn as_symbol(&self) -> Option<&str> {
        match self {
            Self::Symbol(name) => Some(name),
            Self::Emoji(_) => None,
        }
    }

    /// Whether the icon respects its rules (see the variants).
    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::Emoji(emoji) => !emoji.trim().is_empty(),
            Self::Symbol(name) => {
                !name.is_empty()
                    && name.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            }
        }
    }

    /// The icon as the page index's text column holds it.
    pub(crate) fn to_stored_text(&self) -> String {
        match self {
            Self::Emoji(emoji) => format!("{STORED_EMOJI_PREFIX}{emoji}"),
            Self::Symbol(name) => format!("{STORED_SYMBOL_PREFIX}{name}"),
        }
    }

    /// Reads [`PageIcon::to_stored_text`] back; `None` when the text is not
    /// a valid icon (a damaged index).
    pub(crate) fn from_stored_text(stored_text: &str) -> Option<Self> {
        let icon = if let Some(emoji) = stored_text.strip_prefix(STORED_EMOJI_PREFIX) {
            Self::emoji(emoji)
        } else {
            Self::symbol(stored_text.strip_prefix(STORED_SYMBOL_PREFIX)?)
        };
        icon.is_valid().then_some(icon)
    }
}

/// The cover image of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageCover {
    /// The image, among the workspace's assets.
    pub image: AssetId,
    /// Which part of the image's height the cover's frame shows: 0 is the
    /// top, [`COVER_POSITION_MAX`] the bottom.
    pub vertical_position: u8,
}

impl PageCover {
    /// A cover showing the middle of `image`'s height.
    pub fn centered(image: AssetId) -> Self {
        Self {
            image,
            vertical_position: COVER_POSITION_MAX / 2,
        }
    }

    /// Whether the framing is in its range.
    pub(crate) fn is_valid(self) -> bool {
        self.vertical_position <= COVER_POSITION_MAX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_kept_in_the_index_and_read_back() {
        for icon in [PageIcon::emoji("👨‍👩‍👧‍👦"), PageIcon::symbol("grid-2x2")] {
            assert_eq!(
                PageIcon::from_stored_text(&icon.to_stored_text()),
                Some(icon)
            );
        }
    }

    #[test]
    fn a_damaged_stored_icon_is_refused() {
        for stored_text in ["🌍", "emoji:", "emoji:  ", "symbol:", "symbol:../secret"] {
            assert_eq!(
                PageIcon::from_stored_text(stored_text),
                None,
                "{stored_text}"
            );
        }
    }

    #[test]
    fn a_cover_is_framed_between_the_top_and_the_bottom_of_its_image() {
        let cover = |vertical_position| PageCover {
            image: AssetId::new(),
            vertical_position,
        };
        assert!(cover(0).is_valid());
        assert!(cover(COVER_POSITION_MAX).is_valid());
        assert!(!cover(COVER_POSITION_MAX + 1).is_valid());
    }
}
