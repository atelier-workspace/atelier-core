//! The databases a page shows through view blocks (ADR 0023), listed for
//! the workspace's index: the sidebar shows them under the page, and the
//! workspace knows which pages still show a database, without loading any
//! page.

use serde::{Deserialize, Serialize};

use super::Page;
use crate::block::BlockKind;
use crate::ids::{BlockId, DocumentId};

/// One database view block of a page, as the index lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewBlock {
    /// The block.
    pub block: BlockId,
    /// The database it shows.
    pub database: DocumentId,
    /// The name of its first view: the sidebar names the entry
    /// "*database* – *view*".
    pub view_name: String,
}

impl Page {
    /// The database view blocks of the page, in reading order.
    pub fn view_blocks(&self) -> Vec<ViewBlock> {
        self.blocks
            .iter()
            .filter_map(|block| match block.kind {
                BlockKind::DatabaseView { database } => Some(ViewBlock {
                    block: block.id,
                    database,
                    view_name: block
                        .views
                        .first()
                        .map(|view| view.name.clone())
                        .unwrap_or_default(),
                }),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;
    use crate::database::{View, ViewLayout};

    #[test]
    fn a_page_lists_its_view_blocks_with_their_first_view() {
        let books = DocumentId::new();
        let mut view_block = Block::new(BlockKind::DatabaseView { database: books }, "");
        view_block.views = vec![
            View::new("To read", ViewLayout::Table),
            View::new("Read", ViewLayout::Gallery),
        ];
        let block_id = view_block.id;
        let mut page = Page::new("Notes");
        page.blocks.push(view_block);
        assert_eq!(
            page.view_blocks(),
            [ViewBlock {
                block: block_id,
                database: books,
                view_name: "To read".to_string(),
            }]
        );
    }
}
