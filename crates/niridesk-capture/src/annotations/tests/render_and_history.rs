//! Unit tests for annotation undo/redo history, callout numbering, selection move, and
//! Cairo/Pango rendering guards for degenerate or non-finite shape parameters.

use cairo::{Context, Format, ImageSurface};

use super::super::{
    AnnotationDocument, AnnotationItem, AnnotationShape, Point, RedactionMode, Rgba,
    paint_annotation_shape, rounded_rect_path,
};
use super::make_rect_shape;
use crate::niri_snap::RectF;

#[test]
fn undo_redo_callout_numbering_and_selection_move_work_deterministically() {
    let mut doc = AnnotationDocument::new();
    assert!(!doc.can_undo());
    assert_eq!(doc.next_callout_number(), 1);

    doc.push(make_rect_shape(RectF::new(10.0, 10.0, 80.0, 60.0), false));
    doc.push(AnnotationShape::Callout {
        number: doc.next_callout_number(),
        center: Point::new(40.0, 40.0),
        tail: None,
        radius: 14.0,
        color: Rgba::rgb(57, 197, 187),
    });
    assert_eq!(doc.len(), 2);
    assert_eq!(doc.next_callout_number(), 2);

    // Hit-test callout & move it with undo checkpoint.
    assert_eq!(doc.hit_test_topmost(Point::new(40.0, 40.0), 6.0), Some(1));
    doc.select(Some(1));
    doc.snapshot_for_undo();
    assert!(doc.translate_selected(20.0, 15.0));
    if let AnnotationShape::Callout { center, .. } = doc.items()[1].shape {
        assert_eq!(center, Point::new(60.0, 55.0));
    } else {
        panic!("expected callout");
    }

    // Undo reverts move, second undo removes callout (resetting next_callout_number to 1!).
    assert!(doc.undo());
    if let AnnotationShape::Callout { center, .. } = doc.items()[1].shape {
        assert_eq!(center, Point::new(40.0, 40.0));
    }
    assert!(doc.undo());
    assert_eq!(doc.len(), 1);
    assert_eq!(doc.next_callout_number(), 1);

    // Redo brings callout back!
    assert!(doc.redo());
    assert_eq!(doc.len(), 2);
    assert_eq!(doc.next_callout_number(), 2);
}

#[test]
fn undo_redo_empty_and_over_bounds_are_no_ops() {
    let mut doc = AnnotationDocument::new();
    assert!(doc.is_empty());
    assert_eq!(doc.len(), 0);
    assert_eq!(doc.selected_index(), None);
    assert!(!doc.can_undo());
    assert!(!doc.can_redo());
    assert!(!doc.has_redactions());

    // Empty-document operations must not fabricate history entries or panic.
    assert!(!doc.undo());
    assert!(!doc.redo());
    assert!(!doc.delete_selected());
    assert!(!doc.translate_selected(10.0, 20.0));
    doc.select(Some(0));
    assert_eq!(doc.selected_index(), None);
    doc.select(Some(usize::MAX));
    assert_eq!(doc.selected_index(), None);
    doc.clear();
    assert!(!doc.can_undo());
    assert!(!doc.can_redo());
}

#[test]
fn push_and_snapshot_clear_redo_and_keep_monotonic_ids() {
    let mut doc = AnnotationDocument::new();
    let id1 = doc.push(make_rect_shape(RectF::new(0.0, 0.0, 40.0, 40.0), false));
    let id2 = doc.push(make_rect_shape(RectF::new(50.0, 0.0, 40.0, 40.0), true));
    assert_eq!(id1, 1);
    assert_eq!(id2, 2);
    assert_eq!(doc.selected_index(), Some(1));

    // Undo clears selection and enables redo.
    assert!(doc.undo());
    assert_eq!(doc.selected_index(), None);
    assert!(doc.can_redo());
    assert_eq!(doc.len(), 1);

    // Branching with a new push wipes redo and never reuses id2.
    let id3 = doc.push(make_rect_shape(RectF::new(90.0, 0.0, 40.0, 40.0), false));
    assert_eq!(id3, 3);
    assert!(!doc.can_redo());
    assert!(!doc.redo());

    // Snapshot alone also clears redo history.
    assert!(doc.undo());
    assert!(doc.can_redo());
    doc.snapshot_for_undo();
    assert!(!doc.can_redo());
    assert!(!doc.redo());

    // Repeated undo/redo beyond both ends returns false cleanly.
    assert!(doc.undo());
    assert!(doc.undo());
    assert!(!doc.undo());
    assert!(doc.is_empty());

    assert!(doc.redo());
    assert!(doc.redo());
    assert!(!doc.redo());
    assert_eq!(doc.len(), 1);
    assert_eq!(doc.items()[0].id, id1);
}

#[test]
fn delete_selected_clear_and_has_redactions_track_history() {
    let mut doc = AnnotationDocument::new();
    let id_rect = doc.push(make_rect_shape(RectF::new(5.0, 5.0, 30.0, 30.0), true));
    let id_red = doc.push(AnnotationShape::Redaction {
        rect: RectF::new(50.0, 50.0, 40.0, 40.0),
        mode: RedactionMode::Pixelate { block_size: 8 },
    });
    assert!(doc.has_redactions());
    assert_eq!(doc.selected_index(), Some(1));

    // Delete redaction; second delete is a no-op because selection is cleared.
    assert!(doc.delete_selected());
    assert_eq!(doc.selected_index(), None);
    assert!(!doc.has_redactions());
    assert_eq!(doc.len(), 1);
    assert!(!doc.delete_selected());

    // Out-of-bounds selection is clamped to None immediately.
    doc.select(Some(5));
    assert_eq!(doc.selected_index(), None);

    // Undo restores the exact redaction item and ID.
    assert!(doc.undo());
    assert!(doc.has_redactions());
    assert_eq!(doc.len(), 2);
    assert_eq!(doc.items()[1].id, id_red);

    // Clear removes everything and is fully undoable/redoable.
    doc.clear();
    assert!(doc.is_empty());
    assert!(!doc.has_redactions());
    assert!(doc.can_undo());
    // Calling clear() again on empty document does not add a redundant snapshot.
    doc.clear();
    assert!(doc.undo());
    assert_eq!(doc.len(), 2);
    assert_eq!(doc.items()[0].id, id_rect);
    assert!(doc.redo());
    assert!(doc.is_empty());
}

#[test]
fn translate_selected_without_extra_snapshot_undoes_in_one_step() {
    let mut doc = AnnotationDocument::new();
    doc.push(AnnotationShape::Callout {
        number: 7,
        center: Point::new(20.0, 20.0),
        tail: Some(Point::new(50.0, 45.0)),
        radius: 12.0,
        color: Rgba::rgb(250, 204, 21),
    });
    assert_eq!(doc.next_callout_number(), 8);

    // Multiple incremental drag steps after a single snapshot undo together.
    doc.snapshot_for_undo();
    assert!(doc.translate_selected(5.0, -3.0));
    assert!(doc.translate_selected(10.0, 8.0));
    if let AnnotationShape::Callout { center, tail, .. } = doc.items()[0].shape {
        assert_eq!(center, Point::new(35.0, 25.0));
        assert_eq!(tail, Some(Point::new(65.0, 50.0)));
    } else {
        panic!("expected callout");
    }

    assert!(doc.undo());
    if let AnnotationShape::Callout { center, tail, .. } = doc.items()[0].shape {
        assert_eq!(center, Point::new(20.0, 20.0));
        assert_eq!(tail, Some(Point::new(50.0, 45.0)));
    } else {
        panic!("expected callout");
    }
    // Only the initial push snapshot remains before the drag snapshot.
    assert!(doc.undo());
    assert!(doc.is_empty());
    assert_eq!(doc.next_callout_number(), 1);
}

#[test]
fn paint_degenerate_shapes_and_rounded_rect_succeed_without_panic() {
    let surf = ImageSurface::create(Format::ARgb32, 64, 64).unwrap();
    let cr = Context::new(&surf).unwrap();
    let color = Rgba::rgb(57, 197, 187);

    let shapes = [
        AnnotationShape::Ellipse {
            rect: RectF::new(10.0, 10.0, 0.2, 0.2),
            color,
            stroke_width: 2.0,
            filled: true,
        },
        AnnotationShape::Arrow {
            start: Point::new(20.0, 20.0),
            end: Point::new(20.5, 20.0),
            color,
            stroke_width: 3.0,
        },
        AnnotationShape::Pen {
            points: Vec::new(),
            color,
            stroke_width: 2.0,
        },
        AnnotationShape::Pen {
            points: vec![Point::new(12.0, 12.0)],
            color,
            stroke_width: 4.0,
        },
        AnnotationShape::Highlighter {
            points: vec![Point::new(4.0, 4.0), Point::new(32.0, 32.0)],
            color,
            stroke_width: 0.0,
        },
        AnnotationShape::Redaction {
            rect: RectF::new(0.0, 0.0, 16.0, 16.0),
            mode: RedactionMode::Pixelate { block_size: 4 },
        },
        AnnotationShape::Text {
            anchor: Point::new(5.0, 5.0),
            text: String::new(),
            font_size: 14.0,
            color,
            background_pill: true,
        },
    ];

    for shape in &shapes {
        paint_annotation_shape(&cr, shape).expect("degenerate shape should paint safely");
    }

    // Zero-size and oversized-radius rounded rects clamp radius cleanly.
    rounded_rect_path(&cr, 8.0, 8.0, 0.0, 0.0, 12.0);
    cr.new_path();
    rounded_rect_path(&cr, 8.0, 8.0, 10.0, 6.0, 999.0);
    cr.new_path();
    rounded_rect_path(&cr, 8.0, 8.0, 10.0, 6.0, -4.0);
    cr.new_path();
}

#[test]
fn rounded_rect_path_handles_negative_zero_and_non_finite_dimensions() {
    let surf = ImageSurface::create(Format::ARgb32, 32, 32).unwrap();
    let cr = Context::new(&surf).unwrap();

    // Negative, zero, NaN, and infinite dimensions/radii must never panic.
    let cases = [
        (0.0, 0.0, -10.0, 20.0, 4.0),
        (0.0, 0.0, 20.0, -10.0, 4.0),
        (0.0, 0.0, -5.0, -5.0, 2.0),
        (0.0, 0.0, 0.0, 0.0, 8.0),
        (0.0, 0.0, 0.0, 12.0, 6.0),
        (f64::NAN, 0.0, 20.0, 20.0, 4.0),
        (0.0, f64::INFINITY, 20.0, 20.0, 4.0),
        (0.0, 0.0, f64::NAN, 20.0, 4.0),
        (0.0, 0.0, 20.0, f64::NEG_INFINITY, 4.0),
        (0.0, 0.0, f64::INFINITY, f64::INFINITY, f64::NAN),
        (0.0, 0.0, 20.0, 20.0, f64::NAN),
        (0.0, 0.0, 20.0, 20.0, f64::INFINITY),
        (0.0, 0.0, 20.0, 20.0, -4.0),
    ];
    for (x, y, w, h, r) in cases {
        rounded_rect_path(&cr, x, y, w, h, r);
    }

    // Arrow with non-finite stroke width or endpoints must not panic or poison Cairo.
    let bad_arrows = [
        AnnotationShape::Arrow {
            start: Point::new(0.0, 0.0),
            end: Point::new(40.0, 20.0),
            color: Rgba::rgb(255, 0, 0),
            stroke_width: f64::NAN,
        },
        AnnotationShape::Arrow {
            start: Point::new(0.0, 0.0),
            end: Point::new(f64::INFINITY, 20.0),
            color: Rgba::rgb(255, 0, 0),
            stroke_width: 4.0,
        },
    ];
    for shape in &bad_arrows {
        paint_annotation_shape(&cr, shape).unwrap();
    }
}

#[test]
fn pango_layout_strips_interior_nul_and_paint_clamps_stroke_width_across_shapes() {
    let surf = ImageSurface::create(Format::ARgb32, 80, 80).unwrap();
    let cr = Context::new(&surf).unwrap();
    let layout = super::super::render::create_pango_layout_styled(
        &cr, "ab\0cd\0", "Sans", 14.0, pango::Weight::Normal, true,
    );
    assert_eq!(layout.text().as_str(), "abcd");

    let red = Rgba::rgb(255, 0, 0);
    let r = RectF::new(10.0, 10.0, 50.0, 50.0);
    let pts = vec![Point::new(10.0, 10.0), Point::new(60.0, 60.0)];
    for w in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0, 0.0, 0.1, 1000.0] {
        for shape in [
            AnnotationShape::Rectangle { rect: r, color: red, stroke_width: w, filled: false },
            AnnotationShape::Ellipse { rect: r, color: red, stroke_width: w, filled: false },
            AnnotationShape::Arrow { start: pts[0], end: pts[1], color: red, stroke_width: w },
            AnnotationShape::Pen { points: pts.clone(), color: red, stroke_width: w },
            AnnotationShape::Highlighter { points: pts.clone(), color: red, stroke_width: w },
        ] {
            paint_annotation_shape(&cr, &shape).expect("clamped stroke shape must paint safely");
        }
    }
    paint_annotation_shape(&cr, &AnnotationShape::Text {
        anchor: Point::new(4.0, 4.0), text: "ok\0hi".into(), font_size: 14.0, color: red, background_pill: true,
    }).expect("text with interior NUL must paint safely");

    // Verify NaN/zero/negative stroke_width actually renders visible stroke pixels via fallback/clamp.
    let mut probe = ImageSurface::create(Format::ARgb32, 40, 40).unwrap();
    {
        let pcr = Context::new(&probe).unwrap();
        paint_annotation_shape(&pcr, &AnnotationShape::Rectangle {
            rect: RectF::new(10.0, 10.0, 20.0, 20.0), color: red, stroke_width: f64::NAN, filled: false,
        }).unwrap();
    }
    assert!(probe.data().unwrap().iter().any(|&b| b != 0));
}

#[test]
fn paint_guards_non_finite_coords_and_callout_radius_without_poisoning_cairo() {
    let mut surf = ImageSurface::create(Format::ARgb32, 64, 64).unwrap();
    let red = Rgba::rgb(255, 0, 0);
    {
        let cr = Context::new(&surf).unwrap();
        let bad_pt = Point::new(f64::NAN, 10.0);
        let inf_pt = Point::new(f64::INFINITY, -f64::INFINITY);
        let ok_pt = Point::new(24.0, 24.0);
        let bad_rect = RectF::new(f64::NAN, 0.0, 20.0, 20.0);
        let inf_rect = RectF::new(10.0, 10.0, f64::INFINITY, 20.0);
        let max_rect = RectF::new(f64::MAX, f64::MAX, f64::MAX, f64::MAX);
        for shape in [
            AnnotationShape::Rectangle { rect: bad_rect, color: red, stroke_width: 2.0, filled: true },
            AnnotationShape::Rectangle { rect: inf_rect, color: red, stroke_width: 2.0, filled: false },
            AnnotationShape::Ellipse { rect: bad_rect, color: red, stroke_width: 2.0, filled: true },
            AnnotationShape::Ellipse { rect: max_rect, color: red, stroke_width: 2.0, filled: false },
            AnnotationShape::Arrow { start: bad_pt, end: ok_pt, color: red, stroke_width: 2.0 },
            AnnotationShape::Arrow { start: ok_pt, end: inf_pt, color: red, stroke_width: 2.0 },
            AnnotationShape::Pen { points: vec![bad_pt, inf_pt], color: red, stroke_width: 3.0 },
            AnnotationShape::Pen { points: vec![ok_pt, bad_pt, Point::new(40.0, 40.0)], color: red, stroke_width: 3.0 },
            AnnotationShape::Highlighter { points: vec![bad_pt, Point::new(f64::MAX, 10.0)], color: red, stroke_width: 4.0 },
            AnnotationShape::Redaction { rect: bad_rect, mode: RedactionMode::Blur { radius: 4 } },
            AnnotationShape::Redaction { rect: inf_rect, mode: RedactionMode::Pixelate { block_size: 8 } },
            AnnotationShape::Callout { number: 1, center: bad_pt, tail: None, radius: 14.0, color: red },
            AnnotationShape::Callout { number: 2, center: ok_pt, tail: Some(inf_pt), radius: f64::NAN, color: red },
            AnnotationShape::Callout { number: 3, center: ok_pt, tail: Some(Point::new(50.0, 50.0)), radius: f64::INFINITY, color: red },
            AnnotationShape::Callout { number: 4, center: ok_pt, tail: None, radius: -12.0, color: red },
            AnnotationShape::Callout { number: 5, center: ok_pt, tail: None, radius: f64::MAX, color: red },
            AnnotationShape::Text { anchor: bad_pt, text: "skip".into(), font_size: 14.0, color: red, background_pill: true },
        ] {
            paint_annotation_shape(&cr, &shape).expect("non-finite shape must paint safely");
            assert_eq!(cr.status(), Ok(()));
        }
        // Selection highlight with non-finite bounds is a no-op.
        let bad_item = AnnotationItem { id: 99, shape: AnnotationShape::Rectangle { rect: bad_rect, color: red, stroke_width: 2.0, filled: false } };
        super::super::render::paint_selection_highlight(&cr, &bad_item, red).unwrap();
        assert_eq!(cr.status(), Ok(()));
    }
    // Mixed polyline + fallback Callout radius still rendered visible pixels.
    assert!(surf.data().unwrap().iter().any(|&b| b != 0));
}
