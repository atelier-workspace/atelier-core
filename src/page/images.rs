//! Images and files inside a page (`BlockKind::Image`, `BlockKind::File`):
//! placing them, and listing the assets a page's blocks use, so that the
//! workspace never deletes one a page still uses (see
//! `Workspace::remove_unused_images`).

use super::Page;
use crate::block::BlockKind;
use crate::ids::AssetId;

impl Page {
    /// The images its blocks show, each once, in page order. The cover is
    /// apart ([`Page::cover`]).
    pub fn images(&self) -> Vec<AssetId> {
        let mut images = Vec::new();
        for block in &self.blocks {
            let shown = match block.kind {
                BlockKind::Image { image } => [Some(image), None],
                BlockKind::LinkedImage { preview, full } => [preview, full],
                _ => continue,
            };
            for image in shown.into_iter().flatten() {
                if !images.contains(&image) {
                    images.push(image);
                }
            }
        }
        images
    }

    /// The assets its blocks use, each once, in page order: the images of
    /// image blocks and the files of file blocks. The cover is apart.
    pub fn block_assets(&self) -> Vec<AssetId> {
        let mut assets = Vec::new();
        for block in &self.blocks {
            let used = match block.kind {
                BlockKind::Image { image } => [Some(image), None],
                BlockKind::File { file, .. } => [Some(file), None],
                BlockKind::LinkedImage { preview, full } => [preview, full],
                _ => continue,
            };
            for asset in used.into_iter().flatten() {
                if !assets.contains(&asset) {
                    assets.push(asset);
                }
            }
        }
        assets
    }

    /// Puts a file block at `block_index`, placed like an image (see
    /// [`Page::place_image_block`]), and returns where it landed. `name` is
    /// the file's name, shown in the block (line breaks become spaces);
    /// `size` its size in bytes. The file must already be in the workspace
    /// ([`Workspace::add_file`](crate::Workspace::add_file)).
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block.
    pub fn place_file_block(
        &mut self,
        block_index: usize,
        file: AssetId,
        size: u64,
        name: &str,
    ) -> usize {
        let index = self.place_block(block_index, BlockKind::File { file, size });
        self.blocks[index].text = name.replace(['\n', '\r'], " ");
        index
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
    fn a_file_block_shows_its_name_and_is_listed_with_the_images() {
        let mut page = Page::new("Trip");
        page.blocks.truncate(1);
        page.blocks.push(Block::new(BlockKind::Paragraph, ""));
        let [photo, ticket] = [image(), image()];
        page.place_image_block(1, photo);
        let index = page.place_file_block(1, ticket, 2048, "Train\nticket.pdf");
        assert_eq!(page.blocks[index].text, "Train ticket.pdf");
        assert_eq!(page.block_assets(), [photo, ticket]);
        assert_eq!(page.images(), [photo]);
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
