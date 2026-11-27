//! Images inside a page (`BlockKind::Image`): placing one, and listing the
//! images a page shows, so that the workspace never deletes an image a page
//! still uses (see `Workspace::remove_unused_images`).

use super::Page;
use crate::block::BlockKind;
use crate::ids::AssetId;

impl Page {
    /// The images its blocks show, each once, in page order. The cover is
    /// apart ([`Page::cover`]).
    pub fn images(&self) -> Vec<AssetId> {
        let mut images = Vec::new();
        for block in &self.blocks {
            if let BlockKind::Image { image } = block.kind
                && !images.contains(&image)
            {
                images.push(image);
            }
        }
        images
    }

    /// Puts an image block showing `image` at `block_index`, and returns
    /// the index where it landed: an empty paragraph there is replaced, any
    /// other block is kept and the image goes right below it (like `/page`).
    /// The image must already be in the workspace
    /// ([`Workspace::add_image`](crate::Workspace::add_image)).
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block.
    pub fn place_image_block(&mut self, block_index: usize, image: AssetId) -> usize {
        self.place_block(block_index, BlockKind::Image { image })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;

    fn image() -> AssetId {
        AssetId::new()
    }

    #[test]
    fn an_image_replaces_an_empty_paragraph_or_goes_below() {
        let mut page = Page::new("Trip");
        // The title, an empty paragraph, then some text.
        page.blocks.truncate(1);
        page.blocks.push(Block::new(BlockKind::Paragraph, ""));
        page.blocks
            .push(Block::new(BlockKind::Paragraph, "Day one"));
        let [first, second] = [image(), image()];
        assert_eq!(page.place_image_block(1, first), 1);
        assert_eq!(page.blocks[1].kind, BlockKind::Image { image: first });
        assert_eq!(page.place_image_block(2, second), 3);
        assert_eq!(page.blocks[2].text, "Day one");
        assert_eq!(page.images(), [first, second]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn an_image_shown_twice_is_listed_once() {
        let mut page = Page::new("Trip");
        let photo = image();
        page.blocks
            .push(Block::new(BlockKind::Image { image: photo }, ""));
        page.blocks
            .push(Block::new(BlockKind::Image { image: photo }, ""));
        assert_eq!(page.images(), [photo]);
        assert!(!BlockKind::Image { image: photo }.has_text());
    }
}
