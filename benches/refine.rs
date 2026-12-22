//! Benchmarks of stroke refinement (ADR 0094): what a hold, or a lift with
//! auto-refine, adds.
//!
//! Run with `cargo bench --bench refine`. The budget: classifying and
//! refining a stroke takes under 3 ms, and redrawing a held wave under
//! 1 ms per move of the pen. The strokes here have 2,000 points, more
//! than a long stroke from the Pencil.

use std::f32::consts::PI;
use std::hint::black_box;

use atelier_core::{CanvasPoint, refine_stroke, wave_path};
use criterion::{Criterion, criterion_group, criterion_main};

/// How many points each stroke has.
const POINTS: usize = 2_000;

/// A stroke along `shape(t)`, t from 0 to 1.
fn drawn(shape: impl Fn(f32) -> (f32, f32)) -> Vec<CanvasPoint> {
    (0..POINTS)
        .map(|index| {
            let (x, y) = shape(index as f32 / (POINTS - 1) as f32);
            CanvasPoint::new(x, y)
        })
        .collect()
}

/// A shaft then an open "V" head.
fn arrow() -> Vec<CanvasPoint> {
    let corners = [
        (0.0, 0.0),
        (600.0, 0.0),
        (550.0, -35.0),
        (600.0, 0.0),
        (550.0, 35.0),
    ];
    drawn(|t| {
        let at = (t * 4.0).min(3.999);
        let (from, to) = (corners[at as usize], corners[at as usize + 1]);
        let share = at.fract();
        (
            from.0 + (to.0 - from.0) * share,
            from.1 + (to.1 - from.1) * share,
        )
    })
}

fn benchmark_refinement(criterion: &mut Criterion) {
    let strokes = [
        ("line", drawn(|t| (800.0 * t, 30.0 * t * (1.0 - t)))),
        ("wave", drawn(|t| (800.0 * t, 30.0 * (10.0 * PI * t).sin()))),
        ("arrow", arrow()),
        ("scribble", drawn(|t| (200.0 * t, 60.0 * (t * 37.0).sin()))),
    ];
    for (name, stroke) in strokes {
        criterion.bench_function(&format!("refine: {name}"), |bencher| {
            bencher.iter(|| refine_stroke(black_box(&stroke)));
        });
    }
    criterion.bench_function("redraw a held wave", |bencher| {
        let (start, end) = (CanvasPoint::new(0.0, 0.0), CanvasPoint::new(800.0, 0.0));
        bencher.iter(|| wave_path(black_box(start), black_box(end), 10, 40.0));
    });
}

criterion_group!(benches, benchmark_refinement);
criterion_main!(benches);
