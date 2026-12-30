//! Unit tests for `canvas_render` submodules covering theme helper invariants, frame
//! composition across phases/modes, pixel smoke checks, non-finite/negative guards, Unicode
//! Bidi/control/whitespace PangoCairo resilience, and corner handle/pill edge cases.

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, UiLocale, default_preset, validate_single_language_copy,
};
use niridesk_wayland::{CapturedFrame, OutputTransform, ShmPixelFormat};

use crate::annotations::{AnnotationDocument, AnnotationShape, Point, Rgba, ToolKind};
use crate::cli::SaveTarget;
use crate::error::CaptureError;
use crate::niri_snap::{RectF, SnapGuides, SnapSolver, SnapTarget, SnapTargetKind};
use crate::theme::CaptureTheme;

use super::super::copy::selecting_mode_badge;
use super::super::state::{CaptureSessionState, DraftGesture, OverlayPhase};
use super::annotating::sanitize_draft_stroke_width;
use super::frame::draw_overlay_frame;
use super::handles::draw_corner_handles;
use super::pills::{draw_centered_top_pill, draw_hud_pill};
use super::theme_helpers::{
    backdrop_scrim_rgba, capture_mono_font_stack, capture_ui_font_stack,
    draw_liquid_glass_specular_rim, hud_glass_fill_alpha, hud_pill_radius,
};

/// 17 Unicode Bidi/invisible formatting characters.
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// 18 non-control non-ASCII Unicode `White_Space` characters (excluding ASCII space/controls).
const NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls() -> String {
    let mut s = String::with_capacity(65);
    for b in 0x00u8..=0x1Fu8 {
        s.push(b as char);
    }
    s.push(0x7Fu8 as char);
    for b in 0x80u8..=0x9Fu8 {
        s.push(char::from_u32(u32::from(b)).expect("valid C1 scalar"));
    }
    assert_eq!(s.chars().count(), 65);
    s
}

fn has_painted_pixel(surface: &mut ImageSurface) -> bool {
    surface.flush();
    surface
        .data()
        .expect("surface pixel data")
        .iter()
        .any(|&b| b != 0)
}

fn sample_frame(w: u32, h: u32, scale: f64) -> CapturedFrame {
    CapturedFrame {
        width: w,
        height: h,
        rgba: vec![110_u8; (w as usize) * (h as usize) * 4],
        logical_x: 0,
        logical_y: 0,
        logical_width: w,
        logical_height: h,
        scale,
        output_name: Some("DP-1".into()),
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    }
}

fn sample_session_state(
    phase: OverlayPhase,
    is_standalone_edit: bool,
) -> Result<CaptureSessionState, CaptureError> {
    let base_surface = ImageSurface::create(Format::ARgb32, 160, 100)?;
    let frame = sample_frame(160, 100, 1.0);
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
    })
}

#[test]
fn theme_helpers_enforce_scrim_polarity_alpha_clamps_radius_cap_and_locale_font_order() {
    let dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let light = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);

    let (dr, dg, db, dark_sel_a) = backdrop_scrim_rgba(&dark, false);
    let (_, _, _, dark_ann_a) = backdrop_scrim_rgba(&dark, true);
    let (lr, lg, lb, light_sel_a) = backdrop_scrim_rgba(&light, false);
    let (_, _, _, light_ann_a) = backdrop_scrim_rgba(&light, true);
    for c in [dr, dg, db, lr, lg, lb] {
        assert!(c.is_finite() && (0.0..=1.0).contains(&c));
    }
    assert!((dark_sel_a - 0.48).abs() < 1e-9);
    assert!((dark_ann_a - 0.62).abs() < 1e-9);
    assert!((light_sel_a - 0.34).abs() < 1e-9);
    assert!((light_ann_a - 0.46).abs() < 1e-9);

    // All 4 combinations of (mode, niri_blur_enabled) at baseline osd_opacity = 0.80.
    for (base, blur, expected) in [
        (&dark, true, 0.80),
        (&dark, false, 0.86),
        (&light, true, 0.84),
        (&light, false, 0.90),
    ] {
        let mut t = base.clone();
        t.elevation.osd_opacity = 0.80;
        t.elevation.niri_blur_enabled = blur;
        assert!((hud_glass_fill_alpha(&t) - expected).abs() < 1e-6);
    }

    // Extreme and non-finite osd_opacity values must saturate cleanly into [0.76, 0.96].
    for (raw, blur, expected) in [
        (-1.0_f32, true, 0.76),
        (0.1, true, 0.76),
        (f32::NEG_INFINITY, true, 0.85), // non-finite falls back to 0.85
        (f32::NAN, true, 0.85),
        (f32::INFINITY, false, 0.91), // non-finite base 0.85 + blur_lift 0.06
        (1.5, false, 0.96),
        (f32::MAX, false, 0.96),
    ] {
        let mut t = dark.clone();
        t.elevation.osd_opacity = raw;
        t.elevation.niri_blur_enabled = blur;
        let a = hud_glass_fill_alpha(&t);
        assert!(a.is_finite() && (0.76..=0.96).contains(&a));
        assert!((a - expected).abs() < 1e-6, "raw={raw} blur={blur} got={a} expected={expected}");
    }

    // Pill radius edge cases.
    let mut r_zero = dark.clone();
    r_zero.geometry.pill_radius_px = 0;
    assert_eq!(hud_pill_radius(&r_zero, 28.0), 0.0);

    let mut r_normal = dark.clone();
    r_normal.geometry.pill_radius_px = 8;
    assert!((hud_pill_radius(&r_normal, 28.0) - 8.0).abs() < 1e-9);

    let mut tall_radius = dark.clone();
    tall_radius.geometry.pill_radius_px = 999;
    assert!((hud_pill_radius(&tall_radius, 28.0) - 14.0).abs() < 1e-9);
    assert_eq!(hud_pill_radius(&tall_radius, 0.0), 0.0);
    assert_eq!(hud_pill_radius(&tall_radius, -10.0), 0.0);
    assert_eq!(hud_pill_radius(&tall_radius, f64::NAN), 0.0);
    assert_eq!(hud_pill_radius(&tall_radius, f64::NEG_INFINITY), 0.0);
    // Non-finite `box_h` (including +INFINITY) conservatively collapses to `0.0`.
    assert_eq!(hud_pill_radius(&r_normal, f64::INFINITY), 0.0);

    // Locale-first UI font ordering and mono stack ordering.
    let ct_zh = CaptureTheme { theme: dark.clone(), locale: UiLocale::ZhCn };
    let ct_en = CaptureTheme { theme: dark.clone(), locale: UiLocale::EnUs };
    let zh_stack = capture_ui_font_stack(&ct_zh);
    let en_stack = capture_ui_font_stack(&ct_en);
    assert!(zh_stack.starts_with(&dark.cjk_fallback_family));
    assert!(en_stack.starts_with(&dark.ui_sans_family));
    assert!(zh_stack.ends_with(", sans-serif"));
    assert!(en_stack.ends_with(", sans-serif"));
    let mono_stack = capture_mono_font_stack(&ct_zh);
    assert!(mono_stack.starts_with(&dark.mono_family));
    assert!(mono_stack.ends_with(", monospace"));
}

#[test]
fn specular_rim_and_handles_pixel_smoke_and_non_finite_matrix() -> Result<(), CaptureError> {
    let ct = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::EnUs,
    };
    let accent = Rgba::from_design_rgb(ct.theme.roles.accent);

    // Valid specular rims paint pixels in both polarities and tolerate negative radius / sub-1px boxes.
    for dark in [true, false] {
        let mut s = ImageSurface::create(Format::ARgb32, 40, 24)?;
        let cr = Context::new(&s)?;
        draw_liquid_glass_specular_rim(&cr, 2.0, 2.0, 32.0, 16.0, 8.0, dark)?;
        draw_liquid_glass_specular_rim(&cr, 0.0, 0.0, 0.5, 0.5, -4.0, dark)?;
        drop(cr);
        assert!(has_painted_pixel(&mut s));
    }

    // Invalid specular rim inputs must be strict no-ops.
    let mut noop_rim = ImageSurface::create(Format::ARgb32, 32, 32)?;
    let cr = Context::new(&noop_rim)?;
    for (x, y, w, h, rad) in [
        (0.0, 0.0, 0.0, 20.0, 4.0),
        (0.0, 0.0, 20.0, 0.0, 4.0),
        (0.0, 0.0, -10.0, 20.0, 4.0),
        (f64::NAN, 0.0, 20.0, 20.0, 4.0),
        (0.0, f64::INFINITY, 20.0, 20.0, 4.0),
        (0.0, 0.0, 20.0, f64::NAN, 4.0),
        (0.0, 0.0, 20.0, 20.0, f64::NEG_INFINITY),
    ] {
        draw_liquid_glass_specular_rim(&cr, x, y, w, h, rad, true)?;
    }
    drop(cr);
    assert!(!has_painted_pixel(&mut noop_rim));

    // All CornerProfile variants × polarities × tiny/normal/huge rects.
    for profile in CornerProfile::ALL {
        for is_dark in [true, false] {
            let mut s = ImageSurface::create(Format::ARgb32, 160, 120)?;
            let cr = Context::new(&s)?;
            draw_corner_handles(&cr, RectF::new(4.0, 4.0, 2.0, 2.0), accent, profile, is_dark)?;
            draw_corner_handles(&cr, RectF::new(10.0, 10.0, 0.0, 0.0), accent, profile, is_dark)?;
            draw_corner_handles(&cr, RectF::new(20.0, 20.0, 100.0, 70.0), accent, profile, is_dark)?;
            draw_corner_handles(&cr, RectF::new(-50.0, -50.0, 10_000.0, 10_000.0), accent, profile, is_dark)?;
            drop(cr);
            assert!(has_painted_pixel(&mut s));
        }
    }

    // Invalid handle rects must be strict no-ops.
    let mut noop_handles = ImageSurface::create(Format::ARgb32, 64, 64)?;
    let cr = Context::new(&noop_handles)?;
    for rect in [
        RectF::new(f64::NAN, 0.0, 10.0, 10.0),
        RectF::new(0.0, f64::INFINITY, 10.0, 10.0),
        RectF::new(0.0, 0.0, -5.0, 10.0),
        RectF::new(0.0, 0.0, 10.0, f64::NEG_INFINITY),
    ] {
        draw_corner_handles(&cr, rect, accent, CornerProfile::ArchitecturalCrisp, false)?;
    }
    drop(cr);
    assert!(!has_painted_pixel(&mut noop_handles));
    Ok(())
}

#[test]
fn pills_handle_unicode_bidi_controls_non_control_ws_and_extreme_scales() -> Result<(), CaptureError> {
    for ch in NON_CONTROL_UNICODE_WS {
        assert!(ch.is_whitespace() && !ch.is_control(), "expected non-control WS: U+{:04X}", ch as u32);
    }
    let mut hostile = String::from("120×80 ");
    hostile.extend(BIDI_CHARS);
    // All 65 C0+DEL+C1 controls including interior NUL ('\0') must be safe for HUD pills.
    hostile.push_str(&all_c0_c1_controls());
    hostile.extend(NON_CONTROL_UNICODE_WS);
    hostile.push_str(" 截图");

    let surface = ImageSurface::create(Format::ARgb32, 240, 120)?;
    let cr = Context::new(&surface)?;

    for (mode, locale) in [
        (ColorMode::Dark, UiLocale::ZhCn),
        (ColorMode::Light, UiLocale::EnUs),
    ] {
        for font_scale in [0.0_f32, 0.5, 1.0, 5.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
            theme.font_scale = font_scale;
            theme.geometry.border_width_px = 0;
            let ct = CaptureTheme { theme, locale };
            for text in ["", "ok", "1920×1080", hostile.as_str()] {
                draw_hud_pill(&cr, -500.0, 12.0, 20.0, text, &ct)?;
                draw_hud_pill(&cr, f64::NAN, 12.0, 200.0, text, &ct)?;
                draw_hud_pill(&cr, f64::INFINITY, 12.0, 1.0, text, &ct)?;
                draw_centered_top_pill(&cr, 12.0, text, &ct)?;
                draw_centered_top_pill(&cr, 220.0, text, &ct)?;
            }
        }
    }
    drop(cr);
    surface.flush();

    // Non-finite or non-positive widget_w / y must early-return without painting anything.
    let ct = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::EnUs,
    };
    let mut noop_pill = ImageSurface::create(Format::ARgb32, 64, 64)?;
    let cr = Context::new(&noop_pill)?;
    for w in [0.0, -20.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        draw_hud_pill(&cr, 10.0, 10.0, w, "ok", &ct)?;
        draw_centered_top_pill(&cr, w, "ok", &ct)?;
    }
    for y in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        draw_hud_pill(&cr, 10.0, y, 120.0, "ok", &ct)?;
    }
    drop(cr);
    assert!(!has_painted_pixel(&mut noop_pill));

    // Interior NUL regression: both HUD pill entrypoints strip `\0` and paint cleanly.
    let mut nul_pill = ImageSurface::create(Format::ARgb32, 240, 80)?;
    let nul_cr = Context::new(&nul_pill)?;
    for text in ["a\0b", "\0", "\0\0\0", "win\0title"] {
        draw_hud_pill(&nul_cr, 10.0, 10.0, 220.0, text, &ct)?;
        draw_centered_top_pill(&nul_cr, 220.0, text, &ct)?;
    }
    assert_eq!(nul_cr.status(), Ok(()));
    drop(nul_cr);
    assert!(has_painted_pixel(&mut nul_pill));
    Ok(())
}

#[test]
fn draw_overlay_frame_renders_selecting_annotating_and_standalone_edit_cleanly() -> Result<(), CaptureError> {
    let ct = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::EnUs,
    };
    let surface = ImageSurface::create(Format::ARgb32, 320, 200)?;
    let cr = Context::new(&surface)?;

    // Selecting with mixed finite / non-finite laser guides, hovered target, HiDPI/invalid scale.
    let mut selecting = sample_session_state(OverlayPhase::Selecting, false)?;
    selecting.active_guides = SnapGuides {
        vertical_x: vec![40.0, f64::NAN, f64::INFINITY],
        horizontal_y: vec![30.0, f64::NEG_INFINITY],
    };
    selecting.hovered_target = Some(SnapTarget {
        id: "win-1".into(),
        kind: SnapTargetKind::TiledWindow,
        label: "Terminal".into(),
        app_id: Some("alacritty".into()),
        output_name: Some("DP-1".into()),
        rect: RectF::new(10.0, 10.0, 100.0, 60.0),
        is_focused: true,
    });
    selecting.ocr_on_select = true;
    selecting.enter_annotate_after_select = false;
    draw_overlay_frame(&cr, &selecting, &ct, 320.0, 200.0)?;

    for scale in [0.0, 2.0, -2.0, f64::NAN, f64::INFINITY] {
        selecting.full_frame = Some(sample_frame(160, 100, scale));
        selecting.draft = DraftGesture::Selecting {
            anchor: Point::new(20.0, 20.0),
            current: Point::new(140.0, 90.0),
            moved: true,
        };
        draw_overlay_frame(&cr, &selecting, &ct, 320.0, 200.0)?;
    }

    // Selecting with missing frame and cursor.
    selecting.full_frame = None;
    selecting.full_surface = None;
    selecting.cursor = None;
    selecting.hovered_target = None;
    selecting.draft = DraftGesture::None;
    draw_overlay_frame(&cr, &selecting, &ct, 320.0, 200.0)?;

    // Annotating with committed selected shape, redacted surface cache, and ALL ToolKind drafts.
    let mut annotating = sample_session_state(OverlayPhase::Annotating, false)?;
    annotating.cached_redacted_surface = Some(ImageSurface::create(Format::ARgb32, 120, 72)?);
    annotating.doc.push(AnnotationShape::Rectangle {
        rect: RectF::new(10.0, 10.0, 40.0, 30.0),
        color: Rgba::new(255, 0, 0, 255),
        stroke_width: 2.0,
        filled: false,
    });
    annotating.doc.select(Some(0));

    // `safe_stroke` sanitizes NaN/±Inf/non-positive/extreme widths for all draft tools.
    assert_eq!(sanitize_draft_stroke_width(f64::NAN), 4.0);
    assert_eq!(sanitize_draft_stroke_width(f64::INFINITY), 4.0);
    assert_eq!(sanitize_draft_stroke_width(f64::NEG_INFINITY), 4.0);
    assert_eq!(sanitize_draft_stroke_width(-5.0), 0.5);
    assert_eq!(sanitize_draft_stroke_width(0.0), 0.5);
    assert_eq!(sanitize_draft_stroke_width(4.0), 4.0);
    assert_eq!(sanitize_draft_stroke_width(1e9), 64.0);
    assert_eq!(sanitize_draft_stroke_width(f64::MAX), 64.0);

    for tool in [
        ToolKind::Select,
        ToolKind::Text,
        ToolKind::Rectangle,
        ToolKind::Ellipse,
        ToolKind::Arrow,
        ToolKind::Pen,
        ToolKind::Highlighter,
        ToolKind::Callout,
        ToolKind::Pixelate,
        ToolKind::Blur,
    ] {
        for bad_stroke in [f64::NAN, -5.0, 0.0, f64::INFINITY, 1e9, f64::MAX] {
            for end in [Point::new(16.0, 16.0), Point::new(64.0, 48.0)] {
                annotating.stroke_width = bad_stroke;
                annotating.draft = DraftGesture::DrawingShape {
                    tool,
                    start: Point::new(12.0, 14.0),
                    current: end,
                    points: if matches!(tool, ToolKind::Pen | ToolKind::Highlighter) {
                        vec![Point::new(12.0, 14.0), Point::new(36.0, 28.0), end]
                    } else {
                        Vec::new()
                    },
                };
                draw_overlay_frame(&cr, &annotating, &ct, 320.0, 200.0)?;
            }
        }
    }
    assert_eq!(cr.status(), Ok(()));

    // Annotating with missing base surfaces and non-finite selection cutout.
    annotating.cached_redacted_surface = None;
    annotating.crop_base_surface = None;
    annotating.selection_local = RectF::new(f64::NAN, 0.0, -10.0, 20.0);
    draw_overlay_frame(&cr, &annotating, &ct, 320.0, 200.0)?;

    // Standalone edit mode in Dark and Light polarities.
    let standalone = sample_session_state(OverlayPhase::Annotating, true)?;
    draw_overlay_frame(&cr, &standalone, &ct, 320.0, 200.0)?;
    let ct_light = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false),
        locale: UiLocale::ZhCn,
    };
    draw_overlay_frame(&cr, &standalone, &ct_light, 320.0, 200.0)?;

    drop(cr);
    surface.flush();
    Ok(())
}

#[test]
fn render_guards_skip_non_finite_zero_and_negative_frame_bounds() -> Result<(), CaptureError> {
    let ct = CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::EnUs,
    };
    let st = sample_session_state(OverlayPhase::Selecting, false)?;
    let mut surface = ImageSurface::create(Format::ARgb32, 64, 64)?;
    let cr = Context::new(&surface)?;
    for (w, h) in [
        (0.0, 100.0),
        (100.0, 0.0),
        (-10.0, 100.0),
        (f64::NAN, 100.0),
        (100.0, f64::INFINITY),
        (f64::NEG_INFINITY, 100.0),
    ] {
        draw_overlay_frame(&cr, &st, &ct, w, h)?;
    }
    drop(cr);
    assert!(!has_painted_pixel(&mut surface));
    Ok(())
}

#[test]
fn overlay_mode_badges_pass_single_language_copy_check() {
    for locale in UiLocale::ALL {
        for enter_annotate in [false, true] {
            for ocr_on_select in [false, true] {
                let badge = selecting_mode_badge(locale, enter_annotate, ocr_on_select);
                assert_eq!(validate_single_language_copy(locale, badge), Ok(()));
                assert!(!badge.chars().any(|c| BIDI_CHARS.contains(&c)));
            }
        }
    }
}

#[test]
fn commit_selection_crop_guards_tiny_zero_missing_and_non_finite_frames() -> Result<(), CaptureError> {
    let mut st = sample_session_state(OverlayPhase::Selecting, false)?;
    st.full_frame = Some(sample_frame(20, 16, 1.0));
    st.commit_selection_crop(RectF::new(4.0, 2.0, 10.0, 8.0))?;
    assert_eq!(st.selection_local, RectF::new(4.0, 2.0, 10.0, 8.0));
    let crop = st.crop_base_surface.as_ref().expect("cropped surface");
    assert_eq!((crop.width(), crop.height()), (10, 8));

    st.full_frame = Some(sample_frame(2, 2, 1.0));
    st.commit_selection_crop(RectF::new(-5.0, -5.0, 20.0, 20.0))?;
    assert_eq!(st.selection_local, RectF::new(0.0, 0.0, 2.0, 2.0));

    st.commit_selection_crop(RectF::new(f64::NAN, f64::INFINITY, f64::NAN, -1.0))?;
    assert_eq!(st.selection_local, RectF::new(0.0, 0.0, 2.0, 2.0));

    st.full_frame = Some(sample_frame(0, 0, 1.0));
    assert!(st.commit_selection_crop(RectF::new(0.0, 0.0, 10.0, 10.0)).is_err());

    st.full_frame = None;
    assert!(st.commit_selection_crop(RectF::new(0.0, 0.0, 10.0, 10.0)).is_err());
    Ok(())
}
