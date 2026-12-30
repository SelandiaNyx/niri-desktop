//! Unit tests for `niridesk_capture::overlay` (copy purity, Bidi/control edge cases, scrim
//! polarity, session state geometry/DPI/redaction cache, magnifier loupe, and handle/pill guards).

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, UiLocale, default_preset, validate_single_language_copy,
};
use niridesk_wayland::{CapturedFrame, OutputTransform, ShmPixelFormat};

use super::LAYER_SHELL_NAMESPACE;
use super::canvas_render::{
    backdrop_scrim_rgba, draw_centered_top_pill, draw_corner_handles, draw_hud_pill,
};
use super::copy::*;
use super::magnifier::draw_magnifier_loupe;
use super::state::{
    CaptureSessionState, DraftGesture, OverlayPhase, compute_live_selection_rect,
};
use crate::annotations::{AnnotationDocument, Point, Rgba, ToolKind};
use crate::cli::SaveTarget;
use crate::error::CaptureError;
use crate::niri_snap::{RectF, SnapGuides, SnapSolver, SnapTarget, SnapTargetKind};
use crate::sanitize::{BIDI_ALL_17, is_bidi_or_invisible_format};
use crate::theme::CaptureTheme;

type TestResult = Result<(), CaptureError>;
type HudLabelCase<'a> = (&'a str, u32, u32, u32, u32);

const UNICODE_WHITESPACE: [char; 11] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(LAYER_SHELL_NAMESPACE.len() == 16);
    assert!(BIDI_ALL_17.len() == 50); // U+061C (2 bytes) + 16 * 3-byte BMP scalars
    assert!(is_bidi_or_invisible_format('\u{061C}'));
    assert!(is_bidi_or_invisible_format('\u{202E}'));
    assert!(is_bidi_or_invisible_format('\u{2066}'));
    assert!(is_bidi_or_invisible_format('\u{FEFF}'));
    assert!(!is_bidi_or_invisible_format(' '));
    assert!(!is_bidi_or_invisible_format('\x00'));
    assert!(ToolKind::ALL.len() == 10);
    assert!(UiLocale::ALL.len() == 2);
};

fn make_frame(w: u32, h: u32, rgba: Vec<u8>) -> CapturedFrame {
    CapturedFrame {
        width: w,
        height: h,
        rgba,
        logical_x: 0,
        logical_y: 0,
        logical_width: w,
        logical_height: h,
        scale: 1.0,
        output_name: Some("OUT-1".into()),
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    }
}

fn make_session(
    phase: OverlayPhase,
    is_standalone_edit: bool,
    full_frame: Option<CapturedFrame>,
    crop_base_surface: Option<ImageSurface>,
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
        selection_local: RectF::new(10.0, 20.0, 120.0, 80.0),
        selection_global: None,
        crop_base_surface,
        cached_redacted_surface: None,
        doc: AnnotationDocument::new(),
        tool: ToolKind::Rectangle,
        color: Rgba::rgb(64, 160, 255),
        stroke_width: 4.0,
        draft: DraftGesture::None,
        pending_text_anchor: None,
        enter_annotate_after_select: false,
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

fn make_theme(mode: ColorMode, locale: UiLocale, font_scale: f32) -> CaptureTheme {
    let mut theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
    theme.font_scale = font_scale;
    CaptureTheme { theme, locale }
}

#[test]
fn every_capture_ui_string_passes_strict_single_language_copy_validator() {
    for locale in UiLocale::ALL {
        let collected = collect_capture_ui_copy(locale);
        assert!(!collected.is_empty());
        for copy in collected {
            assert_eq!(
                validate_single_language_copy(locale, &copy),
                Ok(()),
                "capture UI string {copy:?} violated strict {locale:?} single-language policy"
            );
        }
        // Check all 4 (annotate, ocr) combinations including (true, true) precedence.
        for (annotate, ocr) in [(false, false), (true, false), (false, true), (true, true)] {
            let badge = selecting_mode_badge(locale, annotate, ocr);
            assert_eq!(validate_single_language_copy(locale, badge), Ok(()));
        }
        assert_eq!(
            selecting_mode_badge(locale, true, true),
            selecting_mode_badge(locale, true, false)
        );
        assert_ne!(
            selecting_mode_badge(locale, true, false),
            selecting_mode_badge(locale, false, true)
        );
    }
}

#[test]
fn copy_edit_window_title_and_selection_hud_edge_cases() {
    assert_eq!(edit_window_title(UiLocale::ZhCn, None), "NiriDesk 截图编辑");
    assert_eq!(
        edit_window_title(UiLocale::EnUs, None),
        "NiriDesk Capture — Edit"
    );
    for blank in ["", "   ", "\t\r\n", "\u{00A0}\u{3000}"] {
        assert_eq!(
            edit_window_title(UiLocale::ZhCn, Some(blank)),
            "NiriDesk 截图编辑"
        );
        assert_eq!(
            edit_window_title(UiLocale::EnUs, Some(blank)),
            "NiriDesk Capture — Edit"
        );
    }
    assert_eq!(
        edit_window_title(UiLocale::ZhCn, Some("shot-汉.png")),
        "NiriDesk 截图编辑 — shot-汉.png"
    );
    assert_eq!(
        edit_window_title(UiLocale::EnUs, Some("shot-1.png")),
        "NiriDesk Capture — shot-1.png"
    );

    // Bidi/control chars are stripped and Bidi/control-only filenames fall back cleanly.
    let bidi_name = "invoice\u{202E}gnp.exe\x07";
    assert_eq!(
        edit_window_title(UiLocale::EnUs, Some(bidi_name)),
        "NiriDesk Capture — invoicegnp.exe"
    );
    assert_eq!(
        edit_window_title(UiLocale::ZhCn, Some(BIDI_ALL_17)),
        "NiriDesk 截图编辑"
    );
    assert_eq!(
        edit_window_title(UiLocale::EnUs, Some("\x00\x07\x1b\u{009B}")),
        "NiriDesk Capture — Edit"
    );

    assert_eq!(
        format_selection_hud_text(None, 0, 0, 0, 0),
        "0×0 (0×0px)"
    );
    assert_eq!(
        format_selection_hud_text(None, u32::MAX, 1, u32::MAX, 2),
        format!("{}×1 ({}×2px)", u32::MAX, u32::MAX)
    );

    // Truncation operates on Unicode scalar values (never slices mid-UTF-8).
    let hud_cases: [HudLabelCase<'_>; 3] = [
        ("a", 10, 10, 20, 20),
        ("汉", 10, 10, 20, 20),
        ("🦀", 10, 10, 20, 20),
    ];
    for (unit, lw, lh, pw, ph) in hud_cases {
        let long = unit.repeat(40);
        let formatted = format_selection_hud_text(Some(&long), lw, lh, pw, ph);
        let expected_prefix = unit.repeat(28);
        assert_eq!(formatted, format!("{expected_prefix} · {pw}×{ph}px"));
    }

    // Empty/noise-only `hovered_label` omits separator; Bidi/controls are stripped & whitespace collapsed.
    assert_eq!(format_selection_hud_text(Some(""), 10, 10, 10, 10), "10×10 (10×10px)");
    assert_eq!(
        format_selection_hud_text(Some(&format!("  \n\x07{BIDI_ALL_17} ")), 10, 10, 10, 10),
        "10×10 (10×10px)"
    );
    assert_eq!(
        format_selection_hud_text(Some("  foo\t\n\u{3000}bar  "), 100, 50, 200, 100),
        "foo bar · 200×100px"
    );
    let dirty_label = format!("win\u{202E}\x07\n{}", BIDI_ALL_17);
    assert_eq!(
        format_selection_hud_text(Some(&dirty_label), 100, 50, 200, 100),
        "win · 200×100px"
    );
    assert_eq!(
        format_selection_hud_text(Some(&format!("{} b", "a".repeat(27))), 10, 10, 20, 20),
        format!("{} · 20×20px", "a".repeat(27))
    );
}

#[test]
fn copy_ocr_formatters_cover_all_error_variants_and_note_unsanitized_en_paths() {
    let known = [
        ("chi_sim+eng", "中英双语", "Chinese + English"),
        ("chi_sim", "简体中文", "Simplified Chinese"),
        ("chi_tra", "繁体中文", "Traditional Chinese"),
        ("eng", "英文", "English"),
        ("jpn", "日文", "Japanese"),
    ];
    for (raw, zh, en) in known {
        let padded = format!("\u{00A0} {raw} \t\r\n");
        assert_eq!(format_ocr_language_label(&padded, UiLocale::ZhCn), zh);
        assert_eq!(format_ocr_language_label(&padded, UiLocale::EnUs), en);
    }
    assert_eq!(format_ocr_language_label("   ", UiLocale::ZhCn), "自动语言");
    assert_eq!(format_ocr_language_label("   ", UiLocale::EnUs), "Auto");
    assert_eq!(format_ocr_language_label("deu", UiLocale::ZhCn), "自动语言");
    assert_eq!(format_ocr_language_label("deu", UiLocale::EnUs), "deu");

    // In `EnUs`, unknown `lang_spec` values are stripped of Bidi/controls and capped cleanly,
    // and `format_ocr_result_toast` inherits the sanitized label.
    let hostile_lang = "deu\u{202E}\x07\u{009B}";
    assert_eq!(format_ocr_language_label(hostile_lang, UiLocale::EnUs), "deu");
    assert_eq!(format_ocr_language_label(BIDI_ALL_17, UiLocale::EnUs), "Auto");
    assert_eq!(
        format_ocr_result_toast(UiLocale::EnUs, 3, hostile_lang, true),
        "OCR copied 3 chars (deu)"
    );

    for locale in UiLocale::ALL {
        for (count, copied) in [(0, false), (0, true), (1, true), (usize::MAX, false)] {
            let msg = format_ocr_result_toast(locale, count, "jpn", copied);
            assert_eq!(validate_single_language_copy(locale, &msg), Ok(()));
        }
        assert_eq!(
            validate_single_language_copy(locale, format_ocr_render_error_toast(locale)),
            Ok(())
        );
    }

    let errors = [
        CaptureError::MissingTool("tesseract".into()),
        CaptureError::MissingTool("wl-copy".into()),
        CaptureError::MissingTool("untrusted\u{202E}\x07bin".into()),
        CaptureError::CommandFailed("exit 127".into()),
        CaptureError::Io(std::io::Error::other("io fail")),
        CaptureError::Image("bad png".into()),
        CaptureError::Cairo(cairo::Error::InvalidSize),
        CaptureError::Cancelled,
        CaptureError::Cli("bad flag".into()),
        CaptureError::NoFocusedWindow,
        CaptureError::NoDisplay,
        CaptureError::SelfTest("boom".into()),
    ];
    for err in &errors {
        let zh_msg = format_ocr_error_toast(UiLocale::ZhCn, err);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh_msg), Ok(()));
        assert!(!zh_msg.contains('\u{202E}') && !zh_msg.contains('\x07'));
    }

    // In `EnUs`, `MissingTool` and fallback `Display` errors strip Bidi/control chars cleanly.
    let en_untrusted = format_ocr_error_toast(
        UiLocale::EnUs,
        &CaptureError::MissingTool("evil\u{202E}\x07bin".into()),
    );
    assert_eq!(en_untrusted, "Missing required tool: evilbin");
    assert_eq!(
        format_ocr_error_toast(UiLocale::EnUs, &CaptureError::MissingTool(BIDI_ALL_17.into())),
        "Missing required system tool"
    );
    let en_fallback = format_ocr_error_toast(
        UiLocale::EnUs,
        &CaptureError::Cli("bad\u{2066}\x1bflag".into()),
    );
    assert_eq!(en_fallback, "OCR error: invalid CLI arguments: badflag");
}

#[test]
fn canonical_bidi_controls_and_unicode_whitespace_sanity() {
    let bidi_chars: Vec<char> = BIDI_ALL_17.chars().collect();
    assert_eq!(bidi_chars.len(), 17);
    for ch in bidi_chars {
        assert!(is_bidi_or_invisible_format(ch), "missing U+{:04X}", ch as u32);
    }

    let mut c0_del_c1_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        c0_del_c1_count += 1;
        assert!(ch.is_control(), "expected U+{:04X} to be control", ch as u32);
        assert!(
            !is_bidi_or_invisible_format(ch),
            "control U+{:04X} must not be classified as Bidi format",
            ch as u32
        );
    }
    assert_eq!(c0_del_c1_count, 65);

    for ws in UNICODE_WHITESPACE {
        assert!(ws.is_whitespace());
        assert!(!is_bidi_or_invisible_format(ws));
    }
}

#[test]
fn overlay_state_geometry_dpi_and_standalone_edit_mapping() -> TestResult {
    // Standalone edit without base surface clamps zero/negative/NaN widget dims to >= 1.0.
    let no_surf = make_session(OverlayPhase::Annotating, true, None, None);
    assert_eq!(no_surf.current_canvas_rect(0.0, -20.0), RectF::new(0.0, 0.0, 1.0, 1.0));
    assert_eq!(
        no_surf.current_canvas_rect(f64::NAN, f64::NAN),
        RectF::new(0.0, 0.0, 1.0, 1.0)
    );
    assert_eq!(
        no_surf.current_canvas_rect(f64::INFINITY, f64::NEG_INFINITY),
        RectF::new(0.0, 0.0, 1.0, 1.0)
    );
    assert_eq!(no_surf.logical_doc_size(), (120.0, 80.0));

    // Small standalone image never upscales above 1.0 and centers inside asymmetric chrome pads.
    let small = ImageSurface::create(Format::ARgb32, 100, 80)?;
    let st_small = make_session(OverlayPhase::Annotating, true, None, Some(small));
    let rect_small = st_small.current_canvas_rect(800.0, 600.0);
    assert_eq!(rect_small, RectF::new(350.0, 228.0, 100.0, 80.0));
    assert_eq!(st_small.logical_doc_size(), (100.0, 80.0));
    assert_eq!(
        st_small.widget_to_doc_point(Point::new(350.0, 228.0), 800.0, 600.0),
        Point::new(0.0, 0.0)
    );
    assert_eq!(
        st_small.widget_to_doc_point(Point::new(450.0, 308.0), 800.0, 600.0),
        Point::new(100.0, 80.0)
    );
    assert_eq!(
        st_small.widget_to_doc_point(Point::new(-50.0, 999.0), 800.0, 600.0),
        Point::new(0.0, 80.0)
    );

    // Oversized standalone image scales down preserving aspect ratio inside min 64x64 viewport.
    let big = ImageSurface::create(Format::ARgb32, 400, 200)?;
    let st_big = make_session(OverlayPhase::Annotating, true, None, Some(big));
    let rect_big = st_big.current_canvas_rect(100.0, 100.0);
    assert!((rect_big.width - 64.0).abs() < 1e-9);
    assert!((rect_big.height - 32.0).abs() < 1e-9);
    assert!((rect_big.x - 18.0).abs() < 1e-9);
    assert!((rect_big.y - 36.0).abs() < 1e-9);
    assert_eq!(
        st_big.widget_to_doc_point(Point::new(50.0, 52.0), 100.0, 100.0),
        Point::new(200.0, 100.0)
    );

    // Non-finite `widget_w`/`widget_h` fall back to 0.0 so `canvas` stays completely finite.
    for (w, h) in [
        (f64::NAN, f64::NAN),
        (f64::INFINITY, f64::NEG_INFINITY),
        (f64::NEG_INFINITY, f64::INFINITY),
    ] {
        let non_finite_rect = st_big.current_canvas_rect(w, h);
        assert!(non_finite_rect.x.is_finite() && non_finite_rect.y.is_finite());
        assert_eq!(non_finite_rect, RectF::new(-32.0, 36.0, 64.0, 32.0));
    }

    // Region mode returns `selection_local` verbatim and clamps logical_doc_size to >= 1.0.
    let mut region = make_session(OverlayPhase::Annotating, false, None, None);
    region.selection_local = RectF::new(5.0, 6.0, 0.0, -3.0);
    assert_eq!(region.current_canvas_rect(500.0, 400.0), RectF::new(5.0, 6.0, 0.0, -3.0));
    assert_eq!(region.logical_doc_size(), (1.0, 1.0));
    Ok(())
}

#[test]
fn commit_selection_crop_hidpi_negative_origin_and_redaction_cache() -> TestResult {
    // Missing frame errors cleanly.
    let mut missing = make_session(OverlayPhase::Selecting, false, None, None);
    assert!(matches!(
        missing.commit_selection_crop(RectF::new(0.0, 0.0, 10.0, 10.0)),
        Err(CaptureError::Image(_))
    ));

    // Negative multi-monitor origin with 2.0x HiDPI scaling.
    let mut hidpi = make_frame(400, 240, vec![80_u8; 400 * 240 * 4]);
    hidpi.logical_x = -1920;
    hidpi.logical_y = -1080;
    hidpi.logical_width = 200;
    hidpi.logical_height = 120;
    hidpi.scale = 2.0;

    let mut st = make_session(OverlayPhase::Selecting, false, Some(hidpi), None);
    st.commit_selection_crop(RectF::new(10.0, 20.0, 50.0, 30.0))?;
    assert_eq!(st.selection_local, RectF::new(10.0, 20.0, 50.0, 30.0));
    let global = st.selection_global.expect("selection_global populated");
    assert_eq!((global.x, global.y, global.width, global.height), (-1910, -1060, 50, 30));
    let crop = st.crop_base_surface.as_ref().expect("crop_base_surface populated");
    assert_eq!((crop.width(), crop.height()), (100, 60));

    // Fractional 1.5x HiDPI scaling & tiny-rect 4px minimum clamp.
    if let Some(ref mut f) = st.full_frame {
        f.width = 300;
        f.height = 180;
        f.rgba = vec![64_u8; 300 * 180 * 4];
        f.scale = 1.5;
    }
    st.commit_selection_crop(RectF::new(10.0, 10.0, 0.5, 0.5))?;
    assert_eq!(st.selection_local, RectF::new(10.0, 10.0, 4.0, 4.0));

    // Width/height clamp to remaining extent so `selection_local` never crosses right/bottom edge.
    st.commit_selection_crop(RectF::new(190.0, 110.0, 200.0, 120.0))?;
    assert_eq!(st.selection_local, RectF::new(190.0, 110.0, 10.0, 10.0));
    st.commit_selection_crop(RectF::new(199.0, 119.0, 50.0, 50.0))?;
    assert_eq!(st.selection_local, RectF::new(199.0, 119.0, 1.0, 1.0));

    // Non-finite coords fall back safely to (0, 0, max_w, max_h).
    st.commit_selection_crop(RectF::new(f64::NAN, f64::NEG_INFINITY, f64::INFINITY, f64::NAN))?;
    assert_eq!(st.selection_local, RectF::new(0.0, 0.0, 200.0, 120.0));

    // Redaction cache lifecycle: Pixelate/Blur draft populates cache; other draft clears it.
    st.draft = DraftGesture::DrawingShape {
        tool: ToolKind::Pixelate,
        start: Point::new(4.0, 4.0),
        current: Point::new(36.0, 28.0),
        points: Vec::new(),
    };
    st.rebuild_redacted_cache();
    assert!(st.cached_redacted_surface.is_some());

    st.draft = DraftGesture::DrawingShape {
        tool: ToolKind::Blur,
        start: Point::new(8.0, 8.0),
        current: Point::new(40.0, 32.0),
        points: Vec::new(),
    };
    st.rebuild_redacted_cache();
    assert!(st.cached_redacted_surface.is_some());

    st.draft = DraftGesture::DrawingShape {
        tool: ToolKind::Rectangle,
        start: Point::new(8.0, 8.0),
        current: Point::new(40.0, 32.0),
        points: Vec::new(),
    };
    st.rebuild_redacted_cache();
    assert!(st.cached_redacted_surface.is_none());

    // Final PNG export succeeds with valid PNG magic header.
    let (png, w, h) = st.render_final_png()?;
    assert_eq!((w, h), (300, 180));
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Clearing base surface drops cached redaction surface and errors on export.
    st.crop_base_surface = None;
    st.rebuild_redacted_cache();
    assert!(st.cached_redacted_surface.is_none());
    assert!(matches!(st.render_final_png(), Err(CaptureError::Image(_))));
    Ok(())
}

#[test]
fn compute_live_selection_rect_handles_snap_alt_reverse_drag_and_negative_origin() {
    let no_frame = make_session(OverlayPhase::Selecting, false, None, None);
    assert_eq!(compute_live_selection_rect(&no_frame), None);

    let mut frame = make_frame(800, 600, Vec::new());
    frame.logical_x = -800;
    frame.logical_y = -600;
    let target = SnapTarget {
        id: "win-1".into(),
        kind: SnapTargetKind::TiledWindow,
        label: "Editor".into(),
        app_id: Some("editor".into()),
        output_name: Some("OUT-1".into()),
        rect: RectF::new(-700.0, -500.0, 200.0, 150.0),
        is_focused: true,
    };
    let mut st = make_session(OverlayPhase::Selecting, false, Some(frame), None);
    st.snap_solver = SnapSolver::from_targets(vec![target.clone()]);
    st.hovered_target = Some(target);

    // Non-moved gestures translate hovered target from global to overlay-local coords.
    let expected_hover = RectF::new(100.0, 100.0, 200.0, 150.0);
    for draft in [
        DraftGesture::None,
        DraftGesture::Selecting {
            anchor: Point::new(10.0, 10.0),
            current: Point::new(12.0, 12.0),
            moved: false,
        },
        DraftGesture::MovingItem {
            last_pt: Point::new(5.0, 5.0),
        },
    ] {
        st.draft = draft;
        assert_eq!(compute_live_selection_rect(&st), Some(expected_hover));
    }

    // Reverse drag with `alt_held = false` snaps to target edge (x = 100.0); `alt_held = true` stays free.
    st.draft = DraftGesture::Selecting {
        anchor: Point::new(260.0, 240.0),
        current: Point::new(104.0, 103.0),
        moved: true,
    };
    st.alt_held = false;
    let snapped = compute_live_selection_rect(&st).expect("snapped rect");
    assert_eq!(snapped.x, 100.0);
    assert_eq!(snapped.y, 100.0);
    assert!(snapped.width > 0.0 && snapped.height > 0.0);

    st.alt_held = true;
    let free = compute_live_selection_rect(&st).expect("free rect");
    assert_eq!(free.x, 104.0);
    assert_eq!(free.y, 103.0);
    assert_eq!(free.width, 156.0);
    assert_eq!(free.height, 137.0);
}

#[test]
fn pango_hud_pills_loupe_scrim_and_corner_handles_render_cleanly_across_modes_and_profiles()
-> TestResult {
    let frame = make_frame(320, 200, vec![96_u8; 320 * 200 * 4]);
    let dark_theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let light_theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    let (dr, dg, db, da) = backdrop_scrim_rgba(&dark_theme, false);
    let (lr, lg, lb, la) = backdrop_scrim_rgba(&light_theme, false);
    assert!(
        (lr + lg + lb) > (dr + dg + db) && la < da,
        "Light-mode scrim must be lighter and softer than Dark-mode veil"
    );

    for mode in ColorMode::ALL {
        for profile in CornerProfile::ALL {
            for locale in UiLocale::ALL {
                let theme = default_preset()
                    .resolve_with_overrides(mode, EyeCareMode::Comfort, false, Some(0.86), Some(1.15))
                    .with_corner_profile(profile);
                let ct = CaptureTheme { theme, locale };
                let surface = ImageSurface::create(Format::ARgb32, 640, 360)?;
                let cr = Context::new(&surface)?;

                draw_corner_handles(
                    &cr,
                    RectF::new(80.0, 60.0, 240.0, 160.0),
                    Rgba::from_design_rgb(ct.theme.roles.accent),
                    profile,
                    mode.is_dark(),
                )?;
                draw_centered_top_pill(&cr, 640.0, selecting_mode_badge(locale, true, false), &ct)?;
                draw_hud_pill(
                    &cr,
                    80.0,
                    24.0,
                    640.0,
                    &format_selection_hud_text(Some("代码编辑器"), 240, 160, 300, 200),
                    &ct,
                )?;
                draw_magnifier_loupe(&cr, &frame, Point::new(160.0, 100.0), 640.0, 360.0, &ct)?;
                drop(cr);
                surface.flush();
            }
        }
    }
    Ok(())
}

#[test]
fn magnifier_loupe_handles_zero_short_overflow_non_finite_and_tiny_viewports() -> TestResult {
    let surface = ImageSurface::create(Format::ARgb32, 64, 64)?;
    let cr = Context::new(&surface)?;
    let ct_nan = make_theme(ColorMode::Dark, UiLocale::EnUs, f32::NAN);

    let skip_frames = [
        make_frame(0, 10, Vec::new()),
        make_frame(10, 0, Vec::new()),
        make_frame(4, 4, vec![0_u8; 4 * 4 * 4 - 1]), // exact 1-byte shortfall
        make_frame((i32::MAX as u32) + 1, 1, Vec::new()), // i32::try_from guard
        make_frame(u32::MAX, 2, Vec::new()),         // checked_mul overflow guard
    ];
    for frame in &skip_frames {
        draw_magnifier_loupe(&cr, frame, Point::new(1.0, 1.0), 100.0, 100.0, &ct_nan)?;
    }

    let one_px = make_frame(1, 1, vec![12, 34, 56, 255]);
    let bad_inputs = [
        (Point::new(f64::NAN, 1.0), 100.0, 100.0),
        (Point::new(1.0, f64::INFINITY), 100.0, 100.0),
        (Point::new(f64::NEG_INFINITY, 1.0), 100.0, 100.0),
        (Point::new(1.0, 1.0), 0.0, 100.0),
        (Point::new(1.0, 1.0), -10.0, 100.0),
        (Point::new(1.0, 1.0), 100.0, f64::NAN),
        (Point::new(1.0, 1.0), f64::INFINITY, 100.0),
    ];
    for (pt, w, h) in bad_inputs {
        draw_magnifier_loupe(&cr, &one_px, pt, w, h, &ct_nan)?;
    }

    // Valid edge cases: 1x1 clamping, extreme font_scale, negative/edge cursor, tiny viewport.
    for scale in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.1, 9.0] {
        let ct = make_theme(ColorMode::Light, UiLocale::ZhCn, scale);
        draw_magnifier_loupe(&cr, &one_px, Point::new(-5.0, -5.0), 40.0, 40.0, &ct)?;
        draw_magnifier_loupe(&cr, &one_px, Point::new(40.0, 40.0), 40.0, 40.0, &ct)?;
    }
    draw_centered_top_pill(&cr, 1.0, "", &ct_nan)?;
    draw_hud_pill(&cr, f64::NEG_INFINITY, 8.0, 1.0, "🦀\u{202E}", &ct_nan)?;

    for profile in CornerProfile::ALL {
        let accent = Rgba::from_design_rgb(ct_nan.theme.roles.accent);
        for rect in [
            RectF::new(f64::NAN, 0.0, 10.0, 10.0),
            RectF::new(0.0, f64::INFINITY, 10.0, 10.0),
            RectF::new(0.0, 0.0, -2.0, 10.0),
            RectF::new(0.0, 0.0, 0.0, 0.0),
            RectF::new(2.0, 2.0, 1.0, 1.0),
        ] {
            draw_corner_handles(&cr, rect, accent, profile, false)?;
            draw_corner_handles(&cr, rect, accent, profile, true)?;
        }
    }

    drop(cr);
    surface.flush();
    Ok(())
}
