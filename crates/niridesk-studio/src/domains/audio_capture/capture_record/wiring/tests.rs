//! Offline pure-logic unit tests for `capture_record::wiring`.
//!
//! - **Owns**: Tests covering whitespace-first bounded Bidi/control error sanitization,
//!   localized error/status formatters, single-language copy purity, and recorder dropdown index
//!   round-trips without requiring a live GTK display.
//! - **Does NOT own**: Live `niridesk-capture` execution or IPC daemon round-trips.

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

#[test]
fn sanitize_error_text_collapses_whitespace_before_control_and_strips_bidi() {
    let hostile = "  \u{202E}ffmpeg\r\n\t\u{00A0}\u{3000}failed\x07\x1b!\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\x7f  ";
    let clean = sanitize_error_text(hostile, 64);
    assert_eq!(clean, "ffmpeg failed!");

    for forbidden in [
        '\r', '\n', '\t', '\x00', '\x07', '\x1b', '\x7f', '\u{061C}', '\u{200B}', '\u{200C}',
        '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}',
    ] {
        assert!(!clean.contains(forbidden), "leaked {forbidden:?}");
    }

    assert_eq!(
        sanitize_error_text("\r\n\t\u{202E}\u{2069}\x00\x07\u{200B}", 32),
        ""
    );
    assert_eq!(sanitize_error_text("anything", 0), "");
    assert_eq!(sanitize_error_text("ab", 1), "…");
    assert_eq!(sanitize_error_text("alpha beta gamma", 6), "alpha…");
    assert_eq!(sanitize_error_text("alpha beta", 10), "alpha beta");
}

#[test]
fn sanitize_error_text_bounds_multibyte_output_to_max_chars() {
    let long = "错误 ".repeat(120);
    let clean = sanitize_error_text(&long, ERROR_TEXT_MAX_CHARS);
    assert!(clean.ends_with('…'));
    assert!(!clean.ends_with(" …"));
    assert!(clean.chars().count() <= ERROR_TEXT_MAX_CHARS);
}

#[test]
fn error_formatters_sanitize_bidi_and_fallback_when_empty() {
    let hostile_err = CaptureError::MissingTool("bad\u{202E}\r\n\x07tool".to_string());
    let empty_err = CaptureError::MissingTool("\u{202E}\r\n\t\x00".to_string());

    for loc in UiLocale::ALL {
        let region_msg = format_region_capture_error(&hostile_err, loc);
        assert!(!region_msg.contains('\u{202E}') && !region_msg.contains('\n'));
        assert!(!region_msg.contains('\x07'));

        let comp_msg = format_compositor_screenshot_error(&hostile_err, loc);
        assert!(comp_msg.contains("bad tool") || comp_msg.contains("bad"));
        assert!(!comp_msg.contains('\u{202E}') && !comp_msg.contains('\r'));

        let rec_msg = format_recorder_error("err\u{2066}\n\x1b[31mboom", loc);
        assert!(!rec_msg.contains('\u{2066}') && !rec_msg.contains('\x1b'));
        assert!(!rec_msg.contains('\n'));

        let empty_rec = format_recorder_error("\u{202E}\r\n\t", loc);
        let fallback = match loc {
            UiLocale::ZhCn => "未知错误",
            UiLocale::EnUs => "unknown error",
        };
        assert!(empty_rec.contains(fallback));

        let empty_comp = format_compositor_screenshot_error(&empty_err, loc);
        assert!(!empty_comp.contains('\u{202E}'));

        let reply_msg = format_unexpected_daemon_reply("Ack\u{202E}\n{ ok: false }", loc);
        assert!(!reply_msg.contains('\u{202E}') && !reply_msg.contains('\n'));
    }
}

#[test]
fn static_and_status_copy_passes_single_language_checks() {
    for loc in UiLocale::ALL {
        assert_eq!(
            validate_single_language_copy(loc, format_open_folder_error_toast(loc)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(loc, format_daemon_timeout_error(loc)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(loc, &format_recording_started_status(60, loc)),
            Ok(())
        );
    }
}

#[test]
fn sanitize_path_display_strips_bidi_controls_and_preserves_spaces() {
    let hostile = "/home/user/My  Captures/\u{202E}clip\r\n\t\x07\x1b\x7f\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}.mp4";
    let clean = sanitize_path_display(hostile);
    assert_eq!(clean, "/home/user/My  Captures/clip   .mp4");

    let long = format!("/tmp/{}.mp4", "a".repeat(PATH_TEXT_MAX_CHARS + 50));
    let bounded = sanitize_path_display(&long);
    assert!(bounded.ends_with('…'));
    assert_eq!(bounded.chars().count(), PATH_TEXT_MAX_CHARS);
}

#[test]
fn recorder_target_and_codec_index_mappings_round_trip() {
    assert_eq!(target_to_index(&RecordTarget::Screen), 0);
    assert_eq!(
        target_to_index(&RecordTarget::Output("DP-1".to_string())),
        0
    );
    assert_eq!(target_to_index(&RecordTarget::FocusedWindow), 1);
    assert_eq!(target_to_index(&RecordTarget::Portal), 2);

    assert_eq!(index_to_target(0), RecordTarget::Screen);
    assert_eq!(index_to_target(1), RecordTarget::FocusedWindow);
    assert_eq!(index_to_target(2), RecordTarget::Portal);
    assert_eq!(index_to_target(99), RecordTarget::Screen);

    for (codec, idx) in [
        (RecordCodec::Auto, 0),
        (RecordCodec::Av1, 1),
        (RecordCodec::Hevc, 2),
        (RecordCodec::H264, 3),
    ] {
        assert_eq!(codec_to_index(codec), idx);
        assert_eq!(index_to_codec(idx), codec);
    }
    assert_eq!(index_to_codec(42), RecordCodec::Auto);
}
