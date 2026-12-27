//! Offline pure-Rust unit tests for `capture_record::wiring`.
//!
//! - **Owns**: Display-free verification of `sanitize` (whitespace-first bounded Bidi/control
//!   error sanitization, path display sanitization, localized error/status formatters, and
//!   single-language copy purity) plus `config_sync` recorder dropdown index mappings.
//! - **Does NOT own**: Live `niridesk-capture` execution, GTK widget construction, or IPC
//!   daemon round-trips.
//! - **Constraints**: Zero GTK display initialization, zero `env::set_var`, zero hardcoded host
//!   paths, and zero production side effects.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CaptureError, RecordCodec, RecordTarget};

use super::config_sync::{codec_to_index, index_to_codec, index_to_target, target_to_index};
use super::sanitize::{
    ERROR_TEXT_MAX_CHARS, PATH_TEXT_MAX_CHARS, format_compositor_screenshot_error,
    format_daemon_timeout_error, format_open_folder_error_toast, format_recorder_error,
    format_recording_started_status, format_region_capture_error, format_unexpected_daemon_reply,
    sanitize_error_text, sanitize_path_display,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type SanitizeCase = (&'static str, usize, &'static str);
type PathSanitizeCase = (&'static str, &'static str);
type TargetIndexCase = (u32, RecordTarget);
type CodecIndexCase = (RecordCodec, u32);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// The 6 control code points that also satisfy `char::is_whitespace()`.
const CONTROL_WHITESPACE_CHARS: [char; 6] = ['\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}'];

/// All 19 non-control Unicode `White_Space` code points.
const NON_CONTROL_UNICODE_WHITESPACE: [char; 19] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if (ALL_17_BIDI_CHARS[i - 1] as u32) >= (ALL_17_BIDI_CHARS[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

fn all_65_c0_del_c1_controls() -> Vec<char> {
    let mut controls = Vec::with_capacity(65);
    for code in 0x00_u32..=0x1F {
        if let Some(ch) = char::from_u32(code) {
            controls.push(ch);
        }
    }
    controls.push('\x7f');
    for code in 0x80_u32..=0x9F {
        if let Some(ch) = char::from_u32(code) {
            controls.push(ch);
        }
    }
    controls
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control or bidi character in {text:?}"
    );
}

fn make_json_error() -> CaptureError {
    let err = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
    CaptureError::Json(err)
}

#[test]
fn compile_time_constants_and_mapping_invariants() {
    const { assert!(ERROR_TEXT_MAX_CHARS == 200) };
    const { assert!(PATH_TEXT_MAX_CHARS == 512) };
    const { assert!(ERROR_TEXT_MAX_CHARS > 0) };
    const { assert!(ERROR_TEXT_MAX_CHARS < PATH_TEXT_MAX_CHARS) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(CONTROL_WHITESPACE_CHARS.len() == 6) };
    const { assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 19) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(UiLocale::ALL.len() == 2) };

    const { assert!(target_to_index(&RecordTarget::Screen) == 0) };
    const { assert!(target_to_index(&RecordTarget::FocusedWindow) == 1) };
    const { assert!(target_to_index(&RecordTarget::Portal) == 2) };
    // `index_to_target` returns owned `RecordTarget` (whose `Output(String)` variant has a drop
    // impl), so those mappings are verified at runtime in `recorder_target_and_codec_index_mappings_round_trip_and_clamp`.

    const { assert!(codec_to_index(RecordCodec::Auto) == 0) };
    const { assert!(codec_to_index(RecordCodec::Av1) == 1) };
    const { assert!(codec_to_index(RecordCodec::Hevc) == 2) };
    const { assert!(codec_to_index(RecordCodec::H264) == 3) };
    const { assert!(matches!(index_to_codec(0), RecordCodec::Auto)) };
    const { assert!(matches!(index_to_codec(1), RecordCodec::Av1)) };
    const { assert!(matches!(index_to_codec(2), RecordCodec::Hevc)) };
    const { assert!(matches!(index_to_codec(3), RecordCodec::H264)) };
    const { assert!(matches!(index_to_codec(4), RecordCodec::Auto)) };
    const { assert!(matches!(index_to_codec(u32::MAX), RecordCodec::Auto)) };
}

#[test]
fn sanitize_error_text_strips_all_65_controls_17_bidi_and_collapses_unicode_whitespace() {
    let controls = all_65_c0_del_c1_controls();
    assert_eq!(controls.len(), 65);

    for ch in controls {
        let input = format!("a{ch}b");
        let clean = sanitize_error_text(&input, 16);
        assert_no_control_or_bidi(&clean);
        if CONTROL_WHITESPACE_CHARS.contains(&ch) {
            assert_eq!(clean, "a b", "control whitespace {ch:?} should separate tokens");
        } else {
            assert_eq!(clean, "ab", "non-whitespace control {ch:?} should be stripped");
        }
        assert_eq!(sanitize_error_text(&ch.to_string(), 16), "");
    }

    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing {ch:?}");
        let input = format!("tok{ch}end");
        let clean = sanitize_error_text(&input, 16);
        assert_eq!(clean, "tokend", "bidi/invisible {ch:?} should be stripped");
        assert_eq!(sanitize_error_text(&ch.to_string(), 16), "");
    }

    for ch in NON_CONTROL_UNICODE_WHITESPACE {
        assert!(ch.is_whitespace() && !ch.is_control(), "unexpected class for {ch:?}");
        let input = format!("{ch}{ch}left{ch}{ch}right{ch}{ch}");
        assert_eq!(sanitize_error_text(&input, 16), "left right");
        assert_eq!(sanitize_error_text(&ch.to_string(), 16), "");
    }

    let cases: [SanitizeCase; 16] = [
        ("", 16, ""),
        ("anything", 0, ""),
        ("   \r\n\t\u{202E}\u{2069}\x00\x07\u{200B}  ", 32, ""),
        ("a", 1, "a"),
        ("ab", 1, "…"),
        ("…", 1, "…"),
        ("……", 1, "…"),
        ("a b", 2, "a…"),
        ("ab c", 3, "ab…"),
        ("abc   ", 3, "abc"),
        ("a\t…", 2, "a…"),
        ("alpha   …", 6, "alpha…"),
        ("alpha beta gamma", 6, "alpha…"),
        ("alpha   beta", 7, "alpha…"),
        ("alpha beta", 10, "alpha beta"),
        ("alpha\x07\u{202E} \r\nbeta", 16, "alpha beta"),
    ];
    for (raw, cap, expected) in cases {
        let got = sanitize_error_text(raw, cap);
        assert_eq!(got, expected, "raw={raw:?} cap={cap}");
        assert!(got.chars().count() <= cap, "exceeded cap={cap} for {got:?}");
        assert_no_control_or_bidi(&got);
    }
}

#[test]
fn sanitize_error_text_utf8_and_max_char_boundaries() {
    for scalar in ['a', 'é', '中', '😀'] {
        let exact = std::iter::repeat_n(scalar, ERROR_TEXT_MAX_CHARS).collect::<String>();
        let exact_clean = sanitize_error_text(&exact, ERROR_TEXT_MAX_CHARS);
        assert_eq!(exact_clean, exact);
        assert!(!exact_clean.ends_with('…'));

        // Trailing whitespace, Bidi, and non-whitespace controls must NOT trigger truncation.
        let mut exact_with_noise = exact.clone();
        exact_with_noise.push_str("  \r\n\t\x00\x07\x7f\u{0085}");
        for ch in ALL_17_BIDI_CHARS {
            exact_with_noise.push(ch);
        }
        assert_eq!(
            sanitize_error_text(&exact_with_noise, ERROR_TEXT_MAX_CHARS),
            exact
        );

        let over = std::iter::repeat_n(scalar, ERROR_TEXT_MAX_CHARS + 1).collect::<String>();
        let over_clean = sanitize_error_text(&over, ERROR_TEXT_MAX_CHARS);
        assert_eq!(over_clean.chars().count(), ERROR_TEXT_MAX_CHARS);
        assert!(over_clean.ends_with('…'));
        assert!(!over_clean.ends_with(" …"));
    }

    let long = "错误 ".repeat(120);
    let clean = sanitize_error_text(&long, ERROR_TEXT_MAX_CHARS);
    assert!(clean.ends_with('…'));
    assert!(!clean.ends_with(" …"));
    assert!(clean.chars().count() <= ERROR_TEXT_MAX_CHARS);

    // Ensure `max_chars.saturating_mul(4)` does not overflow capacity reservation.
    assert_eq!(sanitize_error_text("ok", usize::MAX), "ok");
}

#[test]
fn sanitize_path_display_controls_bidi_spaces_and_utf8_bounds() {
    let controls = all_65_c0_del_c1_controls();
    for ch in controls {
        let input = format!("/virtual/dir{ch}file.mp4");
        let clean = sanitize_path_display(&input);
        assert_no_control_or_bidi(&clean);
        if matches!(ch, '\r' | '\n' | '\t') {
            assert_eq!(clean, "/virtual/dir file.mp4", "expected space mapping for {ch:?}");
        } else {
            assert_eq!(clean, "/virtual/dirfile.mp4", "expected strip for {ch:?}");
        }
    }

    let mut hostile = String::from("/virtual/My  Captures/");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("clip\r\n\t\x07\x0B\x0C\x1b\x7f\u{0085}\u{00A0}\u{3000}.mp4");
    let clean = sanitize_path_display(&hostile);
    assert_eq!(clean, "/virtual/My  Captures/clip   \u{00A0}\u{3000}.mp4");
    assert_no_control_or_bidi(&clean);

    let cases: [PathSanitizeCase; 4] = [
        ("", ""),
        ("\x00\x07\x7f\u{202E}\u{FEFF}", ""),
        ("\r\n\t", "   "),
        ("/a  b/  c.png", "/a  b/  c.png"),
    ];
    for (raw, expected) in cases {
        assert_eq!(sanitize_path_display(raw), expected, "raw={raw:?}");
    }

    for scalar in ['a', 'é', '中', '😀'] {
        let exact = std::iter::repeat_n(scalar, PATH_TEXT_MAX_CHARS).collect::<String>();
        assert_eq!(sanitize_path_display(&exact), exact);

        let mut exact_with_noise = exact.clone();
        exact_with_noise.push_str("\x00\x07\x0B\x0C\x7f\u{0085}");
        for ch in ALL_17_BIDI_CHARS {
            exact_with_noise.push(ch);
        }
        assert_eq!(sanitize_path_display(&exact_with_noise), exact);

        let over = std::iter::repeat_n(scalar, PATH_TEXT_MAX_CHARS + 1).collect::<String>();
        let bounded = sanitize_path_display(&over);
        assert!(bounded.ends_with('…'));
        assert_eq!(bounded.chars().count(), PATH_TEXT_MAX_CHARS);
    }
}

#[test]
fn error_formatters_cover_all_capture_error_variants_and_fallback() {
    let variants = [
        CaptureError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied\u{202E}\r\n\x07path",
        )),
        CaptureError::Cancelled,
        CaptureError::MissingTool("bad\u{202E}\r\n\x07tool".to_string()),
        CaptureError::CommandFailed("exit\u{2066}\n\x1b[31mcode 1".to_string()),
        make_json_error(),
    ];
    let empty_tool = CaptureError::MissingTool("\u{202E}\r\n\t\x00".to_string());
    let oversized = "x\r\n".repeat(ERROR_TEXT_MAX_CHARS + 40);

    for loc in UiLocale::ALL {
        for err in &variants {
            let region_msg = format_region_capture_error(err, loc);
            let comp_msg = format_compositor_screenshot_error(err, loc);
            assert_no_control_or_bidi(&region_msg);
            assert_no_control_or_bidi(&comp_msg);
            assert!(!region_msg.is_empty());
            assert!(!comp_msg.is_empty());
        }

        // NOTE: `format_region_capture_error` returns a static string on `UiLocale::ZhCn` and
        // drops the underlying `CaptureError` detail, whereas `UiLocale::EnUs` appends it.
        let missing_err = CaptureError::MissingTool("bad\u{202E}\r\n\x07tool".to_string());
        let region_en = format_region_capture_error(&missing_err, UiLocale::EnUs);
        assert!(region_en.contains("bad tool"), "got {region_en:?}");

        let comp_msg = format_compositor_screenshot_error(&missing_err, loc);
        assert!(comp_msg.contains("bad tool"), "got {comp_msg:?}");

        let empty_comp = format_compositor_screenshot_error(&empty_tool, loc);
        assert_no_control_or_bidi(&empty_comp);

        let rec_msg = format_recorder_error("err\u{2066}\n\x1b[31mboom", loc);
        assert_no_control_or_bidi(&rec_msg);
        assert!(rec_msg.contains("err [31mboom"), "got {rec_msg:?}");

        let fallback = match loc {
            UiLocale::ZhCn => "未知错误",
            UiLocale::EnUs => "unknown error",
        };
        assert!(format_recorder_error("", loc).contains(fallback));
        assert!(format_recorder_error("\u{202E}\r\n\t\x00\u{FEFF}", loc).contains(fallback));
        assert!(format_unexpected_daemon_reply("", loc).contains(fallback));
        assert!(
            format_unexpected_daemon_reply("\u{2066}\r\n\x07", loc).contains(fallback)
        );

        let reply_msg = format_unexpected_daemon_reply("Ack\u{202E}\n{ ok: false }", loc);
        assert_no_control_or_bidi(&reply_msg);
        assert!(reply_msg.contains("Ack { ok: false }"), "got {reply_msg:?}");

        // NOTE: On `UiLocale::EnUs`, `format_unexpected_daemon_reply` uses lowercase
        // `"unexpected daemon reply:"`, unlike the capitalized error prefixes on sibling helpers.
        if loc == UiLocale::EnUs {
            assert!(reply_msg.starts_with("unexpected daemon reply: "));
        }

        let long_rec = format_recorder_error(&oversized, loc);
        assert_no_control_or_bidi(&long_rec);
        assert!(long_rec.ends_with('…'));
        assert!(long_rec.chars().count() < oversized.chars().count());
    }
}

#[test]
fn localized_copy_and_formatters_pass_single_language_checks() {
    for loc in UiLocale::ALL {
        assert_eq!(
            validate_single_language_copy(loc, format_open_folder_error_toast(loc)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(loc, format_daemon_timeout_error(loc)),
            Ok(())
        );
        for fps in [0_u32, 24, 30, 60, 120, 240, u32::MAX] {
            let status = format_recording_started_status(fps, loc);
            assert_no_control_or_bidi(&status);
            assert_eq!(validate_single_language_copy(loc, &status), Ok(()));
        }

        let (detail, reply) = match loc {
            UiLocale::ZhCn => ("权限不足", "无效响应"),
            UiLocale::EnUs => ("permission denied", "invalid reply"),
        };
        let err = CaptureError::CommandFailed(detail.to_string());
        for text in [
            format_region_capture_error(&err, loc),
            format_recorder_error(detail, loc),
            format_recorder_error("", loc),
            format_unexpected_daemon_reply(reply, loc),
            format_unexpected_daemon_reply("", loc),
        ] {
            assert_no_control_or_bidi(&text);
            assert_eq!(
                validate_single_language_copy(loc, &text),
                Ok(()),
                "locale={loc:?} text={text:?}"
            );
        }

        let comp_text = format_compositor_screenshot_error(&err, loc);
        assert_no_control_or_bidi(&comp_text);
        assert_eq!(
            validate_single_language_copy(loc, &comp_text),
            Ok(()),
            "locale={loc:?} text={comp_text:?}"
        );
        if loc == UiLocale::ZhCn {
            for non_tool_err in [
                CaptureError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "denied path",
                )),
                CaptureError::Cancelled,
                make_json_error(),
            ] {
                let localized = format_compositor_screenshot_error(&non_tool_err, loc);
                assert_no_control_or_bidi(&localized);
                assert_eq!(
                    validate_single_language_copy(loc, &localized),
                    Ok(()),
                    "text={localized:?}"
                );
            }
        }
    }
}

#[test]
fn recorder_target_and_codec_index_mappings_round_trip_and_clamp() {
    // NOTE: `RecordTarget::Output(_)` collapses lossily to dropdown index `0` (`Screen`)
    // because the dropdown has no per-output rows.
    for out in ["DP-1", "HDMI-A-1", ""] {
        assert_eq!(target_to_index(&RecordTarget::Output(out.to_string())), 0);
    }

    let target_cases: [TargetIndexCase; 6] = [
        (0, RecordTarget::Screen),
        (1, RecordTarget::FocusedWindow),
        (2, RecordTarget::Portal),
        (3, RecordTarget::Screen),
        (99, RecordTarget::Screen),
        (u32::MAX, RecordTarget::Screen),
    ];
    for (idx, expected) in target_cases {
        assert_eq!(index_to_target(idx), expected);
        if idx <= 2 {
            assert_eq!(target_to_index(&expected), idx);
        }
    }

    let codec_cases: [CodecIndexCase; 4] = [
        (RecordCodec::Auto, 0),
        (RecordCodec::Av1, 1),
        (RecordCodec::Hevc, 2),
        (RecordCodec::H264, 3),
    ];
    for (codec, idx) in codec_cases {
        assert_eq!(codec_to_index(codec), idx);
        assert_eq!(index_to_codec(idx), codec);
    }
    for out_of_range in [4_u32, 42, u32::MAX] {
        assert_eq!(index_to_codec(out_of_range), RecordCodec::Auto);
    }
}

#[test]
fn sanitize_and_formatters_handle_combining_marks_idempotence_and_edge_bounds() {
    let hostile = "  e\u{0301}\u{202E}ok\x00\x1b[31m\t\r\n中😀\u{2066}\u{FEFF}\u{00A0}end  ";
    let once_err = sanitize_error_text(hostile, 64);
    assert_eq!(sanitize_error_text(&once_err, 64), once_err);
    assert_no_control_or_bidi(&once_err);
    assert_eq!(once_err, "e\u{0301}ok[31m 中😀 end");

    let hostile_path = "/dir/e\u{0301}\u{202E}file\t\n\x07\x7f\u{0085}.mp4";
    let once_path = sanitize_path_display(hostile_path);
    assert_eq!(sanitize_path_display(&once_path), once_path);
    assert_no_control_or_bidi(&once_path);
    assert_eq!(once_path, "/dir/e\u{0301}file  .mp4");

    // Multi-byte scalar boundary caps at max_chars = 1 and 2 with trailing noise.
    assert_eq!(sanitize_error_text("中\u{202E}\x00", 1), "中");
    assert_eq!(sanitize_error_text("😀\u{202E}\x00", 1), "😀");
    assert_eq!(sanitize_error_text("中a", 1), "…");
    assert_eq!(sanitize_error_text("😀a", 1), "…");
    assert_eq!(sanitize_error_text("中\u{200B} ", 2), "中");
    assert_eq!(sanitize_error_text("中 a", 2), "中…");

    // `sanitize_path_display` preserves combining marks and normal spaces across noise.
    let exact_rtl = "مجلد\u{202E}ملف";
    let clean_rtl = sanitize_path_display(exact_rtl);
    assert_eq!(clean_rtl, "مجلدملف");
    assert_no_control_or_bidi(&clean_rtl);

    // Exact ERROR_TEXT_MAX_CHARS vs +1 boundary on recorder and daemon-reply formatters.
    let exact = "x".repeat(ERROR_TEXT_MAX_CHARS);
    let over = "x".repeat(ERROR_TEXT_MAX_CHARS + 1);
    for loc in UiLocale::ALL {
        let rec_exact = format_recorder_error(&exact, loc);
        let rec_over = format_recorder_error(&over, loc);
        assert!(rec_exact.ends_with(&exact), "locale={loc:?} rec_exact={rec_exact:?}");
        assert!(!rec_exact.ends_with('…'));
        assert!(rec_over.ends_with('…'));
        assert_no_control_or_bidi(&rec_exact);
        assert_no_control_or_bidi(&rec_over);

        let reply_exact = format_unexpected_daemon_reply(&exact, loc);
        let reply_over = format_unexpected_daemon_reply(&over, loc);
        assert!(reply_exact.ends_with(&exact), "locale={loc:?} reply_exact={reply_exact:?}");
        assert!(!reply_exact.ends_with('…'));
        assert!(reply_over.ends_with('…'));
        assert_no_control_or_bidi(&reply_exact);
        assert_no_control_or_bidi(&reply_over);

        for fps in [0_u32, 60, 144, u32::MAX] {
            let status = format_recording_started_status(fps, loc);
            assert!(status.contains(&fps.to_string()), "fps={fps} missing in {status:?}");
        }
    }
}
