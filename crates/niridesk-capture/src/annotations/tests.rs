//! Unit tests for annotation undo/redo bounds, callout numbering, selection move, degenerate
//! coordinates / non-finite widths, and irreversible pixelate/blur privacy redaction boxes.

use cairo::{Context, Format, ImageSurface};

use super::redaction::map_rect_to_physical;
use super::{
    AnnotationDocument, AnnotationItem, AnnotationShape, Point, RedactionMode, Rgba,
    apply_blur_region, apply_pixelate_region, build_redacted_base_surface, paint_annotation_shape,
    render_annotated_surface, rounded_rect_path,
};
use crate::niri_snap::RectF;

fn make_checkerboard_surface(w: i32, h: i32) -> ImageSurface {
    let mut surf = ImageSurface::create(Format::ARgb32, w, h).unwrap();
    let stride = surf.stride() as usize;
    {
        let mut data = surf.data().unwrap();
        for y in 0..h as usize {
            for x in 0..w as usize {
                let bright = ((x + y) % 2) == 0;
                let val = if bright { 240_u8 } else { 20_u8 };
                let off = y * stride + x * 4;
                data[off] = val;
                data[off + 1] = val;
                data[off + 2] = val;
                data[off + 3] = 255;
            }
        }
    }
    surf.mark_dirty();
    surf
}

fn read_blue(surf: &mut ImageSurface, x: usize, y: usize) -> u8 {
    let stride = surf.stride() as usize;
    let data = surf.data().unwrap();
    data[y * stride + x * 4]
}

fn make_rect_shape(rect: RectF, filled: bool) -> AnnotationShape {
    AnnotationShape::Rectangle {
        rect,
        color: Rgba::rgb(239, 68, 68),
        stroke_width: 3.0,
        filled,
    }
}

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

#[test]
fn pango_layout_strips_interior_nul_and_paint_clamps_stroke_width_across_shapes() {
    let surf = ImageSurface::create(Format::ARgb32, 80, 80).unwrap();
    let cr = Context::new(&surf).unwrap();
    let layout = super::render::create_pango_layout_styled(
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
        super::render::paint_selection_highlight(&cr, &bad_item, red).unwrap();
        assert_eq!(cr.status(), Ok(()));
    }
    // Mixed polyline + fallback Callout radius still rendered visible pixels.
    assert!(surf.data().unwrap().iter().any(|&b| b != 0));
}
