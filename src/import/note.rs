//! What a reader says about a page it converted: each sentence of the
//! report, and where in the page it happened, so the report can lead
//! there (ADR 0062).

/// One conversion made while reading a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedNote {
    /// What was converted or left out, as a sentence to show.
    pub message: String,
    /// The places concerned, as indexes in
    /// [`ImportedPage::blocks`](super::ImportedPage::blocks); none for what
    /// concerns the page as a whole. An index may be one past the last
    /// block, when what it announced was dropped.
    pub positions: Vec<usize>,
}

/// A note equals its sentence, wherever it happened.
impl PartialEq<&str> for ImportedNote {
    fn eq(&self, message: &&str) -> bool {
        self.message == *message
    }
}

/// Adds `message` once to `notes`, and `position` to its places.
pub(crate) fn add_imported_note(
    notes: &mut Vec<ImportedNote>,
    message: &str,
    position: Option<usize>,
) {
    let index = notes
        .iter()
        .position(|note| note.message == message)
        .unwrap_or_else(|| {
            notes.push(ImportedNote {
                message: message.to_string(),
                positions: Vec::new(),
            });
            notes.len() - 1
        });
    let positions = &mut notes[index].positions;
    if let Some(position) = position
        && !positions.contains(&position)
    {
        positions.push(position);
    }
}
