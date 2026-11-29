//! Benchmarks of the omnisearch (ADR 0027): searching a workspace of
//! thousands of saved pages, and the cost the index adds to a save.
//!
//! Run with `cargo bench --bench search`. The budget: a search answers
//! while the user types, well under a frame (16 ms), and saving one page
//! stays a matter of milliseconds.

use std::hint::black_box;

use atelier_core::{Block, BlockKind, DocumentId, SearchFilter, SqlitePageStore, Workspace};
use criterion::{Criterion, criterion_group, criterion_main};

/// Pages in the benchmark workspace.
const PAGE_COUNT: usize = 5_000;

/// Paragraphs in each page.
const PARAGRAPHS_PER_PAGE: usize = 20;

/// Words the pages are written with: page `n` uses them in its own order,
/// plus a word of its own (`pageN`).
const VOCABULARY: [&str; 16] = [
    "garden", "kyoto", "budget", "meeting", "ryokan", "notes", "travel", "recipe", "invoice",
    "temple", "project", "weekly", "review", "coffee", "library", "station",
];

/// A paragraph of page `page`, number `paragraph`: a dozen words.
fn paragraph_text(page: usize, paragraph: usize) -> String {
    let mut words: Vec<String> = (0..12)
        .map(|index| {
            VOCABULARY[(page * 7 + paragraph * 3 + index * 5) % VOCABULARY.len()].to_string()
        })
        .collect();
    words.push(format!("page{page}"));
    words.join(" ")
}

/// A workspace of [`PAGE_COUNT`] saved pages, in a database file in
/// `folder`, and the id of its first page.
fn saved_workspace(folder: &std::path::Path) -> (Workspace, DocumentId) {
    let store = SqlitePageStore::open(&folder.join("workspace.db")).unwrap();
    let mut workspace = Workspace::open(store).unwrap();
    let mut first = None;
    for page in 0..PAGE_COUNT {
        let id = workspace.create_page(format!(
            "Page {page} {}",
            VOCABULARY[page % VOCABULARY.len()]
        ));
        first.get_or_insert(id);
        workspace.edit_page(id, |content| {
            content
                .blocks
                .extend((0..PARAGRAPHS_PER_PAGE).map(|paragraph| {
                    Block::new(BlockKind::Paragraph, paragraph_text(page, paragraph))
                }));
        });
        if page % 500 == 499 {
            workspace.save_changes().unwrap();
        }
    }
    workspace.save_changes().unwrap();
    (workspace, first.unwrap())
}

fn search_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().unwrap();
    let (mut workspace, first_page) = saved_workspace(folder.path());

    criterion.bench_function("search: a word in every page", |bencher| {
        bencher.iter(|| {
            workspace
                .search(black_box("kyoto"), SearchFilter::Everything, 12)
                .unwrap()
        })
    });
    criterion.bench_function("search: two words", |bencher| {
        bencher.iter(|| {
            workspace
                .search(black_box("ryo gard"), SearchFilter::Everything, 12)
                .unwrap()
        })
    });
    criterion.bench_function("search: a word of one page", |bencher| {
        bencher.iter(|| {
            workspace
                .search(black_box("page4321"), SearchFilter::Everything, 12)
                .unwrap()
        })
    });
    criterion.bench_function("search: titles only", |bencher| {
        bencher.iter(|| {
            workspace
                .search(black_box("page 4"), SearchFilter::Titles, 12)
                .unwrap()
        })
    });
    criterion.bench_function("save: one edited page, re-indexed", |bencher| {
        let mut count = 0_u64;
        bencher.iter(|| {
            count += 1;
            workspace.edit_page(first_page, |page| {
                page.blocks[1].text = format!("edited {count}");
            });
            workspace.save_changes().unwrap();
        })
    });
}

criterion_group!(benches, search_benchmarks);
criterion_main!(benches);
