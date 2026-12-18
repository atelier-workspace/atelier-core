//! The layout and the origin of images and files (ADR 0080): the editing
//! operations on [`Block::media`](crate::Block::media).

use super::{ImageAddressError, Page, check_image_address};
use crate::block::{Block, BlockKind, BlockMedia, EmbedAlign};
use crate::ids::{AssetId, BlockId};

/// Whether `kind` can keep a [`BlockMedia`].
fn is_media_kind(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Image { .. } | BlockKind::LinkedImage { .. } | BlockKind::File { .. }
    )
}

impl Page {
    /// Where the media block `block_id` sits and how wide it is (`None`:
    /// its natural size). The width is brought inside the limits.
    /// `false` if the block isn't an image or a file.
    pub fn set_media_layout(
        &mut self,
        block_id: BlockId,
        align: EmbedAlign,
        width: Option<u16>,
    ) -> bool {
        self.edit_media(block_id, |media| {
            media.align = align;
            media.width = width;
        })
    }

    /// Records where the media block `block_id` comes from: the name of
    /// the file it was added from and of the computer it was added on
    /// (either may be empty). `false` if the block isn't an image or a file.
    pub fn set_media_origin(
        &mut self,
        block_id: BlockId,
        source_file: &str,
        computer: &str,
    ) -> bool {
        self.edit_media(block_id, |media| {
            media.source_file = source_file.to_string();
            media.computer = computer.to_string();
        })
    }

    /// Makes the image or linked image `block_id` show `image` (an image
    /// of the workspace) instead, keeping where it sits and how wide it
    /// is. The origin is forgotten: the caller records the new one. `false`
    /// if the block isn't an image or a linked image.
    pub fn replace_with_image(&mut self, block_id: BlockId, image: AssetId) -> bool {
        self.replace_image_block(block_id, BlockKind::Image { image }, "")
    }

    /// Makes the image or linked image `block_id` show the web `address`
    /// instead, keeping where it sits and how wide it is. `false` if the
    /// block isn't an image or a linked image.
    ///
    /// # Errors
    ///
    /// The address is refused as for a new linked image
    /// ([`check_image_address`]); nothing changes.
    pub fn replace_with_linked_image(
        &mut self,
        block_id: BlockId,
        address: &str,
    ) -> Result<bool, ImageAddressError> {
        let address = check_image_address(address)?;
        Ok(self.replace_image_block(
            block_id,
            BlockKind::LinkedImage {
                preview: None,
                full: None,
            },
            &address,
        ))
    }

    fn replace_image_block(&mut self, block_id: BlockId, kind: BlockKind, text: &str) -> bool {
        let Some(block) = self.blocks.iter_mut().find(|block| {
            block.id == block_id
                && matches!(
                    block.kind,
                    BlockKind::Image { .. } | BlockKind::LinkedImage { .. }
                )
        }) else {
            return false;
        };
        block.kind = kind;
        block.text = text.to_string();
        set_media(block, |media| {
            media.source_file.clear();
            media.computer.clear();
        });
        true
    }

    /// Runs `edit` on the media of `block_id`, then cleans it. A media
    /// that says nothing is not kept.
    fn edit_media(&mut self, block_id: BlockId, edit: impl FnOnce(&mut BlockMedia)) -> bool {
        let Some(block) = self
            .blocks
            .iter_mut()
            .find(|block| block.id == block_id && is_media_kind(block.kind))
        else {
            return false;
        };
        set_media(block, edit);
        true
    }
}

/// Edits the media of `block` and keeps it cleaned, or none if it says
/// nothing.
fn set_media(block: &mut Block, edit: impl FnOnce(&mut BlockMedia)) {
    let mut media = block.media.take().unwrap_or_default();
    edit(&mut media);
    let media = media.cleaned();
    block.media = (!media.is_default()).then_some(media);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockKind;
    use crate::ids::AssetId;
    use crate::test_support::page_with;

    fn page_with_an_image() -> (Page, BlockId) {
        let mut page = page_with(&[(BlockKind::Title, "T")]);
        page.blocks.push(Block::new(
            BlockKind::Image {
                image: AssetId::new(),
            },
            "",
        ));
        let block_id = page.blocks[1].id;
        (page, block_id)
    }

    #[test]
    fn a_layout_is_kept_cleaned_and_the_page_stays_valid() {
        let (mut page, block) = page_with_an_image();
        assert!(page.set_media_layout(block, EmbedAlign::Centre, Some(1)));
        let media = page.blocks[1].media.clone().unwrap();
        assert_eq!(media.align, EmbedAlign::Centre);
        assert_eq!(media.width, Some(BlockMedia::MIN_WIDTH));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn going_back_to_the_defaults_keeps_no_media_at_all() {
        let (mut page, block) = page_with_an_image();
        page.set_media_layout(block, EmbedAlign::Right, Some(300));
        page.set_media_layout(block, EmbedAlign::Left, None);
        assert_eq!(page.blocks[1].media, None);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn the_origin_is_kept_next_to_the_layout() {
        let (mut page, block) = page_with_an_image();
        page.set_media_layout(block, EmbedAlign::Full, None);
        assert!(page.set_media_origin(block, "cat.png", "Studio laptop"));
        let media = page.blocks[1].media.clone().unwrap();
        assert_eq!(media.align, EmbedAlign::Full);
        assert_eq!(media.source_file, "cat.png");
        assert_eq!(media.computer, "Studio laptop");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn replacing_an_image_keeps_its_layout_and_forgets_its_origin() {
        let (mut page, block) = page_with_an_image();
        page.set_media_layout(block, EmbedAlign::Centre, Some(300));
        page.set_media_origin(block, "cat.png", "Studio laptop");
        let other = AssetId::new();
        assert!(page.replace_with_image(block, other));
        assert_eq!(page.blocks[1].kind, BlockKind::Image { image: other });
        let media = page.blocks[1].media.clone().unwrap();
        assert_eq!((media.align, media.width), (EmbedAlign::Centre, Some(300)));
        assert_eq!(
            (media.source_file.as_str(), media.computer.as_str()),
            ("", "")
        );
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn replacing_with_an_address_makes_a_linked_image_and_refuses_a_bad_one() {
        let (mut page, block) = page_with_an_image();
        assert!(
            page.replace_with_linked_image(block, "http://example.com/a.png")
                .is_err()
        );
        assert!(matches!(page.blocks[1].kind, BlockKind::Image { .. }));
        assert_eq!(
            page.replace_with_linked_image(block, "https://example.com/a.png"),
            Ok(true)
        );
        assert_eq!(page.blocks[1].text, "https://example.com/a.png");
        assert!(matches!(page.blocks[1].kind, BlockKind::LinkedImage { .. }));
        assert_eq!(page.validate(), Ok(()));
        // Not an image: nothing changes.
        let title = page.blocks[0].id;
        assert_eq!(
            page.replace_with_linked_image(title, "https://example.com/b.png"),
            Ok(false)
        );
    }

    #[test]
    fn turning_a_linked_image_into_text_leaves_its_address_as_text() {
        let (mut page, block) = page_with_an_image();
        page.set_media_layout(block, EmbedAlign::Right, Some(200));
        page.replace_with_linked_image(block, "https://example.com/a.png")
            .unwrap();
        page.turn_into(1, BlockKind::Paragraph);
        assert_eq!(page.blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(page.blocks[1].text, "https://example.com/a.png");
        assert_eq!(page.blocks[1].media, None);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn only_an_image_or_a_file_has_a_media() {
        let (mut page, _) = page_with_an_image();
        let title = page.blocks[0].id;
        assert!(!page.set_media_layout(title, EmbedAlign::Full, None));
        assert!(!page.set_media_origin(BlockId::new(), "a", "b"));
        page.blocks[0].media = Some(BlockMedia {
            width: Some(200),
            ..BlockMedia::default()
        });
        assert_eq!(
            page.validate(),
            Err(super::super::InvariantError::InvalidMedia(0))
        );
    }

    #[test]
    fn a_cover_address_needs_an_image_cover_and_an_https_address() {
        let mut page = page_with(&[(BlockKind::Title, "T")]);
        page.cover_address = Some("https://example.com/a.png".to_string());
        assert!(page.validate().is_err(), "no cover image");
        page.cover = Some(crate::page::PageCover::centered(AssetId::new()));
        assert_eq!(page.validate(), Ok(()));
        page.cover_address = Some("http://example.com/a.png".to_string());
        assert!(page.validate().is_err(), "not https");
    }
}
