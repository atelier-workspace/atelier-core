//! Benchmarks of the page history (ADR 0079): what archiving the old
//! content adds to saving a page.
//!
//! Run with `cargo bench --bench history`. The budget: a save of an
//! ordinary page stays a matter of milliseconds (a save while typing takes
//! 0.4 to 3 ms, see `architecture/performance.md`), and the save that
//! starts a new editing session, which copies the old content once, stays
//! well under a frame (16 ms) even for a page of 10,000 blocks.

use atelier_core::{Block, BlockKind, DocumentId, SqlitePageStore, Workspace};
use criterion::{Criterion, criterion_group, criterion_main};

/// Seconds since 1970 the benchmarks start at.
const START: u64 = 1_900_000_000;
/// More than the idle time after which a save archives the old content.
const SESSION_GAP: u64 = 1_000;

/// A workspace in a database file, with one page of `block_count`
/// paragraphs, saved.
fn workspace_with_page(folder: &std::path::Path, block_count: usize) -> (Workspace, DocumentId) {
    let store = SqlitePageStore::open(&folder.join("workspace.db")).unwrap();
    let mut workspace = Workspace::open(store).unwrap();
    let page = workspace.create_page("Big page");
    workspace.edit_page(page, |page| {
        for number in 0..block_count {
            page.blocks.push(Block::new(
                BlockKind::Paragraph,
                format!("Paragraph {number}: some words to fill about a line of text."),
            ));
        }
    });
    workspace.save_changes_at(START).unwrap();
    (workspace, page)
}

fn benchmark_saves(criterion: &mut Criterion) {
    for block_count in [50, 10_000] {
        let folder = tempfile::tempdir().unwrap();
        let (mut workspace, page) = workspace_with_page(folder.path(), block_count);
        let mut clock = START;
        let mut counter = 0u64;

        // A save inside an editing session: nothing is archived.
        criterion.bench_function(
            &format!("save a page of {block_count} blocks, in a session"),
            |bencher| {
                bencher.iter(|| {
                    counter += 1;
                    clock += 1;
                    workspace.edit_page(page, |page| page.blocks[1].text = counter.to_string());
                    workspace.save_changes_at(clock).unwrap();
                });
            },
        );

        // A save that starts a session: the old content is archived.
        criterion.bench_function(
            &format!("save a page of {block_count} blocks, archiving the old content"),
            |bencher| {
                bencher.iter(|| {
                    counter += 1;
                    clock += SESSION_GAP;
                    workspace.edit_page(page, |page| page.blocks[1].text = counter.to_string());
                    workspace.save_changes_at(clock).unwrap();
                });
            },
        );
    }
}

criterion_group!(benches, benchmark_saves);
criterion_main!(benches);
