//! Unit tests for capture overlay toolbar text sanitization, font-size clamping,
//! stroke-width preset cycling, swatch/tooltip purity, OCR toast formatting,
//! and final-surface export error handling.

use cairo::{Format, ImageSurface};
use niridesk_design::{UiLocale, validate_single_language_copy};

use crate::annotations::{
    ANNOTATION_SWATCH_LABELS_ZH, ANNOTATION_SWATCHES, AnnotationDocument, AnnotationShape, Point,
    Rgba, STROKE_WIDTH_PRESETS, ToolKind, localized_swatch_label,
};
use crate::cli::SaveTarget;
use crate::error::CaptureError;
use crate::niri_snap::{RectF, SnapGuides, SnapSolver};
use crate::overlay::copy::{
    format_ocr_error_toast, format_ocr_language_label, format_ocr_render_error_toast,
    format_ocr_result_toast, tool_button_tooltip,
};
use crate::overlay::state::{CaptureSessionState, DraftGesture, OverlayPhase};
use crate::sanitize::BIDI_ALL_17;

use super::toast_and_scan::{
    MAX_INLINE_TEXT_CHARS, compute_annotation_font_size, sanitize_inline_annotation_text,
};

fn make_session_state(crop_base_surface: Option<ImageSurface>) -> CaptureSessionState {
    CaptureSessionState {
        phase: OverlayPhase::Annotating,
        is_standalone_edit: false,
        mode_name: "region".into(),
        full_frame: None,
        full_surface: None,
        snap_solver: SnapSolver::default(),
        cursor: None,
        hovered_target: None,
        active_guides: SnapGuides::default(),
        alt_held: false,
        selection_local: RectF::new(0.0, 0.0, 120.0, 60.0),
        selection_global: None,
        crop_base_surface,
        cached_redacted_surface: None,
        doc: AnnotationDocument::new(),
        tool: ToolKind::Text,
        color: Rgba::rgb(57, 197, 187),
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
fn inline_annotation_text_sanitizes_bidi_controls_and_caps_length() {
    let dirty = "  hello\u{202E}\u{0000}\n\tworld\u{2066}   test\u{061C}  ";
    assert_eq!(sanitize_inline_annotation_text(dirty), "hello world test");

    let long: String = "a".repeat(MAX_INLINE_TEXT_CHARS + 50);
    assert_eq!(
        sanitize_inline_annotation_text(&long).chars().count(),
        MAX_INLINE_TEXT_CHARS
    );
}

#[test]
fn annotation_font_size_guards_non_finite_stroke_width() {
    assert_eq!(compute_annotation_font_size(f64::NAN), 24.0);
    assert_eq!(compute_annotation_font_size(f64::INFINITY), 24.0);
    assert_eq!(compute_annotation_font_size(-5.0), 14.0);
    assert_eq!(compute_annotation_font_size(40.0), 36.0);
    assert_eq!(compute_annotation_font_size(4.0), 24.0);
}

#[test]
fn inline_annotation_text_strips_all_17_bidi_scalars_and_controls() {
    assert_eq!(sanitize_inline_annotation_text(BIDI_ALL_17), "");
    for ch in BIDI_ALL_17.chars() {
        let wrapped = format!("A{ch}B");
        assert_eq!(
            sanitize_inline_annotation_text(&wrapped),
            "AB",
            "expected Bidi/format scalar U+{:04X} to be stripped",
            ch as u32
        );
    }

    let controls =
        "foo\u{0000}\u{0007}\u{0008}\u{0009}\u{000A}\u{000B}\u{000C}\u{000D}\u{001F}\u{007F}\u{0085}\u{009F}bar";
    assert_eq!(sanitize_inline_annotation_text(controls), "foo bar");

    // ESC itself is a control scalar and dropped, while printable following bytes stay literal.
    assert_eq!(sanitize_inline_annotation_text("hi\x1b[31m!"), "hi[31m!");

    assert_eq!(sanitize_inline_annotation_text(""), "");
    assert_eq!(sanitize_inline_annotation_text("   \u{00A0}\u{3000}  "), "");
    assert_eq!(sanitize_inline_annotation_text("\0\n\r\t"), "");
}

#[test]
fn inline_annotation_text_collapses_unicode_whitespace_and_preserves_neighbors() {
    let spaced = "  alpha\u{00A0}\u{2003}beta\u{3000}\u{2028}gamma\u{2029}\u{200A}delta  ";
    assert_eq!(
        sanitize_inline_annotation_text(spaced),
        "alpha beta gamma delta"
    );
    assert_eq!(sanitize_inline_annotation_text("a \u{200B} \u{2060} b"), "a b");
    assert_eq!(
        sanitize_inline_annotation_text("note\u{061B}2026\u{2010}ok"),
        "note\u{061B}2026\u{2010}ok"
    );
}

#[test]
fn inline_annotation_text_caps_by_scalar_and_trims_trailing_space_at_limit() {
    assert_eq!(MAX_INLINE_TEXT_CHARS, 512);

    let trailing_at_cap = format!("{}   b", "a".repeat(MAX_INLINE_TEXT_CHARS - 1));
    let cleaned_trailing = sanitize_inline_annotation_text(&trailing_at_cap);
    assert_eq!(cleaned_trailing.chars().count(), MAX_INLINE_TEXT_CHARS - 1);
    assert!(!cleaned_trailing.ends_with(' '));

    let exact_with_ws = format!("{}   ", "a".repeat(MAX_INLINE_TEXT_CHARS));
    assert_eq!(
        sanitize_inline_annotation_text(&exact_with_ws).chars().count(),
        MAX_INLINE_TEXT_CHARS
    );

    let cjk = "汉".repeat(MAX_INLINE_TEXT_CHARS + 20);
    let cleaned_cjk = sanitize_inline_annotation_text(&cjk);
    assert_eq!(cleaned_cjk.chars().count(), MAX_INLINE_TEXT_CHARS);
    assert_eq!(cleaned_cjk.len(), MAX_INLINE_TEXT_CHARS * "汉".len());

    let emoji = "🎉".repeat(MAX_INLINE_TEXT_CHARS + 5);
    let cleaned_emoji = sanitize_inline_annotation_text(&emoji);
    assert_eq!(cleaned_emoji.chars().count(), MAX_INLINE_TEXT_CHARS);
    assert_eq!(cleaned_emoji.len(), MAX_INLINE_TEXT_CHARS * "🎉".len());

    let leading_noise = format!("{BIDI_ALL_17}\t  {}", "x".repeat(MAX_INLINE_TEXT_CHARS));
    assert_eq!(
        sanitize_inline_annotation_text(&leading_noise),
        "x".repeat(MAX_INLINE_TEXT_CHARS)
    );
}

#[test]
fn annotation_font_size_clamps_presets_extremes_and_non_finite_values() {
    assert_eq!(compute_annotation_font_size(-f64::NAN), 24.0);
    assert_eq!(compute_annotation_font_size(f64::NAN), 24.0);
    assert_eq!(compute_annotation_font_size(f64::INFINITY), 24.0);
    assert_eq!(compute_annotation_font_size(f64::NEG_INFINITY), 24.0);

    assert_eq!(compute_annotation_font_size(-0.0), 14.0);
    assert_eq!(compute_annotation_font_size(0.0), 14.0);
    assert_eq!(compute_annotation_font_size(1.0), 14.0);
    assert_eq!(compute_annotation_font_size(f64::MIN), 14.0);
    assert_eq!(compute_annotation_font_size(7.5), 36.0);
    assert_eq!(compute_annotation_font_size(f64::MAX), 36.0);

    assert!((compute_annotation_font_size(1.2) - 14.2).abs() < 1e-9);
    assert!((compute_annotation_font_size(7.4) - 35.9).abs() < 1e-9);

    let sizes: Vec<f64> = STROKE_WIDTH_PRESETS
        .iter()
        .copied()
        .map(compute_annotation_font_size)
        .collect();
    let expected = [17.0, 24.0, 34.5, 36.0];
    assert_eq!(sizes, expected);
    for pair in sizes.windows(2) {
        assert!(pair[1] >= pair[0]);
    }
}

#[test]
fn stroke_width_presets_cycle_uniquely_for_toolbar_button() {
    assert!(!STROKE_WIDTH_PRESETS.is_empty());
    for &w in &STROKE_WIDTH_PRESETS {
        assert!(w.is_finite() && w > 0.0);
    }
    for pair in STROKE_WIDTH_PRESETS.windows(2) {
        assert!(
            pair[1] - pair[0] >= 1.0,
            "presets must stay separated by >= 1.0px for 0.5px cycler matching"
        );
    }

    let next_stroke = |current: f64| {
        let next_idx = STROKE_WIDTH_PRESETS
            .iter()
            .position(|&w| (w - current).abs() < 0.5)
            .map_or(1, |i| (i + 1) % STROKE_WIDTH_PRESETS.len());
        STROKE_WIDTH_PRESETS[next_idx]
    };

    assert_eq!(next_stroke(2.0), 4.0);
    assert_eq!(next_stroke(4.0), 7.0);
    assert_eq!(next_stroke(7.0), 11.0);
    assert_eq!(next_stroke(11.0), 2.0);
    assert_eq!(next_stroke(f64::NAN), 4.0);
    assert_eq!(next_stroke(99.0), 4.0);
    assert_eq!(next_stroke(-3.0), 4.0);
}

#[test]
fn swatches_emit_valid_css_hex_and_localized_labels_fallback_cleanly() {
    assert_eq!(ANNOTATION_SWATCHES.len(), ANNOTATION_SWATCH_LABELS_ZH.len());
    for (idx, (en_name, rgba)) in ANNOTATION_SWATCHES.iter().copied().enumerate() {
        let hex = rgba.to_hex();
        assert_eq!(hex.len(), 7);
        assert!(hex.starts_with('#'));
        assert!(
            hex[1..]
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "invalid lowercase hex swatch: {hex}"
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &localized_swatch_label(idx, en_name, true)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(
                UiLocale::EnUs,
                &localized_swatch_label(idx, en_name, false)
            ),
            Ok(())
        );
    }
    assert_eq!(localized_swatch_label(99, "Fallback", true), "标注色");
    assert_eq!(localized_swatch_label(99, "Fallback", false), "Fallback");

    for locale in UiLocale::ALL {
        for tool in ToolKind::ALL {
            let tip = tool_button_tooltip(tool, locale);
            assert!(!tip.is_empty());
            assert_eq!(validate_single_language_copy(locale, &tip), Ok(()));
        }
    }

    // Replicating palette deduplication when accent matches the first swatch yields <= 7 unique colors.
    let mut dedup = vec![ANNOTATION_SWATCHES[0].1];
    for (_, c) in ANNOTATION_SWATCHES {
        if !dedup.contains(&c) {
            dedup.push(c);
        }
    }
    dedup.truncate(7);
    assert_eq!(dedup.len(), 7);
    assert_eq!(dedup[0], ANNOTATION_SWATCHES[0].1);
}

#[test]
fn ocr_toast_formatters_enforce_tool_allowlist_and_single_language_copy() {
    assert_eq!(format_ocr_language_label("chi_sim+eng", UiLocale::ZhCn), "中英双语");
    assert_eq!(format_ocr_language_label("chi_sim", UiLocale::ZhCn), "简体中文");
    assert_eq!(format_ocr_language_label("chi_tra", UiLocale::ZhCn), "繁体中文");
    assert_eq!(format_ocr_language_label("  eng  ", UiLocale::ZhCn), "英文");
    assert_eq!(format_ocr_language_label("jpn", UiLocale::ZhCn), "日文");
    assert_eq!(format_ocr_language_label("deu", UiLocale::ZhCn), "自动语言");
    assert_eq!(format_ocr_language_label("", UiLocale::ZhCn), "自动语言");

    assert_eq!(
        format_ocr_language_label("chi_sim+eng", UiLocale::EnUs),
        "Chinese + English"
    );
    assert_eq!(format_ocr_language_label("deu", UiLocale::EnUs), "deu");
    assert_eq!(format_ocr_language_label("", UiLocale::EnUs), "Auto");

    for locale in UiLocale::ALL {
        for (chars, copied) in [(0, false), (12, true), (12, false)] {
            let msg = format_ocr_result_toast(locale, chars, "chi_sim+eng", copied);
            assert_eq!(validate_single_language_copy(locale, &msg), Ok(()));
        }
        assert_eq!(
            validate_single_language_copy(locale, format_ocr_render_error_toast(locale)),
            Ok(())
        );
    }

    assert!(
        format_ocr_error_toast(UiLocale::ZhCn, &CaptureError::MissingTool("tesseract".into()))
            .contains("tesseract")
    );
    assert!(
        format_ocr_error_toast(UiLocale::ZhCn, &CaptureError::MissingTool("wl-copy".into()))
            .contains("wl-copy")
    );
    let untrusted = format_ocr_error_toast(
        UiLocale::ZhCn,
        &CaptureError::MissingTool("evil-unknown-\u{202E}bin".into()),
    );
    assert_eq!(untrusted, "缺少必需系统工具，请安装后重试");
    assert!(!untrusted.contains("evil-unknown") && !untrusted.contains('\u{202E}'));

    let io_err = CaptureError::Io(std::io::Error::other("disk full"));
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &format_ocr_error_toast(UiLocale::ZhCn, &io_err)),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &format_ocr_error_toast(UiLocale::EnUs, &io_err)),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(
            UiLocale::ZhCn,
            &format_ocr_error_toast(UiLocale::ZhCn, &CaptureError::Cancelled)
        ),
        Ok(())
    );
    assert_eq!(
        format_ocr_error_toast(UiLocale::EnUs, &CaptureError::MissingTool("tesseract".into())),
        "Missing required tool: tesseract"
    );
}

#[test]
fn toolbar_render_final_errors_without_base_and_renders_sanitized_text() -> Result<(), CaptureError> {
    let missing = make_session_state(None);
    assert!(matches!(missing.render_final_surface(), Err(CaptureError::Image(_))));
    assert!(matches!(missing.render_final_png(), Err(CaptureError::Image(_))));

    // Blank/Bidi-only inline activation produces empty string so no empty Text item is committed.
    assert!(sanitize_inline_annotation_text(&format!("  {BIDI_ALL_17}\n\t  ")).is_empty());

    let base = ImageSurface::create(Format::ARgb32, 120, 60)?;
    let mut st = make_session_state(Some(base));
    let txt = sanitize_inline_annotation_text(&format!("  Hello\u{202E}  world\t!{BIDI_ALL_17}"));
    let font_size = compute_annotation_font_size(f64::NAN);
    assert_eq!(txt, "Hello world !");
    assert_eq!(font_size, 24.0);
    st.doc.push(AnnotationShape::Text {
        anchor: Point::new(8.0, 12.0),
        text: txt,
        font_size,
        color: st.color,
        background_pill: true,
    });
    assert_eq!(st.doc.len(), 1);
    let rendered = st.render_final_surface()?;
    assert_eq!((rendered.width(), rendered.height()), (120, 60));
    Ok(())
}

/// All 18 non-ASCII, non-control Unicode whitespace scalars (`White_Space` minus `' '` and C0/C1).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

#[test]
fn inline_annotation_text_strips_all_65_c0_c1_controls() {
    let mut controls = Vec::with_capacity(65);
    for cp in (0x00_u32..=0x1F).chain(std::iter::once(0x7F)).chain(0x80_u32..=0x9F) {
        let ch = char::from_u32(cp).expect("valid C0/DEL/C1 scalar");
        assert!(ch.is_control(), "expected U+{cp:04X} to be control");
        controls.push(ch);
    }
    assert_eq!(controls.len(), 65);

    // `sanitize_inline_annotation_text` checks `is_whitespace()` before `is_control()` (matching
    // `overlay::copy::sanitize_single_line`), so HT/LF/VT/FF/CR/NEL collapse to `' '` between
    // neighbors and trim to empty at edges, while all other C0/DEL/C1 controls are dropped.
    let mut all_controls = String::new();
    for ch in controls {
        all_controls.push(ch);
        assert_eq!(
            sanitize_inline_annotation_text(&ch.to_string()),
            "",
            "control U+{:04X} alone must sanitize to empty",
            ch as u32
        );
        let wrapped = format!("A{ch}B");
        let expected = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(
            sanitize_inline_annotation_text(&wrapped),
            expected,
            "control U+{:04X} mismatch between neighbors",
            ch as u32
        );
    }
    assert_eq!(sanitize_inline_annotation_text(&all_controls), "");
}

#[test]
fn inline_annotation_text_collapses_all_18_non_control_unicode_ws_chars() {
    assert_eq!(NON_CONTROL_UNICODE_WS_18.len(), 18);
    let mut all_ws = String::new();
    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert!(!ch.is_control(), "U+{:04X} must be non-control", ch as u32);
        assert!(ch.is_whitespace(), "U+{:04X} must be whitespace", ch as u32);
        all_ws.push(ch);
        assert_eq!(
            sanitize_inline_annotation_text(&ch.to_string()),
            "",
            "whitespace U+{:04X} alone must trim to empty",
            ch as u32
        );
        assert_eq!(
            sanitize_inline_annotation_text(&format!("A{ch}B")),
            "A B",
            "whitespace U+{:04X} must collapse to ASCII space",
            ch as u32
        );
        assert_eq!(
            sanitize_inline_annotation_text(&format!("A{ch}{ch}B")),
            "A B",
            "repeated U+{:04X} must collapse to single space",
            ch as u32
        );
    }
    assert_eq!(sanitize_inline_annotation_text(&all_ws), "");
    assert_eq!(
        sanitize_inline_annotation_text(&format!("{all_ws}{BIDI_ALL_17} \t\n\r\u{0085} ok {all_ws}")),
        "ok"
    );
}

#[test]
fn inline_annotation_text_boundary_at_cap_and_mixed_noise() {
    let mut mixed_noise = String::from(BIDI_ALL_17);
    for cp in (0x00_u32..=0x1F).chain(std::iter::once(0x7F)).chain(0x80_u32..=0x9F) {
        mixed_noise.push(char::from_u32(cp).unwrap());
    }
    mixed_noise.extend(NON_CONTROL_UNICODE_WS_18);
    mixed_noise.push(' ');
    assert_eq!(sanitize_inline_annotation_text(&mixed_noise), "");

    let long_ws_prefix = format!("{}{}", " ".repeat(MAX_INLINE_TEXT_CHARS * 4), "ok");
    assert_eq!(sanitize_inline_annotation_text(&long_ws_prefix), "ok");

    // 511 chars + space + overflow text -> trailing space popped at cap => 511 chars.
    let space_at_cap = format!("{} {}", "z".repeat(MAX_INLINE_TEXT_CHARS - 1), "overflow");
    let cleaned = sanitize_inline_annotation_text(&space_at_cap);
    assert_eq!(cleaned.chars().count(), MAX_INLINE_TEXT_CHARS - 1);
    assert!(!cleaned.ends_with(' '));

    // Exact cap interleaved with Bidi scalars still yields 512 visible scalars.
    let mut interleaved = String::new();
    for i in 0..(MAX_INLINE_TEXT_CHARS + 16) {
        if i % 2 == 0 {
            interleaved.push('\u{202E}');
        }
        interleaved.push('🎯');
    }
    let cleaned_interleaved = sanitize_inline_annotation_text(&interleaved);
    assert_eq!(cleaned_interleaved.chars().count(), MAX_INLINE_TEXT_CHARS);
    assert!(!cleaned_interleaved.contains('\u{202E}'));
}

#[test]
fn annotation_font_size_subnormal_and_exact_clamp_boundaries() {
    assert_eq!(compute_annotation_font_size(f64::MIN_POSITIVE), 14.0);
    assert_eq!(compute_annotation_font_size(1.0e-320), 14.0);
    assert_eq!(compute_annotation_font_size(-f64::MIN_POSITIVE), 14.0);
    assert_eq!(compute_annotation_font_size(-1.0e308), 14.0);
    assert_eq!(compute_annotation_font_size(1.0e308), 36.0);

    let lower_w = (14.0 - 10.0) / 3.5;
    let upper_w = (36.0 - 10.0) / 3.5;
    assert!((compute_annotation_font_size(lower_w) - 14.0).abs() < 1e-12);
    assert!((compute_annotation_font_size(upper_w) - 36.0).abs() < 1e-12);
    assert_eq!(compute_annotation_font_size(lower_w - 0.1), 14.0);
    assert_eq!(compute_annotation_font_size(upper_w + 0.1), 36.0);
    assert!(compute_annotation_font_size(f64::NAN).is_finite());
}

#[test]
fn ocr_toast_formatters_sanitize_bidi_controls_and_unicode_ws() {
    let noisy_spec = format!("{BIDI_ALL_17}\u{0000}\u{0085}\u{3000}chi_sim+eng\u{200B}\u{001B}");
    assert_eq!(format_ocr_language_label(&noisy_spec, UiLocale::ZhCn), "中英双语");
    assert_eq!(
        format_ocr_language_label(&noisy_spec, UiLocale::EnUs),
        "Chinese + English"
    );

    let empty_noisy = format!("{BIDI_ALL_17}\u{0007}\u{0085}\u{00A0}");
    assert_eq!(format_ocr_language_label(&empty_noisy, UiLocale::ZhCn), "自动语言");
    assert_eq!(format_ocr_language_label(&empty_noisy, UiLocale::EnUs), "Auto");

    // Overlong unknown language spec is capped at 64 scalars in EnUs and mapped to 自动语言 in ZhCn.
    let overlong_lang = "d".repeat(96);
    assert_eq!(format_ocr_language_label(&overlong_lang, UiLocale::ZhCn), "自动语言");
    assert_eq!(format_ocr_language_label(&overlong_lang, UiLocale::EnUs).chars().count(), 64);

    // NOTE: Asymmetry in format_ocr_error_toast: ZhCn enforces a strict {"tesseract","wl-copy"}
    // allowlist, while EnUs interpolates any sanitized MissingTool name up to 64 chars.
    let dirty_tool = format!("custom\u{202E}\u{0000}tool\u{3000}{}", "x".repeat(80));
    let en_missing = format_ocr_error_toast(UiLocale::EnUs, &CaptureError::MissingTool(dirty_tool));
    assert!(en_missing.starts_with("Missing required tool: customtool "));
    assert!(!en_missing.contains('\u{202E}') && !en_missing.contains('\0'));
    assert_eq!(
        en_missing.trim_start_matches("Missing required tool: ").chars().count(),
        64
    );

    let blank_missing = format_ocr_error_toast(
        UiLocale::EnUs,
        &CaptureError::MissingTool(format!("{BIDI_ALL_17}\u{0000}\u{0085}\u{3000}")),
    );
    assert_eq!(blank_missing, "Missing required system tool");

    for locale in UiLocale::ALL {
        let max_msg = format_ocr_result_toast(locale, usize::MAX, "chi_sim+eng", true);
        assert!(max_msg.contains(&usize::MAX.to_string()));
        assert_eq!(validate_single_language_copy(locale, &max_msg), Ok(()));
        for err in [
            CaptureError::CommandFailed("exit 1".into()),
            CaptureError::Image("decode".into()),
            CaptureError::Cancelled,
        ] {
            let msg = format_ocr_error_toast(locale, &err);
            assert_eq!(validate_single_language_copy(locale, &msg), Ok(()));
        }
    }
}

#[test]
fn toolbar_render_final_with_max_inline_text_and_multiple_shapes() -> Result<(), CaptureError> {
    let base = ImageSurface::create(Format::ARgb32, 120, 60)?;
    let mut st = make_session_state(Some(base));

    let raw_max = format!("{}{}", "汉🎉".repeat(MAX_INLINE_TEXT_CHARS), BIDI_ALL_17);
    let sanitized = sanitize_inline_annotation_text(&raw_max);
    assert_eq!(sanitized.chars().count(), MAX_INLINE_TEXT_CHARS);

    st.doc.push(AnnotationShape::Text {
        anchor: Point::new(4.0, 18.0),
        text: sanitized,
        font_size: compute_annotation_font_size(11.0),
        color: st.color,
        background_pill: true,
    });
    st.doc.push(AnnotationShape::Text {
        anchor: Point::new(4.0, 40.0),
        text: sanitize_inline_annotation_text("OK"),
        font_size: compute_annotation_font_size(2.0),
        color: Rgba::rgb(255, 255, 255),
        background_pill: false,
    });

    assert_eq!(st.doc.len(), 2);
    let rendered = st.render_final_surface()?;
    assert_eq!((rendered.width(), rendered.height()), (120, 60));
    Ok(())
}
