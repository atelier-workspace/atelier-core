//! Benchmarks of a whiteboard full of strokes (ADR 0068): opening it,
//! adding a stroke and saving it, and what the app asks on every click.
//!
//! Run with `cargo bench --bench strokes`. The budget: a board of 20,000
//! strokes opens in a few hundred milliseconds, and drawing on it costs
//! the same as on an empty one, well under a frame (8 ms).

use std::hint::black_box;

use atelier_core::{
    CanvasPoint, CanvasRect, CanvasSize, Caret, DocumentId, EditKind, ElementId, OptionColor,
    PageCaret, SqlitePageStore, Stroke, StrokePoint, StrokeTool, Workspace,
};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

/// Strokes on the board: many pages of handwriting.
const STROKE_COUNT: usize = 20_000;

/// Points in each stroke: half a second of a pen at 120 Hz.
const POINTS_PER_STROKE: usize = 60;

/// Stroke number `number`: a wave, in rows of 200 strokes.
fn stroke(number: usize) -> Stroke {
    let left = (number % 200) as f32 * 40.0;
    let top = (number / 200) as f32 * 40.0;
    Stroke {
        id: ElementId::new(),
        layer: 0,
        tool: StrokeTool::Pen,
        color: atelier_core::StrokeColor::Named(OptionColor::Default),
        width: 32,
        started_at: number as f64 * 0.6,
        transform: None,
        mask: None,
        random_seed: 0,
        engine: None,
        points: (0..POINTS_PER_STROKE)
            .map(|index| {
                let along = index as f32 / 2.0;
                let wave = (index as f32 / 5.0).sin() * 10.0;
                StrokePoint::new(CanvasPoint::new(left + along, top + wave), index as u32 * 8)
            })
            .collect(),
    }
}

fn strokes(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
    let board: DocumentId = workspace.create_whiteboard("Handwriting");
    workspace.edit_whiteboard(board, |board| {
        for number in 0..STROKE_COUNT {
            board.add_stroke(stroke(number));
        }
    });
    workspace.save_changes().unwrap();
    let size = std::fs::metadata(&path).unwrap().len();
    println!("{STROKE_COUNT} strokes: {} KB on disk", size / 1000);

    let mut group = criterion.benchmark_group("strokes");
    group.sample_size(20);
    group.bench_function("draw a stroke, as one undo step, and save it", |bencher| {
        let caret = PageCaret {
            page: board,
            caret: Caret::new(0, 0),
        };
        bencher.iter_batched(
            || stroke(0),
            |drawn| {
                workspace.start_undo_step(caret, EditKind::Other);
                workspace.edit_whiteboard(board, |board| board.add_stroke(drawn));
                workspace.save_changes().unwrap();
            },
            BatchSize::SmallInput,
        );
    });
    let whiteboard = workspace.whiteboard(board).unwrap().clone();
    group.bench_function("pick what is under a click", |bencher| {
        let place = CanvasPoint::new(3000.0, 1500.0);
        bencher.iter(|| black_box(whiteboard.element_at(place, 4.0)));
    });
    group.bench_function("select with a rectangle", |bencher| {
        let rect = CanvasRect::new(
            CanvasPoint::new(1000.0, 1000.0),
            CanvasSize::new(800.0, 600.0),
        );
        bencher.iter(|| black_box(whiteboard.elements_touching(rect)));
    });
    drop(workspace);
    group.bench_function("open the board", |bencher| {
        bencher.iter_batched(
            || Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap(),
            |mut workspace| black_box(workspace.open_whiteboard(board).is_some()),
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(benches, strokes);
criterion_main!(benches);
