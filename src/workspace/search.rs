//! The omnisearch (ADR 0027): finding documents by title and content, with
//! the filters of the search field.

use std::collections::HashSet;

use super::{DocumentInfo, DocumentKind, StoreError, Workspace};
use crate::database::comparable_text;
use crate::ids::DocumentId;
use crate::search::{
    CONTENT_SEARCH_MIN_CHARACTERS, SearchFilter, SearchResult, SearchableText, excerpt,
    search_words, title_holds_words,
};

/// How well a title matches the query: lower comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TitleMatch {
    /// The title starts with the query.
    Start,
    /// The title holds the query somewhere.
    Inside,
    /// The title holds every word of the query, in any order.
    Words,
}

impl Workspace {
    /// The documents matching `query` under `filter`, best first, at most
    /// `limit` of them (ADR 0027). Case and accents are ignored.
    ///
    /// The ranking, in tiers: titles starting with the query, titles
    /// holding it, titles holding all its words, then documents whose
    /// content holds all its words (from
    /// [`CONTENT_SEARCH_MIN_CHARACTERS`] on, unsaved documents first, then
    /// by relevance). A content result carries an [`Excerpt`] of where it
    /// matched. With [`SearchFilter::PagesFirst`], pages come before the
    /// other kinds, each keeping its order.
    ///
    /// An empty query lists the filter's documents by title.
    ///
    /// Fails only if the store can't be read.
    ///
    /// ```
    /// use atelier_core::{SearchFilter, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let trip = workspace.create_page("Trip to Osaka");
    /// let found = workspace.search("osa", SearchFilter::Everything, 10)?;
    /// assert_eq!(found[0].document, trip);
    /// # Ok::<(), atelier_core::StoreError>(())
    /// ```
    ///
    /// [`Excerpt`]: crate::Excerpt
    pub fn search(
        &self,
        query: &str,
        filter: SearchFilter,
        limit: usize,
    ) -> Result<Vec<SearchResult>, StoreError> {
        let folded_query = comparable_text(query);
        let candidates = self.search_candidates(filter, !folded_query.is_empty());
        let words = search_words(query);

        let mut by_title: Vec<(TitleMatch, String, DocumentId)> = candidates
            .iter()
            .filter_map(|info| {
                let title = comparable_text(&info.title);
                let title_match = if title.starts_with(&folded_query) {
                    TitleMatch::Start
                } else if title.contains(&folded_query) {
                    TitleMatch::Inside
                } else if title_holds_words(&info.title, &words) {
                    TitleMatch::Words
                } else {
                    return None;
                };
                Some((title_match, title, info.id))
            })
            .collect();
        by_title.sort();
        let mut found: Vec<DocumentId> = by_title.into_iter().map(|(_, _, id)| id).collect();
        let found_by_title = found.len();

        let long_enough = folded_query.chars().count() >= CONTENT_SEARCH_MIN_CHARACTERS;
        if filter.searches_content() && long_enough && !words.is_empty() {
            let candidate_ids: HashSet<DocumentId> =
                candidates.iter().map(|info| info.id).collect();
            let already_found: HashSet<DocumentId> = found.iter().copied().collect();
            for document_id in self.content_matches(&words)? {
                if candidate_ids.contains(&document_id) && !already_found.contains(&document_id) {
                    found.push(document_id);
                }
            }
        }

        let mut kinds_found: Vec<(DocumentId, bool)> = found
            .iter()
            .enumerate()
            .map(|(position, &id)| (id, position >= found_by_title))
            .collect();
        if filter == SearchFilter::PagesFirst {
            // A stable sort: each kind keeps its order.
            kinds_found.sort_by_key(|&(id, _)| self.kind_of(id) != Some(DocumentKind::Page));
        }
        // Searching inside a page, the page itself comes first when it
        // matches: it is where the user is looking.
        if let SearchFilter::Inside(container) = filter
            && let Some(position) = kinds_found.iter().position(|&(id, _)| id == container)
        {
            let container_found = kinds_found.remove(position);
            kinds_found.insert(0, container_found);
        }
        kinds_found.truncate(limit);
        kinds_found
            .into_iter()
            .map(|(document, found_in_content)| {
                let excerpt = if found_in_content {
                    self.searchable_text(document)?
                        .and_then(|text| excerpt(&text.body, &words))
                } else {
                    None
                };
                Ok(SearchResult { document, excerpt })
            })
            .collect()
    }

    /// The documents a search under `filter` may find. With `Inside`, the
    /// container itself is one of them when `with_container` (something is
    /// typed): an empty query lists only what it holds.
    fn search_candidates(&self, filter: SearchFilter, with_container: bool) -> Vec<&DocumentInfo> {
        let inside: HashSet<DocumentId> = match filter {
            SearchFilter::Inside(container) => {
                let mut inside: HashSet<DocumentId> =
                    self.descendants(container).into_iter().collect();
                if with_container {
                    inside.insert(container);
                }
                inside
            }
            _ => HashSet::new(),
        };
        self.index
            .values()
            .filter(|info| match filter {
                SearchFilter::Everything | SearchFilter::PagesFirst | SearchFilter::Titles => {
                    !self.is_in_trash(info.id)
                }
                SearchFilter::Databases => {
                    info.kind == DocumentKind::Database && !self.is_in_trash(info.id)
                }
                SearchFilter::Whiteboards => {
                    info.kind == DocumentKind::Whiteboard && !self.is_in_trash(info.id)
                }
                SearchFilter::Bin => self.is_in_trash(info.id),
                SearchFilter::Inside(_) => inside.contains(&info.id),
            })
            .collect()
    }

    /// Every document inside `container`, at any depth: sub-pages, rows,
    /// cards. Documents in the Bin are no longer listed by their parent, so
    /// they are left out.
    fn descendants(&self, container: DocumentId) -> Vec<DocumentId> {
        let mut found = Vec::new();
        let mut to_visit = vec![container];
        let mut visited = HashSet::new();
        while let Some(document_id) = to_visit.pop() {
            // A cycle is a bug that `validate` reports; never loop forever.
            if !visited.insert(document_id) {
                continue;
            }
            if let Some(info) = self.info(document_id) {
                for &child in &info.children {
                    found.push(child);
                    to_visit.push(child);
                }
            }
        }
        found
    }

    /// The documents whose content holds every one of `words`: the unsaved
    /// ones first (searched in memory, since the store's index only knows
    /// their last save), then what the store finds among the others.
    fn content_matches(&self, words: &[String]) -> Result<Vec<DocumentId>, StoreError> {
        let mut unsaved: Vec<DocumentId> = self.unsaved_documents.iter().copied().collect();
        unsaved.sort_by_key(|document_id| document_id.0);
        let mut found: Vec<DocumentId> = unsaved
            .into_iter()
            .filter(|&document_id| {
                self.searchable_text_in_memory(document_id)
                    .is_some_and(|text| text.matches(words))
            })
            .collect();
        for document_id in self.store.search_content(words)? {
            let changed_since = self.unsaved_documents.contains(&document_id)
                || self.deleted_documents.contains(&document_id);
            if !changed_since {
                found.push(document_id);
            }
        }
        Ok(found)
    }

    /// The searchable text of a document as it is now: from memory when it
    /// is loaded, from the store otherwise.
    fn searchable_text(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<SearchableText>, StoreError> {
        match self.searchable_text_in_memory(document_id) {
            Some(text) => Ok(Some(text)),
            None => self.store.load_searchable_text(document_id),
        }
    }

    /// The searchable text of a loaded document, `None` if it isn't loaded.
    fn searchable_text_in_memory(&self, document_id: DocumentId) -> Option<SearchableText> {
        if let Some(page) = self.loaded_pages.get(&document_id) {
            return Some(SearchableText::of_page(page));
        }
        self.loaded_whiteboards
            .get(&document_id)
            .map(SearchableText::of_whiteboard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind};

    fn ids(results: &[SearchResult]) -> Vec<DocumentId> {
        results.iter().map(|result| result.document).collect()
    }

    fn search(workspace: &Workspace, query: &str, filter: SearchFilter) -> Vec<DocumentId> {
        ids(&workspace.search(query, filter, 50).unwrap())
    }

    /// Adds a paragraph holding `text` at the end of `page`.
    fn write(workspace: &mut Workspace, page: DocumentId, text: &str) {
        workspace.edit_page(page, |page| {
            page.blocks.push(Block::new(BlockKind::Paragraph, text));
        });
    }

    #[test]
    fn titles_starting_with_the_query_come_first_then_titles_holding_it_then_their_words() {
        let mut workspace = Workspace::new();
        let words = workspace.create_page("Osaka trip");
        let inside = workspace.create_page("My trip to Osaka");
        let start = workspace.create_page("Trip to Osaka");
        let words_only = workspace.create_page("Osaka, a trip");
        assert_eq!(
            search(&workspace, "trip to", SearchFilter::Everything),
            [start, inside]
        );
        assert_eq!(
            search(&workspace, "osaka trip", SearchFilter::Everything),
            [words, inside, words_only, start],
        );
    }

    #[test]
    fn the_content_is_found_after_the_titles_with_an_excerpt() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        write(&mut workspace, notes, "Book the ryokan in Kyoto");
        let ryokan = workspace.create_page("Ryokans");
        workspace.save_changes().unwrap();

        let found = workspace
            .search("ryokan", SearchFilter::Everything, 10)
            .unwrap();
        assert_eq!(ids(&found), [ryokan, notes]);
        assert_eq!(found[0].excerpt, None, "a title match has no excerpt");
        let excerpt = found[1].excerpt.as_ref().unwrap();
        assert_eq!(excerpt.text, "Book the ryokan in Kyoto");
        assert_eq!(&excerpt.text[excerpt.highlights[0].clone()], "ryokan");
    }

    #[test]
    fn unsaved_changes_are_found_and_old_saved_text_is_not() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        write(&mut workspace, notes, "Book the ryokan");
        workspace.save_changes().unwrap();
        workspace.edit_page(notes, |page| {
            page.blocks.last_mut().unwrap().text = "Book the hotel".to_string()
        });

        assert_eq!(
            search(&workspace, "hotel", SearchFilter::Everything),
            [notes]
        );
        assert!(search(&workspace, "ryokan", SearchFilter::Everything).is_empty());
        workspace.save_changes().unwrap();
        assert_eq!(
            search(&workspace, "hotel", SearchFilter::Everything),
            [notes]
        );
        assert!(search(&workspace, "ryokan", SearchFilter::Everything).is_empty());
    }

    #[test]
    fn a_single_character_searches_the_titles_only() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        write(&mut workspace, notes, "kyoto");
        let kyoto = workspace.create_page("Kyoto");
        assert_eq!(search(&workspace, "k", SearchFilter::Everything), [kyoto]);
        assert_eq!(
            search(&workspace, "ky", SearchFilter::Everything),
            [kyoto, notes]
        );
    }

    #[test]
    fn the_bin_is_searched_only_with_its_filter() {
        let mut workspace = Workspace::new();
        let kept = workspace.create_page("Kyoto plans");
        let binned = workspace.create_page("Kyoto draft");
        workspace.move_to_trash(binned).unwrap();
        assert_eq!(
            search(&workspace, "kyoto", SearchFilter::Everything),
            [kept]
        );
        assert_eq!(search(&workspace, "kyoto", SearchFilter::Bin), [binned]);
    }

    #[test]
    fn kind_filters_keep_only_their_kind_and_titles() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Books to read");
        let database = workspace.create_database("Books");
        let whiteboard = workspace.create_whiteboard("Books map");
        let row = workspace.add_database_row(database, "Dune").unwrap();
        write(&mut workspace, row, "books everywhere");

        assert_eq!(
            search(&workspace, "books", SearchFilter::Databases),
            [database]
        );
        assert_eq!(
            search(&workspace, "books", SearchFilter::Whiteboards),
            [whiteboard]
        );
        let titles = search(&workspace, "books", SearchFilter::Titles);
        assert_eq!(titles, [database, whiteboard, page]);
        assert!(search(&workspace, "everywhere", SearchFilter::Titles).is_empty());
        assert_eq!(
            search(&workspace, "everywhere", SearchFilter::Everything),
            [row]
        );
    }

    #[test]
    fn pages_first_puts_pages_before_databases_and_whiteboards() {
        let mut workspace = Workspace::new();
        let database = workspace.create_database("Books");
        let whiteboard = workspace.create_whiteboard("Books map");
        let page = workspace.create_page("Books to read");
        assert_eq!(
            search(&workspace, "books", SearchFilter::Everything),
            [database, whiteboard, page]
        );
        assert_eq!(
            search(&workspace, "books", SearchFilter::PagesFirst),
            [page, database, whiteboard]
        );
    }

    #[test]
    fn inside_a_database_only_its_rows_are_searched() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let films = workspace.create_database("Films");
        let dune_book = workspace.add_database_row(books, "Dune").unwrap();
        workspace.add_database_row(films, "Dune").unwrap();
        workspace.create_page("Dune notes");
        assert_eq!(
            search(&workspace, "dune", SearchFilter::Inside(books)),
            [dune_book]
        );
        assert_eq!(
            search(&workspace, "", SearchFilter::Inside(books)),
            [dune_book]
        );
    }

    #[test]
    fn inside_a_page_its_sub_pages_are_searched_at_any_depth() {
        let mut workspace = Workspace::new();
        let travels = workspace.create_page("Travels");
        let japan = workspace.create_sub_page(travels, 1, "Japan").unwrap();
        let kyoto = workspace.create_sub_page(japan, 1, "Kyoto").unwrap();
        workspace.create_page("Kyoto elsewhere");
        assert_eq!(
            search(&workspace, "kyoto", SearchFilter::Inside(travels)),
            [kyoto]
        );
    }

    #[test]
    fn inside_a_page_the_page_itself_comes_first_when_it_matches() {
        let mut workspace = Workspace::new();
        let welcome = workspace.create_page("Welcome");
        write(&mut workspace, welcome, "Click to open it");
        let shortcuts = workspace
            .create_sub_page(welcome, 1, "Open shortcuts")
            .unwrap();
        workspace.save_changes().unwrap();

        let found = workspace
            .search("open", SearchFilter::Inside(welcome), 10)
            .unwrap();
        assert_eq!(ids(&found), [welcome, shortcuts]);
        assert_eq!(found[0].excerpt.as_ref().unwrap().text, "Click to open it");
        assert_eq!(
            search(&workspace, "shortcuts", SearchFilter::Inside(welcome)),
            [shortcuts],
            "not when it doesn't match"
        );
        assert_eq!(
            search(&workspace, "", SearchFilter::Inside(welcome)),
            [shortcuts],
            "an empty query lists what it holds"
        );
    }

    #[test]
    fn an_empty_query_lists_the_documents_by_title_and_the_limit_is_kept() {
        let mut workspace = Workspace::new();
        let beta = workspace.create_page("beta");
        let alpha = workspace.create_page("Alpha");
        workspace.create_page("Gamma");
        assert_eq!(
            ids(&workspace.search("  ", SearchFilter::Everything, 2).unwrap()),
            [alpha, beta]
        );
    }

    #[test]
    fn deleted_documents_are_never_found() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        write(&mut workspace, notes, "ryokan");
        workspace.save_changes().unwrap();
        workspace.move_to_trash(notes).unwrap();
        workspace.empty_trash();
        assert!(search(&workspace, "ryokan", SearchFilter::Bin).is_empty());
        workspace.save_changes().unwrap();
        assert!(search(&workspace, "ryokan", SearchFilter::Bin).is_empty());
    }
}
