//! Benchmarks of copying database rows (ADR 0053): copying 1 000 rows
//! inside their database, and pasting them into another database whose
//! properties they must be matched to (a conversion, options to create).
//!
//! Run with `cargo bench --bench row_copies`. The budget: pasting a thousand
//! rows stays well under a second, so the app can do it in one go (above
//! `MANY_ROWS_TO_COPY` it asks first anyway).

use atelier_core::{DocumentId, NumberFormat, OptionColor, PropertyType, PropertyValue, Workspace};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

/// Rows copied.
const ROW_COUNT: usize = 1_000;

/// Genres a row can have: each is an option the target must create.
const GENRES: [&str; 5] = ["Sci-fi", "Crime", "Romance", "History", "Poetry"];

/// "Books", with [`ROW_COUNT`] rows holding an author, a page count and a
/// genre, and "Films", empty, whose properties match them by name only
/// ("author" in lower case, "Pages" as text, "Genre" without options).
fn books_and_films() -> (Workspace, Vec<DocumentId>, DocumentId, DocumentId) {
    let mut workspace = Workspace::new();
    let books = workspace.create_database("Books");
    let author = workspace
        .add_property(books, "Author", PropertyType::Text)
        .unwrap();
    let pages = workspace
        .add_property(
            books,
            "Pages",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
        .unwrap();
    let genre = workspace
        .add_property(books, "Genre", PropertyType::Select { options: vec![] })
        .unwrap();
    let genre_options: Vec<_> = GENRES
        .iter()
        .map(|name| {
            workspace
                .add_option(books, genre, *name, OptionColor::Blue)
                .unwrap()
        })
        .collect();
    let rows: Vec<DocumentId> = (0..ROW_COUNT)
        .map(|number| {
            let row = workspace
                .add_database_row(books, format!("Book {number}"))
                .unwrap();
            workspace
                .set_property_value(row, author, PropertyValue::Text(format!("Author {number}")))
                .unwrap();
            workspace
                .set_property_value(row, pages, PropertyValue::Number(number as f64))
                .unwrap();
            workspace
                .set_property_value(
                    row,
                    genre,
                    PropertyValue::Select(genre_options[number % GENRES.len()]),
                )
                .unwrap();
            row
        })
        .collect();
    let films = workspace.create_database("Films");
    workspace
        .add_property(films, "author", PropertyType::Text)
        .unwrap();
    workspace
        .add_property(films, "Pages", PropertyType::Text)
        .unwrap();
    workspace
        .add_property(films, "Genre", PropertyType::Select { options: vec![] })
        .unwrap();
    (workspace, rows, books, films)
}

fn row_copy_benchmarks(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("row copies");
    group.sample_size(10);

    group.bench_function("copy 1000 rows in their database", |bencher| {
        bencher.iter_batched(
            books_and_films,
            |(mut workspace, rows, _, _)| {
                let after = *rows.last().unwrap();
                workspace.copy_rows(&rows, after).unwrap();
                workspace
            },
            BatchSize::PerIteration,
        );
    });

    group.bench_function("paste 1000 rows into another database", |bencher| {
        bencher.iter_batched(
            books_and_films,
            |(mut workspace, rows, _, films)| {
                workspace.copy_rows_into(&rows, films, None).unwrap();
                workspace
            },
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(benches, row_copy_benchmarks);
criterion_main!(benches);
