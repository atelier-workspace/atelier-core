//! Page history: the versions of a page, to look at and restore (ADR 0079).
//!
//! A **version** is a complete copy of a page as it was saved at some
//! moment. This module holds what the stores and the app share:
//!
//! - the neutral types the app sees ([`VersionId`], [`VersionSummary`]),
//!   which say nothing of how versions are stored, so a change log from the
//!   sync can replace the storage later;
//! - the rules, as plain functions the stores both follow: when a save
//!   archives the old content ([`archives_old_content`]) and which versions
//!   the limits let go ([`versions_to_prune`]).

use std::collections::HashSet;
use std::fmt;

use super::{Actor, DocumentFacts, DocumentKind, EditKind, PageCaret, StoreError, Workspace};
use crate::block::{Block, BlockKind};
use crate::ids::{AssetId, DocumentId};
use crate::page::Page;

/// A version of a page. Only the store that made it knows what it stands
/// for; ids of two documents never clash, but the app only needs to give
/// back what it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VersionId(pub i64);

/// What the history panel shows of a version, without its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionSummary {
    /// The version, to ask for its content or restore it.
    pub id: VersionId,
    /// When the page had this content (seconds since 1970, UTC): the time
    /// of its last save, or, for a named version, the time it was named.
    pub taken_at: u64,
    /// Who made the changes that led to this content (ADR 0063). Several
    /// actors in a row are credited to the last one.
    pub actor: Actor,
    /// The name the person gave it, `None` for a version made by the app.
    pub name: Option<String>,
    /// The size of the saved content in bytes: what the limits count.
    pub size_in_bytes: usize,
}

impl Actor {
    /// The actor as it is saved with a version: `user`, `import` or
    /// `agent:` followed by the agent's name.
    pub(crate) fn to_stored_text(&self) -> String {
        match self {
            Actor::User => "user".to_string(),
            Actor::Import => "import".to_string(),
            Actor::Agent { name } => format!("agent:{name}"),
        }
    }

    /// The actor saved by [`Actor::to_stored_text`]. A text this build
    /// doesn't know is the user: a version is never refused for it.
    pub(crate) fn from_stored_text(text: &str) -> Self {
        match text {
            "import" => Actor::Import,
            _ => match text.strip_prefix("agent:") {
                Some(name) => Actor::Agent {
                    name: name.to_string(),
                },
                None => Actor::User,
            },
        }
    }
}

/// A page idle for this long (in seconds) has ended an editing session: the
/// next save archives its old content.
pub(crate) const IDLE_BEFORE_NEW_SESSION: u64 = 5 * 60;
/// In a long session, the old content is archived when the latest version
/// is this old (in seconds).
pub(crate) const LONGEST_TIME_BETWEEN_VERSIONS: u64 = 30 * 60;
/// Everything of this many recent seconds is kept, up to
/// [`MOST_VERSIONS_IN_A_DAY`].
const KEEP_EVERYTHING_FOR: u64 = 24 * 60 * 60;
/// The most versions kept in the last [`KEEP_EVERYTHING_FOR`].
pub(crate) const MOST_VERSIONS_IN_A_DAY: usize = 50;
/// Then one version per day is kept, until this age (in seconds).
const KEEP_ONE_PER_DAY_FOR: u64 = 30 * 24 * 60 * 60;
/// Then one version per week is kept, until this age (in seconds).
const KEEP_ONE_PER_WEEK_FOR: u64 = 183 * 24 * 60 * 60;
/// The most bytes of versions kept for one document.
pub(crate) const MOST_BYTES_PER_DOCUMENT: usize = 20 * 1024 * 1024;

const SECONDS_IN_A_DAY: u64 = 24 * 60 * 60;
const SECONDS_IN_A_WEEK: u64 = 7 * SECONDS_IN_A_DAY;

/// What a store knows of a document's saved state, before a save
/// overwrites it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SavedState {
    /// When it was saved. 0 for a document saved before layout 17: its age
    /// is unknown, so it is not archived.
    pub(crate) saved_at: u64,
    /// The size of its saved content.
    pub(crate) content_size: usize,
    /// When its latest version was taken, `None` if it has none.
    pub(crate) latest_version_at: Option<u64>,
}

/// Whether a save at `now`, writing `new_content_size` bytes, archives the
/// old content of a document as a version (ADR 0079): when the document
/// was idle, when the latest version is old, or when the content shrinks
/// by more than half.
pub(crate) fn archives_old_content(old: SavedState, new_content_size: usize, now: u64) -> bool {
    if old.saved_at == 0 {
        return false;
    }
    let idle = now.saturating_sub(old.saved_at) >= IDLE_BEFORE_NEW_SESSION;
    // A page with no version yet has no clock for a long session: its first
    // version comes with its first idle moment or big deletion.
    let long_session = old
        .latest_version_at
        .is_some_and(|latest| old.saved_at.saturating_sub(latest) >= LONGEST_TIME_BETWEEN_VERSIONS);
    let big_deletion = new_content_size.saturating_mul(2) < old.content_size;
    idle || long_session || big_deletion
}

/// A version as the pruning rules see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrunableVersion {
    /// Which version.
    pub(crate) id: VersionId,
    /// When it was taken.
    pub(crate) taken_at: u64,
    /// Whether the person named it: never pruned.
    pub(crate) named: bool,
    /// Its size in bytes.
    pub(crate) size_in_bytes: usize,
}

/// The versions of one document the limits let go at `now` (ADR 0079):
/// of the unnamed ones, keep every one of the last 24 hours (the newest
/// 50), then the newest of each day for 30 days, then the newest of each
/// week for six months; then drop the oldest unnamed ones while the total
/// is above 20 MB. The newest unnamed version always stays. Named
/// versions are never listed.
pub(crate) fn versions_to_prune(versions: &[PrunableVersion], now: u64) -> Vec<VersionId> {
    let mut unnamed: Vec<&PrunableVersion> =
        versions.iter().filter(|version| !version.named).collect();
    unnamed.sort_by_key(|version| std::cmp::Reverse((version.taken_at, version.id)));

    let mut pruned = Vec::new();
    let mut kept: Vec<&PrunableVersion> = Vec::new();
    let mut recent_count = 0;
    let mut last_day = None;
    let mut last_week = None;
    for version in unnamed {
        let age = now.saturating_sub(version.taken_at);
        let keep = if age < KEEP_EVERYTHING_FOR {
            recent_count += 1;
            recent_count <= MOST_VERSIONS_IN_A_DAY
        } else if age < KEEP_ONE_PER_DAY_FOR {
            let day = version.taken_at / SECONDS_IN_A_DAY;
            let first_of_the_day = last_day != Some(day);
            last_day = Some(day);
            first_of_the_day
        } else if age < KEEP_ONE_PER_WEEK_FOR {
            let week = version.taken_at / SECONDS_IN_A_WEEK;
            let first_of_the_week = last_week != Some(week);
            last_week = Some(week);
            first_of_the_week
        } else {
            false
        };
        if keep {
            kept.push(version);
        } else {
            pruned.push(version.id);
        }
    }

    // The size limit counts named versions too, but only unnamed ones go.
    let named_bytes: usize = versions
        .iter()
        .filter(|version| version.named)
        .map(|version| version.size_in_bytes)
        .sum();
    let mut total: usize = named_bytes + kept.iter().map(|v| v.size_in_bytes).sum::<usize>();
    while total > MOST_BYTES_PER_DOCUMENT && kept.len() > 1 {
        let oldest = kept.pop().expect("more than one version is kept");
        total -= oldest.size_in_bytes;
        pruned.push(oldest.id);
    }
    pruned
}

/// Why a history operation could not be done.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryError {
    /// The workspace is read-only (ADR 0039).
    ReadOnly,
    /// The document is not an ordinary page: databases and whiteboards
    /// have no version to restore yet (ADR 0079).
    NotAPage,
    /// The page has no such version (it may have been pruned or deleted).
    NoSuchVersion,
    /// The store failed.
    Store(StoreError),
}

impl fmt::Display for HistoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HistoryError::ReadOnly => write!(formatter, "the workspace is read-only"),
            HistoryError::NotAPage => {
                write!(
                    formatter,
                    "only the history of an ordinary page can be used"
                )
            }
            HistoryError::NoSuchVersion => write!(formatter, "this version no longer exists"),
            HistoryError::Store(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for HistoryError {}

impl From<StoreError> for HistoryError {
    fn from(error: StoreError) -> Self {
        HistoryError::Store(error)
    }
}

impl Workspace {
    /// When a document was last saved and how much it weighs, with the
    /// images and files it uses. It reflects what was **saved**: save the
    /// changes first to count the latest ones. `Ok(None)` for a document
    /// never saved, unknown, or in a store that doesn't keep count (one in
    /// memory).
    pub fn document_facts(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<DocumentFacts>, StoreError> {
        let Some(info) = self.info(document_id) else {
            return Ok(None);
        };
        let mut assets: Vec<AssetId> = info
            .block_assets
            .iter()
            .copied()
            .chain(info.cover)
            .collect();
        assets.sort_by_key(|asset| asset.0);
        assets.dedup();
        self.store.load_document_facts(document_id, &assets)
    }

    /// The saved versions of a page, newest first (ADR 0079). They reflect
    /// what was **saved**: save the changes first to include the latest
    /// ones in the page's current state. A document without history (or
    /// that doesn't exist) has none.
    pub fn page_versions(&self, page_id: DocumentId) -> Result<Vec<VersionSummary>, StoreError> {
        self.store.list_versions(page_id)
    }

    /// The page as a version holds it, to show read-only. `Ok(None)` if the
    /// page has no such version.
    pub fn page_version(
        &self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<Option<Page>, StoreError> {
        self.store.load_version(page_id, version_id)
    }

    /// Saves the changes, then makes a **named version** of the page as it
    /// is now: what "Save a version…" does. Named versions are never
    /// pruned by the history's limits.
    ///
    /// Fails for a read-only workspace, for a document that is not an
    /// ordinary page, and when saving fails.
    pub fn name_page_version(
        &mut self,
        page_id: DocumentId,
        name: &str,
    ) -> Result<VersionId, HistoryError> {
        self.name_page_version_at(page_id, name, super::trash::seconds_since_1970())
    }

    /// [`Workspace::name_page_version`] as if the clock said `now`.
    pub fn name_page_version_at(
        &mut self,
        page_id: DocumentId,
        name: &str,
        now: u64,
    ) -> Result<VersionId, HistoryError> {
        self.check_page_can_be_versioned(page_id)?;
        self.save_changes_at(now)?;
        let name = name.trim();
        let name = if name.is_empty() {
            "Untitled version"
        } else {
            name
        };
        self.store
            .archive_current_version(page_id, Some(name), &Actor::User, now)?
            .ok_or(HistoryError::NotAPage)
    }

    /// Deletes one version of a page, named or not.
    pub fn delete_page_version(
        &mut self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<(), HistoryError> {
        if self.is_read_only() {
            return Err(HistoryError::ReadOnly);
        }
        Ok(self.store.delete_version(page_id, version_id)?)
    }

    /// Puts a version's content in place of the page's current one, as an
    /// undo step (Cmd+Z takes it back), after making a version of the state
    /// it replaces: nothing is lost (ADR 0079). `caret` is where the cursor
    /// is now, for the undo step.
    ///
    /// The page keeps its place (its parent, the Bin). Its sub-pages are
    /// reconciled: a link to a sub-page that is gone, in the Bin or moved
    /// elsewhere since is dropped, and a sub-page the version didn't know
    /// is linked again at the end of the page.
    ///
    /// Restoring the content the page already has changes nothing.
    pub fn restore_page_version(
        &mut self,
        page_id: DocumentId,
        version_id: VersionId,
        caret: PageCaret,
    ) -> Result<(), HistoryError> {
        self.restore_page_version_at(
            page_id,
            version_id,
            caret,
            super::trash::seconds_since_1970(),
        )
    }

    /// [`Workspace::restore_page_version`] as if the clock said `now`.
    pub fn restore_page_version_at(
        &mut self,
        page_id: DocumentId,
        version_id: VersionId,
        caret: PageCaret,
        now: u64,
    ) -> Result<(), HistoryError> {
        self.check_page_can_be_versioned(page_id)?;
        let mut restored = self
            .store
            .load_version(page_id, version_id)?
            .ok_or(HistoryError::NoSuchVersion)?;
        self.save_changes_at(now)?;
        if self
            .page(page_id)
            .is_some_and(|current| *current == restored)
        {
            return Ok(());
        }
        let actor = self.undo_actor().cloned().unwrap_or_default();
        self.store
            .archive_current_version(page_id, None, &actor, now)?;

        let (parent, trashed_at) = {
            let current = self.open_page(page_id).ok_or(HistoryError::NotAPage)?;
            (current.parent, current.trashed_at)
        };
        let current_sub_pages = self
            .info(page_id)
            .map(|info| info.children.clone())
            .unwrap_or_default();
        // A link the version holds stays only if that page is still here,
        // out of the Bin, and still this page's child.
        let gone: HashSet<DocumentId> = restored
            .blocks
            .iter()
            .filter_map(|block| block.kind.linked_page())
            .filter(|child| {
                !self
                    .info(*child)
                    .is_some_and(|info| info.parent == Some(page_id) && info.trashed_at.is_none())
            })
            .collect();

        self.start_undo_step(caret, EditKind::Other);
        self.edit_page(page_id, |page| {
            restored.id = page.id;
            restored.parent = parent;
            restored.trashed_at = trashed_at;
            restored.blocks.retain(|block| {
                block
                    .kind
                    .linked_page()
                    .is_none_or(|child| !gone.contains(&child))
            });
            let linked: HashSet<DocumentId> = restored
                .blocks
                .iter()
                .filter_map(|block| block.kind.linked_page())
                .collect();
            for child in current_sub_pages {
                if !linked.contains(&child) {
                    restored
                        .blocks
                        .push(Block::new(BlockKind::Page { page: child }, ""));
                }
            }
            *page = restored;
        });
        Ok(())
    }

    /// Whether the document is an ordinary page whose history can be used.
    fn check_page_can_be_versioned(&self, page_id: DocumentId) -> Result<(), HistoryError> {
        if self.is_read_only() {
            return Err(HistoryError::ReadOnly);
        }
        match self.info(page_id).map(|info| info.kind) {
            Some(DocumentKind::Page) => Ok(()),
            _ => Err(HistoryError::NotAPage),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const NOW: u64 = 100_000_000;

    fn state(saved_ago: u64, size: usize, latest_ago: Option<u64>) -> SavedState {
        SavedState {
            saved_at: NOW - saved_ago,
            content_size: size,
            latest_version_at: latest_ago.map(|ago| NOW - ago),
        }
    }

    #[test]
    fn an_idle_page_archives_its_old_content() {
        assert!(archives_old_content(state(300, 100, Some(310)), 100, NOW));
    }

    #[test]
    fn typing_on_in_a_session_archives_nothing() {
        assert!(!archives_old_content(state(1, 100, Some(60)), 100, NOW));
    }

    #[test]
    fn a_long_session_archives_every_half_hour() {
        assert!(archives_old_content(state(1, 100, Some(1_801)), 100, NOW));
        assert!(!archives_old_content(state(1, 100, Some(1_700)), 100, NOW));
    }

    #[test]
    fn a_page_never_versioned_waits_for_an_idle_moment_or_a_big_deletion() {
        assert!(!archives_old_content(state(1, 100, None), 100, NOW));
        assert!(archives_old_content(state(300, 100, None), 100, NOW));
    }

    #[test]
    fn deleting_more_than_half_archives_at_once() {
        assert!(archives_old_content(state(1, 100, Some(60)), 49, NOW));
        assert!(!archives_old_content(state(1, 100, Some(60)), 50, NOW));
    }

    #[test]
    fn a_page_saved_before_versions_existed_is_not_archived() {
        let unknown_age = SavedState {
            saved_at: 0,
            content_size: 100,
            latest_version_at: None,
        };
        assert!(!archives_old_content(unknown_age, 1, NOW));
    }

    #[test]
    fn actors_survive_being_saved_as_text() {
        for actor in [
            Actor::User,
            Actor::Import,
            Actor::Agent {
                name: "Helper: one".to_string(),
            },
        ] {
            assert_eq!(Actor::from_stored_text(&actor.to_stored_text()), actor);
        }
        assert_eq!(Actor::from_stored_text("something new"), Actor::User);
    }

    fn version(id: i64, ago: u64, named: bool, size: usize) -> PrunableVersion {
        PrunableVersion {
            id: VersionId(id),
            taken_at: NOW - ago,
            named,
            size_in_bytes: size,
        }
    }

    #[test]
    fn the_last_day_keeps_everything_up_to_fifty_versions() {
        let versions: Vec<_> = (0..60)
            .map(|i| version(i, 60 * (i as u64 + 1), false, 10))
            .collect();
        let pruned = versions_to_prune(&versions, NOW);
        // The ten oldest of the sixty go.
        assert_eq!(pruned.len(), 10);
        assert!(pruned.contains(&VersionId(59)));
        assert!(!pruned.contains(&VersionId(0)));
    }

    #[test]
    fn older_versions_keep_the_newest_of_each_day() {
        let day = 24 * 60 * 60;
        let versions = vec![
            version(1, 3 * day, false, 10),
            version(2, 3 * day + 60, false, 10),
            version(3, 4 * day, false, 10),
        ];
        let pruned = versions_to_prune(&versions, NOW);
        assert!(
            !pruned.contains(&VersionId(1)),
            "the newest of its day stays"
        );
        assert!(pruned.contains(&VersionId(2)));
    }

    #[test]
    fn versions_older_than_six_months_go_unless_named() {
        let old = 200 * 24 * 60 * 60;
        let versions = vec![version(1, old, false, 10), version(2, old, true, 10)];
        assert_eq!(versions_to_prune(&versions, NOW), vec![VersionId(1)]);
    }

    #[test]
    fn the_size_limit_drops_the_oldest_unnamed_versions_first() {
        let big = MOST_BYTES_PER_DOCUMENT / 2 + 1;
        let versions = vec![
            version(1, 60, false, big),
            version(2, 120, false, big),
            version(3, 180, true, 1),
        ];
        assert_eq!(versions_to_prune(&versions, NOW), vec![VersionId(2)]);
    }

    #[test]
    fn the_newest_version_stays_even_when_it_alone_is_too_big() {
        let versions = vec![version(1, 60, false, MOST_BYTES_PER_DOCUMENT * 2)];
        assert_eq!(versions_to_prune(&versions, NOW), vec![]);
    }

    proptest! {
        #[test]
        fn pruning_keeps_the_rules_and_changes_nothing_a_second_time(
            raw in proptest::collection::vec(
                (0u64..300 * 86_400, any::<bool>(), 0usize..8_000_000), 0..60)
        ) {
            let versions: Vec<PrunableVersion> = raw
                .iter()
                .enumerate()
                .map(|(i, (ago, named, size))| version(i as i64, *ago, *named, *size))
                .collect();
            let pruned = versions_to_prune(&versions, NOW);
            // Named versions are never pruned.
            for version in &versions {
                prop_assert!(!(version.named && pruned.contains(&version.id)));
            }
            let survivors: Vec<PrunableVersion> = versions
                .iter()
                .copied()
                .filter(|version| !pruned.contains(&version.id))
                .collect();
            // The newest unnamed version stays when it is recent.
            if let Some(newest) = versions
                .iter()
                .filter(|v| !v.named)
                .max_by_key(|v| (v.taken_at, v.id))
                && NOW - newest.taken_at < KEEP_EVERYTHING_FOR
            {
                prop_assert!(survivors.contains(newest));
            }
            // Pruning what is left prunes nothing.
            prop_assert_eq!(versions_to_prune(&survivors, NOW), vec![]);
            // The limits hold, unless one unnamed version is all that is left.
            let total: usize = survivors.iter().map(|v| v.size_in_bytes).sum();
            let unnamed_left = survivors.iter().filter(|v| !v.named).count();
            prop_assert!(total <= MOST_BYTES_PER_DOCUMENT || unnamed_left <= 1);
        }
    }

    // --- The workspace API, over the in-memory store ---------------------

    use crate::caret::Caret;

    const T0: u64 = 1_000_000;

    fn caret(page: DocumentId) -> PageCaret {
        PageCaret {
            page,
            caret: Caret::new(1, 0),
        }
    }

    /// A page whose body says `text`, saved at `at`.
    fn write(workspace: &mut Workspace, page: DocumentId, text: &str, at: u64) {
        workspace.start_undo_step(caret(page), EditKind::Other);
        workspace.edit_page(page, |page| page.blocks[1].text = text.to_string());
        workspace.save_changes_at(at).unwrap();
    }

    fn body(workspace: &Workspace, page: DocumentId) -> String {
        workspace.page(page).unwrap().blocks[1].text.clone()
    }

    #[test]
    fn a_new_editing_session_keeps_the_state_the_last_one_ended_with() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "first", T0);
        write(&mut workspace, page, "second", T0 + 1);
        assert_eq!(workspace.page_versions(page).unwrap(), vec![]);

        write(
            &mut workspace,
            page,
            "third",
            T0 + 1 + IDLE_BEFORE_NEW_SESSION,
        );

        let versions = workspace.page_versions(page).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].taken_at, T0 + 1, "when that content was saved");
        assert_eq!(versions[0].actor, Actor::User);
        assert_eq!(versions[0].name, None);
        let old = workspace
            .page_version(page, versions[0].id)
            .unwrap()
            .unwrap();
        assert_eq!(old.blocks[1].text, "second");
    }

    #[test]
    fn saving_the_same_content_again_makes_no_version() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "same", T0);
        write(
            &mut workspace,
            page,
            "same",
            T0 + 2 * IDLE_BEFORE_NEW_SESSION,
        );
        assert_eq!(workspace.page_versions(page).unwrap(), vec![]);
    }

    #[test]
    fn a_big_deletion_keeps_what_was_there_at_once() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, &"long text ".repeat(100), T0);
        write(&mut workspace, page, "", T0 + 5);
        let versions = workspace.page_versions(page).unwrap();
        assert_eq!(versions.len(), 1);
        let old = workspace
            .page_version(page, versions[0].id)
            .unwrap()
            .unwrap();
        assert_eq!(old.blocks[1].text, "long text ".repeat(100));
    }

    #[test]
    fn a_named_version_holds_the_page_as_it_is_now() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "draft one", T0);
        // Not saved yet: naming saves it first.
        workspace.start_undo_step(caret(page), EditKind::Other);
        workspace.edit_page(page, |page| page.blocks[1].text = "draft two".to_string());

        let id = workspace
            .name_page_version_at(page, "  Before the review ", T0 + 10)
            .unwrap();

        let versions = workspace.page_versions(page).unwrap();
        assert_eq!(versions[0].id, id);
        assert_eq!(versions[0].name.as_deref(), Some("Before the review"));
        assert_eq!(versions[0].taken_at, T0 + 10);
        let saved = workspace.page_version(page, id).unwrap().unwrap();
        assert_eq!(saved.blocks[1].text, "draft two");
    }

    #[test]
    fn restoring_puts_the_version_back_and_keeps_what_it_replaced() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "good", T0);
        let good = workspace
            .name_page_version_at(page, "Good", T0 + 1)
            .unwrap();
        write(&mut workspace, page, "bad", T0 + 2);

        workspace
            .restore_page_version_at(page, good, caret(page), T0 + 3)
            .unwrap();

        assert_eq!(body(&workspace, page), "good");
        let versions = workspace.page_versions(page).unwrap();
        let replaced = versions
            .iter()
            .find(|version| version.name.is_none())
            .unwrap();
        let replaced = workspace.page_version(page, replaced.id).unwrap().unwrap();
        assert_eq!(replaced.blocks[1].text, "bad", "nothing was lost");
    }

    #[test]
    fn restoring_can_be_undone() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "good", T0);
        let good = workspace
            .name_page_version_at(page, "Good", T0 + 1)
            .unwrap();
        write(&mut workspace, page, "bad", T0 + 2);
        workspace
            .restore_page_version_at(page, good, caret(page), T0 + 3)
            .unwrap();

        workspace.undo(caret(page));

        assert_eq!(body(&workspace, page), "bad");
    }

    #[test]
    fn restoring_what_the_page_already_holds_changes_nothing() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "same", T0);
        let id = workspace
            .name_page_version_at(page, "Same", T0 + 1)
            .unwrap();
        let before = workspace.page_versions(page).unwrap();

        workspace
            .restore_page_version_at(page, id, caret(page), T0 + 2)
            .unwrap();

        assert_eq!(workspace.page_versions(page).unwrap(), before);
    }

    #[test]
    fn restoring_keeps_a_page_in_the_bin_in_the_bin() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "good", T0);
        let good = workspace
            .name_page_version_at(page, "Good", T0 + 1)
            .unwrap();
        write(&mut workspace, page, "bad", T0 + 2);
        workspace.move_to_trash(page);

        workspace
            .restore_page_version_at(page, good, caret(page), T0 + 3)
            .unwrap();

        assert_eq!(body(&workspace, page), "good");
        assert!(workspace.info(page).unwrap().trashed_at.is_some());
    }

    #[test]
    fn restoring_keeps_the_sub_pages_that_exist_now_and_drops_the_ones_that_are_gone() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        let old_child = workspace.create_sub_page(page, 1, "Old child").unwrap();
        let before = workspace
            .name_page_version_at(page, "Before", T0 + 1)
            .unwrap();
        workspace.delete_page(old_child);
        let last_block = workspace.page(page).unwrap().blocks.len() - 1;
        let new_child = workspace
            .create_sub_page(page, last_block, "New child")
            .unwrap();
        workspace.save_changes_at(T0 + 2).unwrap();

        workspace
            .restore_page_version_at(page, before, caret(page), T0 + 3)
            .unwrap();

        let children = workspace.info(page).unwrap().children.clone();
        assert_eq!(
            children,
            vec![new_child],
            "the deleted one is not linked, the new one is"
        );
    }

    #[test]
    fn deleting_a_page_for_good_deletes_its_versions() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "text", T0);
        workspace
            .name_page_version_at(page, "Named", T0 + 1)
            .unwrap();
        workspace.delete_page(page);
        workspace.save_changes_at(T0 + 2).unwrap();
        assert_eq!(workspace.page_versions(page).unwrap(), vec![]);
    }

    #[test]
    fn a_whiteboard_has_no_history_yet() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Board");
        assert_eq!(
            workspace.name_page_version_at(board, "Nope", T0),
            Err(HistoryError::NotAPage)
        );
    }

    #[test]
    fn a_read_only_workspace_refuses_the_history_operations() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        let workspace = workspace.into_read_only().unwrap();
        let mut workspace = workspace;
        assert_eq!(
            workspace.name_page_version_at(page, "Nope", T0),
            Err(HistoryError::ReadOnly)
        );
    }

    #[test]
    fn restoring_a_version_that_is_gone_says_so() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        assert_eq!(
            workspace.restore_page_version_at(page, VersionId(99), caret(page), T0),
            Err(HistoryError::NoSuchVersion)
        );
    }

    #[test]
    fn an_agents_work_is_credited_to_the_agent() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        let agent = Actor::Agent {
            name: "Helper".to_string(),
        };
        workspace.start_undo_step_as(agent.clone(), caret(page), EditKind::Other);
        workspace.edit_page(page, |page| page.blocks[1].text = "by agent".to_string());
        workspace.save_changes_at(T0).unwrap();
        write(
            &mut workspace,
            page,
            "by user",
            T0 + IDLE_BEFORE_NEW_SESSION,
        );

        let versions = workspace.page_versions(page).unwrap();
        assert_eq!(versions[0].actor, agent);
    }
}
