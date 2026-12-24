//! Unit tests for annotation undo/redo, callout numbering, selection move, and irreversible
//! pixelate/blur privacy redaction.

use cairo::{Format, ImageSurface};

use super::{
    AnnotationDocument, AnnotationShape, Point, RedactionMode, Rgba, render_annotated_surface,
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

#[test]
fn undo_redo_callout_numbering_and_selection_move_work_deterministically() {
    let mut doc = AnnotationDocument::new();
    assert!(!doc.can_undo());
    assert_eq!(doc.next_callout_number(), 1);

    doc.push(AnnotationShape::Rectangle {
        rect: RectF::new(10.0, 10.0, 80.0, 60.0),
        color: Rgba::rgb(239, 68, 68),
        stroke_width: 3.0,
        filled: false,
    });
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
    let stride = rendered.stride() as usize;
    let data = rendered.data().unwrap();

    // Inside the pixelated 16x16 block (16..32, 16..32), alternating 20/240 pixels collapse to ~130!
    let p_a = data[20 * stride + 20 * 4];
    let p_b = data[20 * stride + 21 * 4];
    assert_eq!(
        p_a, p_b,
        "adjacent pixels inside mosaic block must be identical"
    );
    assert!((i16::from(p_a) - 130).abs() <= 2);

    // Inside the blurred region (80..128, 16..64), checkerboard contrast collapses near 130!
    let blur_px = data[40 * stride + 104 * 4];
    assert!((i16::from(blur_px) - 130).abs() <= 10);

    // Outside redacted/drawn region (e.g. top-left corner), raw 240/20 checkerboard remains intact.
    assert_eq!(data[0], 240);
    assert_eq!(data[4], 20);
}
