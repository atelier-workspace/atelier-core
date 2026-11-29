//! Helpers shared by the unit tests of every module. Compiled only for tests.

use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;

use crate::{Block, BlockKind, Page};

/// Builds a page from `(kind, text)` pairs, so tests can describe a page in
/// one line.
pub(crate) fn page_with(blocks: &[(BlockKind, &str)]) -> Page {
    Page::from_blocks(
        blocks
            .iter()
            .map(|(kind, text)| Block::new(*kind, *text))
            .collect(),
    )
}

/// The type of every block, in order.
pub(crate) fn kinds(page: &Page) -> Vec<BlockKind> {
    page.blocks.iter().map(|block| block.kind).collect()
}

/// The text of every block, in order.
pub(crate) fn texts(page: &Page) -> Vec<&str> {
    page.blocks
        .iter()
        .map(|block| block.text.as_str())
        .collect()
}

/// A `.zip` archive holding these files, for the import's tests.
pub(crate) fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in files {
        writer
            .start_file(*path, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}
