//! Unit tests for `overlay::pointer_kbd` finite guards, text-box origin clamping,
//! callout radius clamping, shortcut uniqueness, coordinate mapping, magnetic live
//! selection snapping, and keyboard undo/redo/delete redaction-cache synchronization.

use std::collections::HashSet;

use cairo::{Format, ImageSurface};
use niridesk_wayland::{CapturedFrame, OutputTransform, ShmPixelFormat};

use crate::annotations::{
    AnnotationDocument, AnnotationShape, Point, RedactionMode, Rgba, STROKE_WIDTH_PRESETS,
    ToolKind,
};
use crate::cli::SaveTarget;
use crate::error::CaptureError;
use crate::niri_snap::{RectF, SnapGuides, SnapSolver, SnapTarget, SnapTargetKind};
use crate::overlay::state::{
    CaptureSessionState, DraftGesture, OverlayPhase, compute_live_selection_rect,
};

use super::{
    MAX_FREEHAND_POINTS, clamp_text_box_origin, compute_callout_radius, is_finite_pair,
};

fn make_frame(lx: i32, ly: i32, lw: u32, lh: u32) -> CapturedFrame {
    CapturedFrame {
        width: lw,
        height: lh,
        rgba: vec![96_u8; (lw as usize) * (lh as usize) * 4],
        logical_x: lx,
        logical_y: ly,
        logical_width: lw,
        logical_height: lh,
        scale: 1.0,
        output_name: Some("DP-1".into()),
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    }
}

fn make_session_state(
    phase: OverlayPhase,
    is_standalone_edit: bool,
    selection_local: RectF,
    crop_base_surface: Option<ImageSurface>,
    full_frame: Option<CapturedFrame>,
) -> CaptureSessionState {
    CaptureSessionState {
        phase,
        is_standalone_edit,
        mode_name: "region".into(),
        full_frame,
        full_surface: None,
        snap_solver: SnapSolver::default(),
        cursor: None,
        hovered_target: None,
        active_guides: SnapGuides::default(),
        alt_held: false,
        selection_local,
        selection_global: None,
        crop_base_surface,
        cached_redacted_surface: None,
        doc: AnnotationDocument::new(),
        tool: ToolKind::Arrow,
        color: Rgba::rgb(239, 68, 68),
        stroke_width: 4.0,
        draft: DraftGesture::None,
        pending_text_anchor: None,
        enter_annotate_after_select: true,
        ocr_on_select: false,
        copy_text_after_scan: true,
        qr_on_select: false,
        pin_on_finish: false,
        copy_on_finish: true,
        save_target: SaveTarget::None,
        ocr_lang: None,
        source_name: None,
        launch_pin_after_close: None,
        deferred_immediate_surface: None,
        outcome: None,
    }
}

#[test]
fn clamp_text_box_origin_handles_non_finite_and_tiny_viewports() {
    assert_eq!(clamp_text_box_origin(f64::NAN, f64::INFINITY, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(5000.0, 5000.0, 100.0, 40.0), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, 400.0, 1920.0, 1080.0), (500, 400));
}

#[test]
fn callout_radius_guards_non_finite_stroke_width_and_bounds() {
    assert!((compute_callout_radius(f64::NAN) - 15.6).abs() < 1e-6);
    assert!((compute_callout_radius(f64::NEG_INFINITY) - 15.6).abs() < 1e-6);
    assert_eq!(compute_callout_radius(0.0), 13.0);
    assert_eq!(compute_callout_radius(100.0), 24.0);
}

#[test]
fn is_finite_pair_rejects_any_non_finite_component() {
    assert!(is_finite_pair(0.0, 0.0));
    assert!(is_finite_pair(-0.0, 0.0));
    assert!(is_finite_pair(-123.45, 678.9));
    assert!(is_finite_pair(f64::MIN, f64::MAX));
    assert!(is_finite_pair(f64::MIN_POSITIVE, f64::EPSILON));
    assert!(is_finite_pair(f64::from_bits(1), -f64::from_bits(1)));

    for bad in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!is_finite_pair(bad, 10.0));
        assert!(!is_finite_pair(10.0, bad));
        assert!(!is_finite_pair(bad, bad));
    }
}

#[test]
fn clamp_text_box_origin_guards_negative_zero_non_finite_viewports_and_edges() {
    // Individual non-finite coordinates fall back to 12 independently.
    assert_eq!(clamp_text_box_origin(f64::NEG_INFINITY, f64::NAN, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, f64::NAN, 1920.0, 1080.0), (500, 12));
    assert_eq!(clamp_text_box_origin(f64::INFINITY, 400.0, 1920.0, 1080.0), (12, 400));
    assert_eq!(clamp_text_box_origin(-f64::NAN, 200.0, 1920.0, 1080.0), (12, 200));

    // Zero, negative, and non-finite viewports fall back to 320x240 -> max (60, 176).
    assert_eq!(clamp_text_box_origin(999.0, 999.0, 0.0, 0.0), (60, 176));
    assert_eq!(clamp_text_box_origin(999.0, 999.0, -0.0, -0.0), (60, 176));
    assert_eq!(clamp_text_box_origin(999.0, 999.0, -100.0, -100.0), (60, 176));
    assert_eq!(
        clamp_text_box_origin(999.0, 999.0, f64::NAN, f64::NEG_INFINITY),
        (60, 176)
    );
    assert_eq!(
        clamp_text_box_origin(999.0, 999.0, f64::INFINITY, f64::NAN),
        (60, 176)
    );
    assert_eq!(clamp_text_box_origin(45.0, 100.0, 0.0, 0.0), (45, 100));
    assert_eq!(clamp_text_box_origin(-50.0, -20.0, -100.0, -100.0), (12, 12));

    // Exact viewport margin transitions (260 + 12 = 272, 64 + 12 = 76) and tiny positive sizes.
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 272.0, 76.0), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 273.0, 77.0), (13, 13));
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 260.0, 64.0), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 1.0, 1.0), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 1e-12, 1e-12), (12, 12));

    // Negative origins, rounding boundaries, extreme finite floats, and fractional viewport truncation.
    assert_eq!(clamp_text_box_origin(-1.0, -500.0, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(11.4, 11.4, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(11.5, 12.4, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(12.6, 13.4, 1920.0, 1080.0), (13, 13));
    assert_eq!(clamp_text_box_origin(1660.0, 1016.0, 1920.0, 1080.0), (1660, 1016));
    assert_eq!(clamp_text_box_origin(1660.6, 1016.6, 1920.0, 1080.0), (1660, 1016));
    assert_eq!(clamp_text_box_origin(f64::MAX, f64::MIN, 1920.0, 1080.0), (1660, 12));
    assert_eq!(clamp_text_box_origin(100.0, 100.0, f64::MAX, f64::MAX), (100, 100));
    assert_eq!(
        clamp_text_box_origin(f64::MAX, f64::MAX, f64::MAX, f64::MAX),
        (i32::MAX - 260, i32::MAX - 64)
    );
    assert_eq!(clamp_text_box_origin(300.0, 300.0, 500.9, 200.9), (240, 136));
}

#[test]
fn callout_radius_handles_presets_extremes_and_monotonic_clamps() {
    assert!((compute_callout_radius(-f64::NAN) - 15.6).abs() < 1e-9);
    assert!((compute_callout_radius(f64::INFINITY) - 15.6).abs() < 1e-9);
    assert!((compute_callout_radius(f64::NEG_INFINITY) - 15.6).abs() < 1e-9);

    assert_eq!(compute_callout_radius(-0.0), 13.0);
    assert_eq!(compute_callout_radius(-10.0), 13.0);
    assert_eq!(compute_callout_radius(f64::MIN), 13.0);
    assert_eq!(compute_callout_radius(10.0), 24.0);
    assert_eq!(compute_callout_radius(11.0), 24.0);
    assert_eq!(compute_callout_radius(f64::MAX), 24.0);
    assert!((compute_callout_radius(2.5) - 13.5).abs() < 1e-9);

    let radii: Vec<f64> = STROKE_WIDTH_PRESETS
        .iter()
        .copied()
        .map(compute_callout_radius)
        .collect();
    let expected = [13.0, 15.6, 19.8, 24.0];
    assert_eq!(radii.len(), expected.len());
    for (got, exp) in radii.iter().zip(expected.iter()) {
        assert!((got - exp).abs() < 1e-9, "expected {exp}, got {got}");
        assert!(got.is_finite() && (13.0..=24.0).contains(got));
    }
    for pair in radii.windows(2) {
        assert!(pair[1] >= pair[0]);
    }
    assert_eq!(MAX_FREEHAND_POINTS, 4096);
}

#[test]
fn tool_shortcut_keys_are_unique_uppercase_and_match_dispatcher() {
    let expected = [
        (ToolKind::Select, 'V'),
        (ToolKind::Rectangle, 'R'),
        (ToolKind::Ellipse, 'E'),
        (ToolKind::Arrow, 'A'),
        (ToolKind::Pen, 'P'),
        (ToolKind::Highlighter, 'H'),
        (ToolKind::Pixelate, 'X'),
        (ToolKind::Blur, 'B'),
        (ToolKind::Callout, 'N'),
        (ToolKind::Text, 'T'),
    ];
    let mut seen = HashSet::new();
    assert_eq!(ToolKind::ALL.len(), expected.len());
    for (tool, key) in expected {
        assert_eq!(tool.shortcut_key(), key);
        assert!(key.is_ascii_uppercase());
        assert!(seen.insert(key), "duplicate shortcut key {key}");
    }
    assert_eq!(seen.len(), ToolKind::ALL.len());
}

#[test]
fn widget_to_doc_point_clamps_out_of_bounds_and_degenerate_canvas() -> Result<(), CaptureError> {
    let sel = RectF::new(100.0, 50.0, 400.0, 200.0);
    let st = make_session_state(OverlayPhase::Annotating, false, sel, None, None);
    assert_eq!(st.current_canvas_rect(1920.0, 1080.0), sel);
    assert_eq!(st.logical_doc_size(), (400.0, 200.0));
    assert_eq!(
        st.widget_to_doc_point(Point::new(300.0, 150.0), 1920.0, 1080.0),
        Point::new(200.0, 100.0)
    );
    assert_eq!(
        st.widget_to_doc_point(Point::new(0.0, 0.0), 1920.0, 1080.0),
        Point::new(0.0, 0.0)
    );
    assert_eq!(
        st.widget_to_doc_point(Point::new(999.0, 999.0), 1920.0, 1080.0),
        Point::new(400.0, 200.0)
    );
    assert_eq!(
        st.widget_to_doc_point(
            Point::new(f64::NEG_INFINITY, f64::INFINITY),
            1920.0,
            1080.0
        ),
        Point::new(0.0, 200.0)
    );
    // Pointer controllers reject NaN pairs before calling `widget_to_doc_point`.
    assert!(!is_finite_pair(f64::NAN, 10.0));

    // Zero/negative selection rect stays finite with minimum 1x1 logical document size.
    let degen = make_session_state(
        OverlayPhase::Annotating,
        false,
        RectF::new(20.0, 30.0, 0.0, -10.0),
        None,
        None,
    );
    assert_eq!(degen.logical_doc_size(), (1.0, 1.0));
    let mapped = degen.widget_to_doc_point(Point::new(20.5, 30.5), 100.0, 100.0);
    assert_eq!(mapped, Point::new(0.5, 0.5));

    // Standalone edit without a surface clamps widget dimensions to at least 1x1.
    let standalone_empty = make_session_state(OverlayPhase::Annotating, true, sel, None, None);
    assert_eq!(
        standalone_empty.current_canvas_rect(0.0, -5.0),
        RectF::new(0.0, 0.0, 1.0, 1.0)
    );

    // Standalone edit never upscales past 1.0 and centers inside padded viewport.
    let small = ImageSurface::create(Format::ARgb32, 256, 128)?;
    let standalone_small =
        make_session_state(OverlayPhase::Annotating, true, sel, Some(small), None);
    assert_eq!(
        standalone_small.current_canvas_rect(800.0, 600.0),
        RectF::new(272.0, 204.0, 256.0, 128.0)
    );
    // Zero-sized widget still yields finite geometry (exact 0.25x scale for 256x128).
    assert_eq!(
        standalone_small.current_canvas_rect(0.0, 0.0),
        RectF::new(-32.0, 36.0, 64.0, 32.0)
    );

    // Standalone edit scales down oversized images and maps widget points back to image space.
    let large = ImageSurface::create(Format::ARgb32, 400, 200)?;
    let standalone_large =
        make_session_state(OverlayPhase::Annotating, true, sel, Some(large), None);
    assert_eq!(
        standalone_large.current_canvas_rect(248.0, 204.0),
        RectF::new(24.0, 20.0, 200.0, 100.0)
    );
    assert_eq!(
        standalone_large.widget_to_doc_point(Point::new(124.0, 70.0), 248.0, 204.0),
        Point::new(200.0, 100.0)
    );
    Ok(())
}

#[test]
fn compute_live_selection_rect_respects_alt_snap_bypass_and_offset_frames() {
    let target = SnapTarget {
        id: "win:1".into(),
        kind: SnapTargetKind::TiledWindow,
        label: "Terminal".into(),
        app_id: Some("foot".into()),
        output_name: Some("DP-1".into()),
        rect: RectF::new(200.0, 100.0, 300.0, 200.0),
        is_focused: true,
    };
    let mut st = make_session_state(
        OverlayPhase::Selecting,
        false,
        RectF::default(),
        None,
        Some(make_frame(100, 50, 800, 600)),
    );
    st.snap_solver = SnapSolver::from_targets(vec![target.clone()]);
    assert_eq!(compute_live_selection_rect(&st), None);

    // Hover fallback translates global target coordinates into frame-local space.
    st.hovered_target = Some(target);
    assert_eq!(
        compute_live_selection_rect(&st),
        Some(RectF::new(100.0, 50.0, 300.0, 200.0))
    );

    // Dragging inside the 12px snap threshold snaps cleanly when Alt is not held.
    st.draft = DraftGesture::Selecting {
        anchor: Point::new(106.0, 55.0),
        current: Point::new(394.0, 244.0),
        moved: true,
    };
    st.alt_held = false;
    assert_eq!(
        compute_live_selection_rect(&st),
        Some(RectF::new(100.0, 50.0, 300.0, 200.0))
    );

    // Holding Alt bypasses snapping and preserves raw normalized drag bounds.
    st.alt_held = true;
    assert_eq!(
        compute_live_selection_rect(&st),
        Some(RectF::new(106.0, 55.0, 288.0, 189.0))
    );

    // Reverse drag still normalizes cleanly; unmoved drag falls back to hovered target.
    st.draft = DraftGesture::Selecting {
        anchor: Point::new(394.0, 244.0),
        current: Point::new(106.0, 55.0),
        moved: true,
    };
    assert_eq!(
        compute_live_selection_rect(&st),
        Some(RectF::new(106.0, 55.0, 288.0, 189.0))
    );
    st.draft = DraftGesture::Selecting {
        anchor: Point::new(10.0, 10.0),
        current: Point::new(11.0, 11.0),
        moved: false,
    };
    assert_eq!(
        compute_live_selection_rect(&st),
        Some(RectF::new(100.0, 50.0, 300.0, 200.0))
    );

    st.full_frame = None;
    assert_eq!(compute_live_selection_rect(&st), None);
}

#[test]
fn keyboard_undo_redo_delete_and_redaction_cache_stay_in_sync() -> Result<(), CaptureError> {
    let base = ImageSurface::create(Format::ARgb32, 80, 60)?;
    let mut st = make_session_state(
        OverlayPhase::Annotating,
        false,
        RectF::new(0.0, 0.0, 80.0, 60.0),
        Some(base),
        None,
    );
    assert!(st.cached_redacted_surface.is_none());
    assert!(!st.doc.undo());
    assert!(!st.doc.redo());
    assert!(!st.doc.delete_selected());

    st.doc.push(AnnotationShape::Redaction {
        rect: RectF::new(8.0, 8.0, 24.0, 24.0),
        mode: RedactionMode::Pixelate { block_size: 12 },
    });
    st.rebuild_redacted_cache();
    assert_eq!(st.doc.len(), 1);
    assert!(st.cached_redacted_surface.is_some());

    // Ctrl+Z clears document and cached redaction surface.
    assert!(st.doc.undo());
    st.rebuild_redacted_cache();
    assert!(st.doc.is_empty());
    assert!(st.cached_redacted_surface.is_none());
    assert!(!st.doc.undo());

    // Ctrl+Y / Ctrl+Shift+Z restores item and cache; redo leaves selection cleared.
    assert!(st.doc.redo());
    st.rebuild_redacted_cache();
    assert_eq!(st.doc.len(), 1);
    assert!(st.cached_redacted_surface.is_some());
    assert!(!st.doc.redo());
    assert!(!st.doc.delete_selected());

    // Selecting and pressing Delete/BackSpace removes the redaction and clears the cache.
    st.doc.select(Some(0));
    assert!(st.doc.delete_selected());
    st.rebuild_redacted_cache();
    assert!(st.doc.is_empty());
    assert!(st.cached_redacted_surface.is_none());
    Ok(())
}

#[test]
fn sanitize_stroke_width_guards_non_finite_and_clamps_bounds() {
    let f = super::pointer_drag::sanitize_stroke_width;
    for bad in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(f(bad), 4.0);
    }
    assert_eq!(f(-10.0), 0.5);
    assert_eq!(f(0.0), 0.5);
    assert_eq!(f(0.49), 0.5);
    assert_eq!(f(0.5), 0.5);
    assert_eq!(f(64.0), 64.0);
    assert_eq!(f(64.1), 64.0);
    assert_eq!(f(f64::MAX), 64.0);
    assert_eq!(f(f64::MIN), 0.5);
    for preset in STROKE_WIDTH_PRESETS {
        assert_eq!(f(preset), preset);
    }
}

#[test]
fn checked_add_point_rejects_overflow_and_non_finite_operands() {
    let add = super::pointer_drag::checked_add_point;
    assert_eq!(add(Point::new(10.0, -5.0), 2.5, 7.5), Some(Point::new(12.5, 2.5)));
    assert_eq!(add(Point::new(f64::MAX, 0.0), 0.0, 1.0), Some(Point::new(f64::MAX, 1.0)));
    assert_eq!(add(Point::new(-f64::MAX, 0.0), f64::MAX, 0.0), Some(Point::new(0.0, 0.0)));
    assert_eq!(add(Point::new(f64::MAX, 0.0), f64::MAX, 0.0), None);
    assert_eq!(add(Point::new(0.0, f64::MAX), 0.0, 1.0e308), None);
    assert_eq!(add(Point::new(f64::MIN, 0.0), f64::MIN, 0.0), None);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(add(Point::new(bad, 1.0), 1.0, 1.0), None);
        assert_eq!(add(Point::new(1.0, 1.0), bad, 1.0), None);
        assert_eq!(add(Point::new(1.0, 1.0), 1.0, bad), None);
    }
}

#[test]
fn clamp_text_box_origin_handles_subnormals_and_exact_margin_edges() {
    let sub_pos = f64::from_bits(1);
    let sub_neg = -f64::from_bits(1);
    assert_eq!(clamp_text_box_origin(sub_pos, sub_neg, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(100.0, 100.0, sub_pos, sub_pos), (12, 12));
    assert_eq!(clamp_text_box_origin(12.0, 12.0, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(12.5, 12.5, 1920.0, 1080.0), (13, 13));
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 271.9, 75.9), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 272.0, 76.0), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, 500.0, 272.9, 76.9), (12, 12));
}

#[test]
fn callout_radius_is_monotonic_and_guards_subnormal_inputs() {
    let sub_pos = f64::from_bits(1);
    assert_eq!(compute_callout_radius(sub_pos), 13.0);
    assert_eq!(compute_callout_radius(-sub_pos), 13.0);
    assert_eq!(compute_callout_radius(f64::MIN_POSITIVE), 13.0);
    assert_eq!(compute_callout_radius(0.5), 13.0);

    let mut prev = compute_callout_radius(0.0);
    for step in 1..=25 {
        let width = f64::from(step) * 0.5;
        let radius = compute_callout_radius(width);
        assert!(radius.is_finite() && (13.0..=24.0).contains(&radius));
        assert!(radius >= prev, "non-monotonic at width={width}: {radius} < {prev}");
        prev = radius;
    }
    assert_eq!(prev, 24.0);
}

#[test]
fn widget_to_doc_point_handles_negative_selection_origin_and_offset_hover() {
    let sel = RectF::new(-100.0, -50.0, 200.0, 100.0);
    let st = make_session_state(OverlayPhase::Annotating, false, sel, None, None);
    assert_eq!(st.logical_doc_size(), (200.0, 100.0));
    assert_eq!(
        st.widget_to_doc_point(Point::new(-100.0, -50.0), 800.0, 600.0),
        Point::new(0.0, 0.0)
    );
    assert_eq!(
        st.widget_to_doc_point(Point::new(0.0, 0.0), 800.0, 600.0),
        Point::new(100.0, 50.0)
    );
    assert_eq!(
        st.widget_to_doc_point(Point::new(100.0, 50.0), 800.0, 600.0),
        Point::new(200.0, 100.0)
    );

    let mut hover_st = make_session_state(
        OverlayPhase::Selecting,
        false,
        RectF::default(),
        None,
        Some(make_frame(-1920, -100, 1920, 1080)),
    );
    hover_st.hovered_target = Some(SnapTarget {
        id: "win:neg".into(),
        kind: SnapTargetKind::TiledWindow,
        label: "Secondary".into(),
        app_id: None,
        output_name: Some("DP-2".into()),
        rect: RectF::new(-1820.0, 0.0, 400.0, 300.0),
        is_focused: false,
    });
    assert_eq!(
        compute_live_selection_rect(&hover_st),
        Some(RectF::new(100.0, 100.0, 400.0, 300.0))
    );
}
