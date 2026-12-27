//! Unit tests for annotation degenerate geometry, non-finite bounds/hit-testing, HiDPI
//! physical coordinate mapping, and irreversible pixelate/blur redaction kernels.

use super::super::redaction::map_rect_to_physical;
use super::super::{
    AnnotationDocument, AnnotationItem, AnnotationShape, Point, RedactionMode, Rgba,
    apply_blur_region, apply_pixelate_region, build_redacted_base_surface,
    render_annotated_surface,
};
use super::{make_checkerboard_surface, make_rect_shape, read_blue};
use crate::niri_snap::RectF;

#[test]
fn degenerate_geometry_and_non_finite_widths_in_bounds_and_hit_test() {
    let red = Rgba::rgb(239, 68, 68);

    // Coincident arrow endpoints hit-test as a point at `start` (zero-length segment fallback).
    let zero_arrow = AnnotationItem {
        id: 1,
        shape: AnnotationShape::Arrow {
            start: Point::new(50.0, 50.0),
            end: Point::new(50.0, 50.0),
            color: red,
            stroke_width: 4.0,
        },
    };
    assert_eq!(zero_arrow.bounds(), RectF::new(40.0, 40.0, 20.0, 20.0));
    assert!(zero_arrow.hit_test(Point::new(50.0, 50.0), 6.0));
    assert!(zero_arrow.hit_test(Point::new(58.0, 50.0), 6.0));
    assert!(!zero_arrow.hit_test(Point::new(58.2, 50.0), 6.0));

    // Negative and NaN tolerances clamp to 6.0; NaN stroke_width keeps bounds finite and never hits.
    let nan_arrow = AnnotationItem {
        id: 2,
        shape: AnnotationShape::Arrow {
            start: Point::new(10.0, 10.0),
            end: Point::new(40.0, 10.0),
            color: red,
            stroke_width: f64::NAN,
        },
    };
    assert_eq!(nan_arrow.bounds(), RectF::new(2.0, 2.0, 46.0, 16.0));
    assert!(!nan_arrow.hit_test(Point::new(25.0, 10.0), f64::NAN));
    assert!(!nan_arrow.hit_test(Point::new(25.0, 10.0), -12.0));

    // Infinite stroke_width propagates infinity cleanly without panicking.
    let inf_arrow = AnnotationItem {
        id: 3,
        shape: AnnotationShape::Arrow {
            start: Point::new(10.0, 10.0),
            end: Point::new(20.0, 10.0),
            color: red,
            stroke_width: f64::INFINITY,
        },
    };
    assert!(inf_arrow.bounds().width.is_infinite());
    assert!(inf_arrow.hit_test(Point::new(15.0, 10.0), 0.0));

    // Empty and single-point polylines (Pen / Highlighter).
    let mut empty_pen = AnnotationItem {
        id: 4,
        shape: AnnotationShape::Pen {
            points: Vec::new(),
            color: red,
            stroke_width: f64::NAN,
        },
    };
    assert_eq!(empty_pen.bounds(), RectF::default());
    assert!(!empty_pen.hit_test(Point::new(0.0, 0.0), 10.0));
    empty_pen.translate(15.0, 25.0);

    let single_hi = AnnotationItem {
        id: 5,
        shape: AnnotationShape::Highlighter {
            points: vec![Point::new(30.0, 40.0)],
            color: red,
            stroke_width: -5.0,
        },
    };
    assert_eq!(single_hi.bounds(), RectF::new(24.0, 34.0, 12.0, 12.0));
    assert!(single_hi.hit_test(Point::new(33.0, 40.0), f64::NAN));
    assert!(!single_hi.hit_test(Point::new(40.0, 40.0), 6.0));

    // Zero-size and negative-size rectangles.
    let zero_rect_hollow = AnnotationItem {
        id: 6,
        shape: make_rect_shape(RectF::new(20.0, 20.0, 0.0, 0.0), false),
    };
    assert!(zero_rect_hollow.hit_test(Point::new(20.0, 20.0), 6.0));
    assert!(!zero_rect_hollow.hit_test(Point::new(27.0, 20.0), 6.0));

    let neg_rect_filled = AnnotationItem {
        id: 7,
        shape: make_rect_shape(RectF::new(50.0, 50.0, -20.0, -20.0), true),
    };
    assert!(!neg_rect_filled.hit_test(Point::new(40.0, 40.0), 6.0));

    // Zero-size ellipse clamps semi-axes to 1.0 (no division by zero or NaN).
    let zero_ellipse = AnnotationItem {
        id: 8,
        shape: AnnotationShape::Ellipse {
            rect: RectF::new(10.0, 10.0, 0.0, 0.0),
            color: red,
            stroke_width: 2.0,
            filled: true,
        },
    };
    assert!(zero_ellipse.hit_test(Point::new(11.0, 11.0), 6.0));
    assert!(!zero_ellipse.hit_test(Point::new(20.0, 20.0), 6.0));

    // Empty text still keeps a non-zero clickable bounding box.
    let empty_text = AnnotationItem {
        id: 9,
        shape: AnnotationShape::Text {
            anchor: Point::new(10.0, 10.0),
            text: String::new(),
            font_size: 16.0,
            color: red,
            background_pill: false,
        },
    };
    assert!(empty_text.bounds().width > 0.0);
    assert!(empty_text.hit_test(Point::new(10.0, 10.0), 6.0));

    // Non-finite Pen width yields finite padded bounds (NaN.max(6.0) == 6.0).
    let nan_pen = AnnotationItem {
        id: 10,
        shape: AnnotationShape::Pen {
            points: vec![Point::new(5.0, 5.0), Point::new(15.0, 15.0)],
            color: red,
            stroke_width: f64::NAN,
        },
    };
    assert_eq!(nan_pen.bounds(), RectF::new(-1.0, -1.0, 22.0, 22.0));
    assert!(!nan_pen.hit_test(Point::new(10.0, 10.0), 6.0));
}

#[test]
fn map_rect_to_physical_handles_invalid_offscreen_and_hidpi_bounds() {
    // Non-positive surface or logical dimensions return None.
    assert_eq!(
        map_rect_to_physical(RectF::new(0.0, 0.0, 10.0, 10.0), 0.0, 100.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(0.0, 0.0, 10.0, 10.0), 100.0, -5.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(0.0, 0.0, 10.0, 10.0), 100.0, 100.0, 0, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(0.0, 0.0, 10.0, 10.0), 100.0, 100.0, 100, -1),
        None
    );

    // Zero-width, negative-width, offscreen, and NaN rects return None.
    assert_eq!(
        map_rect_to_physical(RectF::new(10.0, 10.0, 0.0, 20.0), 100.0, 100.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(10.0, 10.0, -5.0, 20.0), 100.0, 100.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(-50.0, -50.0, 40.0, 40.0), 100.0, 100.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(120.0, 10.0, 20.0, 20.0), 100.0, 100.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(f64::NAN, 10.0, 20.0, 20.0), 100.0, 100.0, 100, 100),
        None
    );

    // Partial negative overlap clips cleanly to physical bounds.
    assert_eq!(
        map_rect_to_physical(RectF::new(-10.0, 10.0, 25.0, 20.0), 100.0, 100.0, 100, 100),
        Some((0, 10, 15, 20, 1.0))
    );

    // HiDPI 2x scaling maps logical rect directly to doubled physical coordinates.
    assert_eq!(
        map_rect_to_physical(RectF::new(10.0, 20.0, 30.0, 40.0), 100.0, 100.0, 200, 200),
        Some((20, 40, 60, 80, 2.0))
    );
}

#[test]
fn pixelate_and_blur_redactions_irreversibly_collapse_checkerboard_detail() {
    let base = make_checkerboard_surface(160, 120);
    let mut doc = AnnotationDocument::new();
    doc.push(AnnotationShape::Redaction {
        rect: RectF::new(16.0, 16.0, 48.0, 48.0),
        mode: RedactionMode::Pixelate { block_size: 16 },
    });
    doc.push(AnnotationShape::Redaction {
        rect: RectF::new(80.0, 16.0, 48.0, 48.0),
        mode: RedactionMode::Blur { radius: 6 },
    });
    doc.push(AnnotationShape::Arrow {
        start: Point::new(10.0, 90.0),
        end: Point::new(140.0, 90.0),
        color: Rgba::rgb(239, 68, 68),
        stroke_width: 4.0,
    });
    doc.push(AnnotationShape::Text {
        anchor: Point::new(20.0, 96.0),
        text: "Test 标注".into(),
        font_size: 16.0,
        color: Rgba::rgb(255, 255, 255),
        background_pill: true,
    });

    let mut rendered = render_annotated_surface(&base, &doc, 160.0, 120.0).unwrap();

    // Inside the pixelated 16x16 block (16..32, 16..32), alternating 20/240 pixels collapse to ~130!
    let p_a = read_blue(&mut rendered, 20, 20);
    let p_b = read_blue(&mut rendered, 21, 20);
    assert_eq!(
        p_a, p_b,
        "adjacent pixels inside mosaic block must be identical"
    );
    assert!((i16::from(p_a) - 130).abs() <= 2);

    // Inside the blurred region (80..128, 16..64), checkerboard contrast collapses near 130!
    let blur_px = read_blue(&mut rendered, 104, 40);
    assert!((i16::from(blur_px) - 130).abs() <= 10);

    // Outside redacted/drawn region (e.g. top-left corner), raw 240/20 checkerboard remains intact.
    assert_eq!(read_blue(&mut rendered, 0, 0), 240);
    assert_eq!(read_blue(&mut rendered, 1, 0), 20);
}

#[test]
fn redaction_kernels_handle_empty_oob_clamped_params_and_edge_clipping() {
    let mut pix_surf = make_checkerboard_surface(32, 32);
    // Out-of-bounds origins and zero extents are safe no-ops.
    apply_pixelate_region(&mut pix_surf, 32, 0, 8, 8, 4).unwrap();
    apply_pixelate_region(&mut pix_surf, 0, 32, 8, 8, 4).unwrap();
    apply_pixelate_region(&mut pix_surf, 4, 4, 0, 8, 4).unwrap();
    apply_pixelate_region(&mut pix_surf, 4, 4, 8, 0, 4).unwrap();
    assert_eq!(read_blue(&mut pix_surf, 0, 0), 240);
    assert_eq!(read_blue(&mut pix_surf, 1, 0), 20);

    // block_size=0 clamps to 2, and region overflowing right/bottom edge clips cleanly.
    apply_pixelate_region(&mut pix_surf, 28, 28, 16, 16, 0).unwrap();
    let corner_a = read_blue(&mut pix_surf, 30, 30);
    let corner_b = read_blue(&mut pix_surf, 31, 31);
    assert_eq!(corner_a, corner_b);
    assert!((i16::from(corner_a) - 130).abs() <= 2);
    // Outside clipped region stays untouched.
    assert_eq!(read_blue(&mut pix_surf, 27, 28), 20);

    // Blur kernel: OOB & zero extents are no-ops; 1x1 region preserves exact pixel.
    let mut blur_surf = make_checkerboard_surface(32, 32);
    apply_blur_region(&mut blur_surf, 32, 0, 8, 8, 4).unwrap();
    apply_blur_region(&mut blur_surf, 0, 32, 8, 8, 4).unwrap();
    apply_blur_region(&mut blur_surf, 4, 4, 0, 8, 4).unwrap();
    apply_blur_region(&mut blur_surf, 4, 4, 8, 0, 4).unwrap();
    apply_blur_region(&mut blur_surf, 0, 0, 1, 1, 999).unwrap();
    assert_eq!(read_blue(&mut blur_surf, 0, 0), 240);
    assert_eq!(read_blue(&mut blur_surf, 1, 0), 20);

    // radius=0 clamps to 1 and clips overflow cleanly at surface boundary.
    apply_blur_region(&mut blur_surf, 20, 20, 24, 24, 0).unwrap();
    let blurred_edge = read_blue(&mut blur_surf, 26, 26);
    assert!((i16::from(blurred_edge) - 130).abs() <= 20);
    assert_eq!(read_blue(&mut blur_surf, 19, 20), 20);
}

#[test]
fn build_redacted_base_surface_preserves_source_handles_draft_and_hidpi_scale() {
    let mut base = make_checkerboard_surface(160, 160);
    let draft = Some((
        RectF::new(10.0, 10.0, 20.0, 20.0),
        RedactionMode::Pixelate { block_size: 1 },
    ));
    let items = vec![AnnotationItem {
        id: 1,
        shape: AnnotationShape::Redaction {
            rect: RectF::new(50.0, 50.0, 16.0, 16.0),
            mode: RedactionMode::Blur { radius: 0 },
        },
    }];

    // Logical 80x80 mapped onto 160x160 physical surface (2x HiDPI).
    let mut out = build_redacted_base_surface(&base, &items, draft, 80.0, 80.0).unwrap();

    // Draft logical (10..30, 10..30) -> physical (20..60, 20..60) is pixelated.
    let d_a = read_blue(&mut out, 22, 22);
    let d_b = read_blue(&mut out, 25, 22);
    assert_eq!(d_a, d_b);
    assert!((i16::from(d_a) - 130).abs() <= 2);

    // Item logical (50..66, 50..66) -> physical (100..132, 100..132) is blurred.
    let b_px = read_blue(&mut out, 116, 116);
    assert!((i16::from(b_px) - 130).abs() <= 15);

    // Unredacted physical coordinates (including original logical 10,10 before 2x scale) stay raw.
    assert_eq!(read_blue(&mut out, 10, 10), 240);
    assert_eq!(read_blue(&mut out, 11, 10), 20);

    // Source surface is never mutated in place.
    assert_eq!(read_blue(&mut base, 22, 22), 240);
    assert_eq!(read_blue(&mut base, 23, 22), 20);
}

#[test]
fn redaction_box_hit_test_matches_interior_and_translate_moves_effect() {
    let mut doc = AnnotationDocument::new();
    doc.push(AnnotationShape::Redaction {
        rect: RectF::new(10.0, 10.0, 30.0, 30.0),
        mode: RedactionMode::Pixelate { block_size: 10 },
    });

    assert_eq!(doc.hit_test_topmost(Point::new(25.0, 25.0), 6.0), Some(0));
    assert_eq!(doc.hit_test_topmost(Point::new(10.0, 10.0), 6.0), Some(0));
    assert_eq!(doc.hit_test_topmost(Point::new(41.0, 25.0), 6.0), None);

    doc.select(Some(0));
    assert!(doc.translate_selected(40.0, 0.0));
    assert_eq!(doc.hit_test_topmost(Point::new(25.0, 25.0), 6.0), None);
    assert_eq!(doc.hit_test_topmost(Point::new(65.0, 25.0), 6.0), Some(0));

    let base = make_checkerboard_surface(100, 60);
    let mut rendered = render_annotated_surface(&base, &doc, 100.0, 60.0).unwrap();
    // Old position stays raw checkerboard; new position is redacted.
    assert_eq!(read_blue(&mut rendered, 20, 20), 240);
    assert_eq!(read_blue(&mut rendered, 21, 20), 20);
    assert_eq!(
        read_blue(&mut rendered, 55, 20),
        read_blue(&mut rendered, 56, 20)
    );
}

#[test]
fn redaction_kernels_guard_overflow_and_non_finite_rects() {
    assert_eq!(
        map_rect_to_physical(RectF::new(0.0, 0.0, 10.0, 10.0), f64::NAN, 100.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(0.0, 0.0, 10.0, 10.0), 100.0, f64::INFINITY, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(f64::NAN, 0.0, 10.0, 10.0), 100.0, 100.0, 100, 100),
        None
    );
    assert_eq!(
        map_rect_to_physical(RectF::new(0.0, 0.0, f64::INFINITY, 10.0), 100.0, 100.0, 100, 100),
        None
    );

    // Extreme width/height must saturate cleanly without usize overflow or zero-dim clamp panic.
    let mut pix = make_checkerboard_surface(8, 8);
    apply_pixelate_region(&mut pix, 2, 2, usize::MAX, usize::MAX, usize::MAX).unwrap();
    assert_eq!(read_blue(&mut pix, 0, 0), 240);
    assert_eq!(read_blue(&mut pix, 2, 2), read_blue(&mut pix, 7, 7));

    let mut blur = make_checkerboard_surface(8, 8);
    apply_blur_region(&mut blur, 4, 4, usize::MAX, usize::MAX, 4).unwrap();
    assert_eq!(read_blue(&mut blur, 0, 0), 240);
    assert_eq!(read_blue(&mut blur, 1, 0), 20);
}
