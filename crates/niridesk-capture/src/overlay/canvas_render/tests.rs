//! Unit tests for `canvas_render` submodules covering theme helper invariants, frame
//! composition across phases/modes, and corner handle/pill edge cases.

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, CornerProfile, EyeCareMode, UiLocale, default_preset};
use niridesk_wayland::{CapturedFrame, OutputTransform, ShmPixelFormat};

use crate::annotations::{AnnotationDocument, Point, Rgba, ToolKind};
use crate::cli::SaveTarget;
use crate::error::CaptureError;
use crate::niri_snap::{RectF, SnapGuides, SnapSolver};
use crate::theme::CaptureTheme;

use super::super::state::{CaptureSessionState, DraftGesture, OverlayPhase};
use super::frame::draw_overlay_frame;
use super::handles::draw_corner_handles;
use super::pills::{draw_centered_top_pill, draw_hud_pill};
use super::theme_helpers::{
    backdrop_scrim_rgba, capture_mono_font_stack, capture_ui_font_stack,
    draw_liquid_glass_specular_rim, hud_glass_fill_alpha, hud_pill_radius,
};

fn sample_session_state(phase: OverlayPhase, is_standalone_edit: bool) -> Result<CaptureSessionState, CaptureError> {
    let base_surface = ImageSurface::create(Format::ARgb32, 160, 100)?;
    let frame = CapturedFrame {
        width: 160,
        height: 100,
        rgba: vec![110_u8; 160 * 100 * 4],
        logical_x: 0,
        logical_y: 0,
        logical_width: 160,
        logical_height: 100,
        scale: 1.0,
        output_name: Some("DP-1".into()),
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    };
    let full_surface = ImageSurface::create(Format::ARgb32, 160, 100)?;

    Ok(CaptureSessionState {
        phase,
        is_standalone_edit,
        mode_name: "region".into(),
        full_frame: (!is_standalone_edit).then_some(frame),
        full_surface: (!is_standalone_edit).then_some(full_surface),
        snap_solver: SnapSolver::default(),
        cursor: Some(Point::new(80.0, 50.0)),
        hovered_target: None,
        active_guides: SnapGuides {
            vertical_x: vec![40.0],
            horizontal_y: vec![30.0],
        },
        alt_held: false,
        selection_local: RectF::new(16.0, 12.0, 120.0, 72.0),
        selection_global: None,
        crop_base_surface: Some(base_surface),
        cached_redacted_surface: None,
        doc: AnnotationDocument::new(),
        tool: ToolKind::Rectangle,
        color: Rgba::new(242, 64, 64, 255),
        stroke_width: 3.0,
        draft: DraftGesture::None,
        pending_text_anchor: None,
        enter_annotate_after_select: true,
        ocr_on_select: false,
        qr_on_select: false,
        pin_on_finish: false,
        copy_on_finish: true,
        save_target: SaveTarget::None,
        ocr_lang: None,
        source_name: None,
        launch_pin_after_close: None,
        deferred_immediate_surface: None,
        outcome: None,
    })
}

#[test]
fn theme_helpers_enforce_scrim_polarity_alpha_clamps_radius_cap_and_locale_font_order() {
    let dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let light = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);

    let (_, _, _, dark_sel_a) = backdrop_scrim_rgba(&dark, false);
    let (_, _, _, dark_ann_a) = backdrop_scrim_rgba(&dark, true);
    let (_, _, _, light_sel_a) = backdrop_scrim_rgba(&light, false);
    let (_, _, _, light_ann_a) = backdrop_scrim_rgba(&light, true);
    assert!(dark_ann_a > dark_sel_a);
    assert!(light_ann_a > light_sel_a);
    assert!(dark_sel_a > light_sel_a);

    let mut dark_low = dark.clone();
    dark_low.elevation.osd_opacity = 0.1;
    dark_low.elevation.niri_blur_enabled = true;
    assert!((hud_glass_fill_alpha(&dark_low) - 0.76).abs() < 1e-9);

    let mut light_high = light.clone();
    light_high.elevation.osd_opacity = 1.5;
    light_high.elevation.niri_blur_enabled = false;
    assert!((hud_glass_fill_alpha(&light_high) - 0.96).abs() < 1e-9);

    let mut tall_radius = dark.clone();
    tall_radius.geometry.pill_radius_px = 999;
    assert!((hud_pill_radius(&tall_radius, 28.0) - 14.0).abs() < 1e-9);

    let ct_zh = CaptureTheme {
        theme: dark.clone(),
        locale: UiLocale::ZhCn,
    };
    let ct_en = CaptureTheme {
        theme: dark,
        locale: UiLocale::EnUs,
    };
    let zh_stack = capture_ui_font_stack(&ct_zh);
    let en_stack = capture_ui_font_stack(&ct_en);
    assert!(zh_stack.ends_with(", sans-serif"));
    assert!(en_stack.ends_with(", sans-serif"));
    assert!(capture_mono_font_stack(&ct_zh).ends_with(", monospace"));
}

#[test]
fn draw_overlay_frame_renders_selecting_annotating_and_standalone_edit_cleanly() -> Result<(), CaptureError> {
    let ct = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::EnUs,
    };
    let surface = ImageSurface::create(Format::ARgb32, 320, 200)?;
    let cr = Context::new(&surface)?;

    let mut selecting = sample_session_state(OverlayPhase::Selecting, false)?;
    selecting.draft = DraftGesture::Selecting {
        anchor: Point::new(20.0, 20.0),
        current: Point::new(140.0, 90.0),
        moved: true,
    };
    draw_overlay_frame(&cr, &selecting, &ct, 320.0, 200.0)?;

    let mut annotating = sample_session_state(OverlayPhase::Annotating, false)?;
    for tool in [
        ToolKind::Rectangle,
        ToolKind::Ellipse,
        ToolKind::Arrow,
        ToolKind::Pen,
        ToolKind::Highlighter,
        ToolKind::Callout,
        ToolKind::Pixelate,
        ToolKind::Blur,
    ] {
        annotating.draft = DraftGesture::DrawingShape {
            tool,
            start: Point::new(12.0, 14.0),
            current: Point::new(64.0, 48.0),
            points: vec![Point::new(12.0, 14.0), Point::new(36.0, 28.0), Point::new(64.0, 48.0)],
        };
        draw_overlay_frame(&cr, &annotating, &ct, 320.0, 200.0)?;
    }

    let standalone = sample_session_state(OverlayPhase::Annotating, true)?;
    draw_overlay_frame(&cr, &standalone, &ct, 320.0, 200.0)?;

    drop(cr);
    surface.flush();
    Ok(())
}

#[test]
fn handles_and_pills_tolerate_tiny_rects_and_narrow_widgets() -> Result<(), CaptureError> {
    let ct = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false),
        locale: UiLocale::ZhCn,
    };
    let surface = ImageSurface::create(Format::ARgb32, 160, 120)?;
    let cr = Context::new(&surface)?;
    let accent = Rgba::from_design_rgb(ct.theme.roles.accent);

    for profile in CornerProfile::ALL {
        draw_corner_handles(&cr, RectF::new(4.0, 4.0, 2.0, 2.0), accent, profile, false)?;
        draw_corner_handles(&cr, RectF::new(10.0, 10.0, 0.0, 0.0), accent, profile, true)?;
    }
    draw_hud_pill(&cr, -50.0, 12.0, 20.0, "120×80", &ct)?;
    draw_hud_pill(&cr, 999.0, 12.0, 80.0, "120×80", &ct)?;
    draw_centered_top_pill(&cr, 10.0, "提示", &ct)?;

    drop(cr);
    surface.flush();
    Ok(())
}

#[test]
fn render_guards_skip_non_finite_zero_and_negative_inputs() -> Result<(), CaptureError> {
    let mut ct = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::EnUs,
    };
    ct.theme.elevation.osd_opacity = f32::NAN;
    ct.theme.font_scale = f32::NAN;

    let surface = ImageSurface::create(Format::ARgb32, 64, 64)?;
    let cr = Context::new(&surface)?;
    let accent = Rgba::from_design_rgb(ct.theme.roles.accent);
    let st = sample_session_state(OverlayPhase::Selecting, false)?;

    draw_overlay_frame(&cr, &st, &ct, 0.0, 100.0)?;
    draw_overlay_frame(&cr, &st, &ct, f64::NAN, 100.0)?;
    draw_liquid_glass_specular_rim(&cr, 0.0, 0.0, -10.0, 20.0, 4.0, true)?;
    draw_liquid_glass_specular_rim(&cr, 0.0, 0.0, 20.0, f64::NAN, 4.0, false)?;
    draw_corner_handles(
        &cr,
        RectF::new(f64::NAN, 0.0, 10.0, 10.0),
        accent,
        CornerProfile::SoftTactile,
        true,
    )?;
    draw_corner_handles(
        &cr,
        RectF::new(0.0, 0.0, -5.0, 10.0),
        accent,
        CornerProfile::ArchitecturalCrisp,
        false,
    )?;
    draw_hud_pill(&cr, f64::NAN, f64::INFINITY, 120.0, "ok", &ct)?;
    draw_centered_top_pill(&cr, 0.0, "ok", &ct)?;
    let alpha = hud_glass_fill_alpha(&ct.theme);
    assert!(alpha.is_finite() && (0.76..=0.96).contains(&alpha));
    assert_eq!(hud_pill_radius(&ct.theme, f64::NAN), 0.0);

    drop(cr);
    surface.flush();
    Ok(())
}

#[test]
fn commit_selection_crop_guards_tiny_zero_and_non_finite_frames() -> Result<(), CaptureError> {
    let mut st = sample_session_state(OverlayPhase::Selecting, false)?;
    st.full_frame = Some(CapturedFrame {
        width: 2,
        height: 2,
        rgba: vec![128_u8; 2 * 2 * 4],
        logical_x: 0,
        logical_y: 0,
        logical_width: 2,
        logical_height: 2,
        scale: 1.0,
        output_name: Some("DP-1".into()),
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    });
    st.commit_selection_crop(RectF::new(-5.0, -5.0, 20.0, 20.0))?;
    assert_eq!(st.selection_local, RectF::new(0.0, 0.0, 2.0, 2.0));

    st.commit_selection_crop(RectF::new(f64::NAN, f64::INFINITY, f64::NAN, -1.0))?;
    assert_eq!(st.selection_local, RectF::new(0.0, 0.0, 2.0, 2.0));

    st.full_frame = Some(CapturedFrame {
        width: 0,
        height: 0,
        rgba: Vec::new(),
        logical_x: 0,
        logical_y: 0,
        logical_width: 0,
        logical_height: 0,
        scale: 1.0,
        output_name: Some("DP-1".into()),
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    });
    assert!(st.commit_selection_crop(RectF::new(0.0, 0.0, 10.0, 10.0)).is_err());
    Ok(())
}
