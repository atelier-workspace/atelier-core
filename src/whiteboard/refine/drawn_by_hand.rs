//! Strokes traced from drawings made on the iPad that were not recognised:
//! each stays here so it keeps being recognised.

use super::{StrokeKind, classify_stroke, refine_stroke};
use crate::whiteboard::CanvasPoint;

/// A stroke through `corners`, a point about every 4 units.
fn traced(corners: &[(f32, f32)]) -> Vec<CanvasPoint> {
    let mut points = vec![CanvasPoint::new(corners[0].0, corners[0].1)];
    for pair in corners.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let steps = ((to.0 - from.0).hypot(to.1 - from.1) / 4.0).ceil().max(1.0) as usize;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            points.push(CanvasPoint::new(
                from.0 + (to.0 - from.0) * t,
                from.1 + (to.1 - from.1) * t,
            ));
        }
    }
    points
}

#[test]
fn a_tall_wave_of_five_bumps_is_a_wave() {
    let points = traced(&[
        (68., 626.),
        (60., 610.),
        (60., 520.),
        (65., 470.),
        (75., 430.),
        (92., 405.),
        (115., 388.),
        (135., 405.),
        (150., 440.),
        (165., 495.),
        (183., 560.),
        (198., 630.),
        (210., 653.),
        (228., 655.),
        (240., 640.),
        (265., 575.),
        (295., 485.),
        (320., 440.),
        (345., 405.),
        (360., 400.),
        (372., 415.),
        (380., 465.),
        (392., 555.),
        (405., 615.),
        (418., 637.),
        (433., 637.),
        (452., 615.),
        (475., 560.),
        (510., 490.),
        (530., 465.),
        (545., 458.),
        (550., 458.),
    ]);
    assert_eq!(classify_stroke(&points), StrokeKind::Wave);
}

#[test]
fn a_long_uneven_wave_is_a_wave() {
    let points = traced(&[
        (92., 1078.),
        (92., 1045.),
        (100., 1000.),
        (120., 945.),
        (160., 905.),
        (205., 888.),
        (230., 900.),
        (250., 935.),
        (270., 1005.),
        (290., 1115.),
        (302., 1135.),
        (320., 1110.),
        (350., 985.),
        (385., 915.),
        (425., 875.),
        (475., 856.),
        (505., 870.),
        (535., 920.),
        (575., 1035.),
        (605., 1092.),
        (630., 1100.),
        (655., 1085.),
        (680., 1040.),
        (710., 955.),
        (745., 885.),
        (790., 847.),
        (820., 848.),
        (845., 880.),
        (880., 990.),
        (915., 1085.),
        (945., 1110.),
        (975., 1098.),
        (1015., 1040.),
        (1065., 955.),
        (1100., 905.),
        (1135., 883.),
        (1158., 898.),
    ]);
    assert_eq!(classify_stroke(&points), StrokeKind::Wave);
}

/// The shaft stops at the base of the triangle, which is drawn ahead of it.
fn assert_filled_arrow(head: &[(f32, f32)]) {
    let mut corners = vec![
        (65., 87.),
        (110., 91.),
        (170., 97.),
        (220., 96.),
        (270., 90.),
    ];
    corners.extend_from_slice(head);
    let refined = refine_stroke(&traced(&corners)).expect("refined");
    assert_eq!(refined.kind, StrokeKind::Arrow);
    let head = refined.head.expect("a head");
    assert!(head.filled);
    assert!(head.tip.x > 305.0, "{head:?}");
}

#[test]
fn a_triangle_drawn_ahead_of_the_shaft_from_its_base_is_a_filled_head() {
    assert_filled_arrow(&[
        (287., 37.),
        (320., 115.),
        (290., 133.),
        (252., 146.),
        (266., 134.),
        (270., 92.),
    ]);
}

#[test]
fn a_triangle_started_below_the_shaft_is_a_filled_head() {
    assert_filled_arrow(&[
        (266., 134.),
        (287., 37.),
        (320., 115.),
        (290., 133.),
        (252., 146.),
    ]);
}

/// A ">" drawn ahead of the shaft, with no line across its back: an open
/// head, not a triangle.
#[test]
fn a_chevron_drawn_ahead_of_the_shaft_is_an_open_head() {
    let shaft = [(0., 0.), (150., 4.), (270., 0.)];
    let chevrons: [&[(f32, f32)]; 4] = [
        &[(270., -40.), (335., 0.), (270., 40.)],
        &[(270., 40.), (335., 0.), (270., -40.)],
        // Longer than wide.
        &[(265., -28.), (345., 2.), (265., 30.)],
        &[(255., -45.), (320., -2.), (258., 42.)],
    ];
    for chevron in chevrons {
        let mut corners = shaft.to_vec();
        corners.extend_from_slice(chevron);
        let refined = refine_stroke(&traced(&corners)).expect("refined");
        assert_eq!(refined.kind, StrokeKind::Arrow, "{chevron:?}");
        let head = refined.head.expect("a head");
        assert!(!head.filled, "{chevron:?}");
        assert!(head.tip.x > 310.0, "{head:?}");
    }
}

/// The same open arrow, traced in whatever order the hand likes: what
/// counts is what it looks like.
#[test]
fn an_arrow_is_recognised_however_it_is_traced() {
    let tail = (0., 0.);
    let tip = (300., 0.);
    let up = (255., -38.);
    let down = (258., 36.);
    let orders: [(&str, &[(f32, f32)]); 6] = [
        ("shaft, up, tip, down", &[tail, tip, up, tip, down]),
        (
            "shaft, up, back through the tip",
            &[tail, tip, up, tip, down, tip],
        ),
        ("head first", &[up, tip, down, tip, tail]),
        (
            "from the head's end to the tail",
            &[up, tip, down, (290., 8.), tip, tail],
        ),
        ("chevron from its top", &[tail, (288., 0.), up, tip, down]),
        (
            "chevron then back",
            &[tail, (270., 0.), down, tip, up, (262., -30.)],
        ),
    ];
    for (name, corners) in orders {
        let refined = refine_stroke(&traced(corners)).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(refined.kind, StrokeKind::Arrow, "{name}");
        let head = refined.head.expect("a head");
        assert!(!head.filled, "{name}");
        assert!(head.tip.x > 285.0, "{name}: {head:?}");
    }
}

/// Small arrows as they are drawn in a hurry: short shafts, long or rounded
/// branches, one longer than the other. Each at three sizes, since a board
/// unit depends on the zoom they were drawn at.
#[test]
fn quick_small_arrows_are_arrows_at_any_size() {
    let arrows: [(&str, &[(f32, f32)]); 11] = [
        (
            "long lower branch",
            &[
                (594., 352.),
                (655., 350.),
                (640., 338.),
                (630., 332.),
                (655., 350.),
                (613., 384.),
            ],
        ),
        (
            "dipping",
            &[
                (737., 189.),
                (760., 190.),
                (812., 198.),
                (800., 182.),
                (786., 170.),
                (812., 198.),
                (786., 219.),
            ],
        ),
        (
            "plain",
            &[
                (893., 190.),
                (990., 185.),
                (961., 163.),
                (990., 185.),
                (951., 217.),
            ],
        ),
        (
            "short head",
            &[
                (561., 280.),
                (642., 271.),
                (605., 252.),
                (642., 271.),
                (612., 286.),
            ],
        ),
        (
            "rounded",
            &[
                (798., 295.),
                (888., 297.),
                (862., 275.),
                (845., 263.),
                (888., 297.),
                (875., 312.),
                (858., 320.),
            ],
        ),
        (
            "flat and long",
            &[
                (325., 410.),
                (455., 405.),
                (430., 391.),
                (398., 387.),
                (455., 405.),
                (435., 419.),
                (410., 423.),
            ],
        ),
        (
            "looped",
            &[
                (0., 466.),
                (100., 466.),
                (88., 453.),
                (56., 449.),
                (100., 466.),
                (85., 483.),
                (57., 490.),
            ],
        ),
        (
            "even",
            &[
                (127., 575.),
                (233., 574.),
                (178., 551.),
                (233., 574.),
                (188., 590.),
            ],
        ),
        (
            "narrow hook",
            &[
                (590., 560.),
                (640., 557.),
                (682., 562.),
                (662., 552.),
                (640., 549.),
                (680., 552.),
                (693., 562.),
                (680., 575.),
                (655., 580.),
            ],
        ),
        (
            "small chevron",
            &[
                (835., 416.),
                (933., 413.),
                (887., 399.),
                (933., 413.),
                (894., 431.),
            ],
        ),
        (
            "large",
            &[
                (150., 920.),
                (200., 918.),
                (312., 908.),
                (248., 878.),
                (312., 908.),
                (248., 953.),
            ],
        ),
    ];
    let mut missed = Vec::new();
    for (name, corners) in arrows {
        for scale in [1.0, 0.6, 0.35] {
            let scaled: Vec<(f32, f32)> = corners
                .iter()
                .map(|(x, y)| (x * scale, y * scale))
                .collect();
            let points = traced(&scaled);
            // Every one of them points to the right.
            let right = scaled.iter().map(|point| point.0).fold(0.0, f32::max);
            let open = refine_stroke(&points).is_some_and(|refined| {
                refined
                    .head
                    .is_some_and(|head| !head.filled && head.tip.x > right - 20.0 * scale)
            });
            if !open || crate::whiteboard::recognise_shape(&points).is_some() {
                missed.push(format!("{name} x{scale}"));
            }
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
}
