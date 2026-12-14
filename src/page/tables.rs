//! Simple tables inside a page (`BlockKind::Table`, ADR 0074): placing one
//! and changing its cells.

use super::Page;
use crate::block::BlockKind;
use crate::ids::BlockId;
use crate::text_table::TextTable;

impl Page {
    /// Puts a new table, its cells empty, at `block_index`, and returns the
    /// index where it landed: an empty paragraph there is replaced, any
    /// other block is kept and the table goes right below it (like
    /// `/page`).
    ///
    /// ```
    /// use atelier_core::{BlockKind, Page};
    ///
    /// let mut page = Page::new("Trip");
    /// let index = page.place_table_block(1);
    /// assert_eq!(page.blocks[index].kind, BlockKind::Table);
    /// ```
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block.
    pub fn place_table_block(&mut self, block_index: usize) -> usize {
        self.place_block(block_index, BlockKind::Table)
    }

    /// The cells of the table block `block`, `None` if the page has no such
    /// table.
    pub fn table(&self, block: BlockId) -> Option<&TextTable> {
        self.blocks
            .iter()
            .find(|candidate| candidate.id == block)?
            .table
            .as_ref()
    }

    /// The cells of the table block `block`, to change them: write in one,
    /// add or remove a row or a column. `None` if the page has no such
    /// table.
    pub fn table_mut(&mut self, block: BlockId) -> Option<&mut TextTable> {
        self.blocks
            .iter_mut()
            .find(|candidate| candidate.id == block)?
            .table
            .as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InvariantError;
    use crate::block::Block;
    use crate::caret::Caret;

    /// A title, a paragraph, a table and a paragraph.
    fn page_with_a_table() -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Trip"),
            Block::new(BlockKind::Paragraph, "Above"),
            Block::new(BlockKind::Table, ""),
            Block::new(BlockKind::Paragraph, "Below"),
        ])
    }

    #[test]
    fn a_table_replaces_an_empty_paragraph_or_goes_below() {
        let mut page = Page::new("Trip");
        assert_eq!(page.place_table_block(1), 1);
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(page.validate(), Ok(()));
        assert_eq!(page.place_table_block(1), 2);
        assert_eq!(page.blocks.len(), 3);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn the_cells_of_a_table_are_changed_through_its_block() {
        let mut page = page_with_a_table();
        let [above, table] = [page.blocks[1].id, page.blocks[2].id];
        assert!(page.table_mut(table).unwrap().set_cell(1, 0, "Kyoto"));
        assert!(page.table_mut(table).unwrap().insert_row(0));
        assert_eq!(page.table(table).unwrap().cell(2, 0), Some("Kyoto"));
        assert!(page.table_mut(above).is_none());
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn typing_around_a_table_never_deletes_it() {
        let page = page_with_a_table();
        let mut edited = page.clone();
        // Backspace below: the cursor goes to the nearest text above.
        assert_eq!(edited.backspace_at_start(3), Some(Caret::new(1, 5)));
        // Delete above, and Backspace on the table itself.
        assert_eq!(edited.delete_at_end(1), None);
        assert_eq!(edited.backspace_at_start(2), None);
        assert_eq!(edited, page);
    }

    #[test]
    fn no_text_turns_into_a_table_and_no_table_into_text() {
        let page = page_with_a_table();
        let mut edited = page.clone();
        assert_eq!(edited.turn_into(1, BlockKind::Table), None);
        assert_eq!(edited.turn_into(2, BlockKind::Paragraph), None);
        assert_eq!(edited.insert_block_after(1, BlockKind::Table), None);
        assert!(!edited.turn_blocks_into(1..3, BlockKind::Table));
        assert_eq!(edited, page);
        // Among other blocks, the table stays as it is.
        assert!(edited.turn_blocks_into(1..4, BlockKind::Bulleted));
        assert_eq!(edited.blocks[2], page.blocks[2]);
        assert_eq!(edited.validate(), Ok(()));
    }

    #[test]
    fn a_table_and_its_cells_go_together() {
        let mut page = page_with_a_table();
        let cells = page.blocks[2].table.take();
        assert_eq!(page.validate(), Err(InvariantError::InvalidTable(2)));
        page.blocks[1].table = cells;
        assert_eq!(page.validate(), Err(InvariantError::InvalidTable(1)));
    }

    #[test]
    fn deleting_a_selected_table_is_allowed() {
        let mut page = page_with_a_table();
        page.delete_blocks(2..3);
        assert_eq!(page.blocks.len(), 3);
        assert_eq!(page.validate(), Ok(()));
    }
}
