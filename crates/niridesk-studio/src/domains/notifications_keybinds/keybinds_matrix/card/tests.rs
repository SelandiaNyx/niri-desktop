//! Unit tests for `keybinds_matrix::card` display sanitization, save warning/error formatting,
//! and raw KDL chord/command preservation.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{split_command_args, validate_custom_keybind_chord};

use super::sanitize::{
    KEYBIND_ERROR_MAX_CHARS, format_save_error_message, format_save_warnings_message,
    sanitize_keybind_display_text,
};

#[test]
fn sanitize_keybind_display_text_collapses_whitespace_strips_bidi_and_trims_ellipsis() {
    let dirty = "  \u{202E}err\x00line\r\n\t\u{2066}next\x1B\u{200F}   \u{061C}end\x7F\u{0085}\u{009B}  ";
    let cleaned = sanitize_keybind_display_text(dirty, 80);
    assert_eq!(cleaned, "errline next end");
    assert!(
        cleaned
            .chars()
            .all(|c| !c.is_control() && !('\u{202A}'..='\u{202E}').contains(&c))
    );

    // Truncation must trim trailing space immediately before '…' and respect max_chars.
    assert_eq!(sanitize_keybind_display_text("abc defgh", 5), "abc…");
    assert_eq!(sanitize_keybind_display_text("anything", 0), "");
    assert_eq!(sanitize_keybind_display_text("\r\n\t\u{202A}\x07", 20), "");
}

#[test]
fn format_save_feedback_sanitizes_details_and_raw_kdl_inputs_stay_intact() {
    for loc in UiLocale::ALL {
        assert_eq!(format_save_warnings_message(None, None, loc), None);

        let warn_msg = format_save_warnings_message(
            Some("bad\r\n\u{202E}kdl\x07"),
            Some("ipc\t\u{2066}down"),
            loc,
        )
        .unwrap();
        assert!(!warn_msg.contains('\r') && !warn_msg.contains('\n') && !warn_msg.contains('\t'));
        assert!(!warn_msg.contains('\u{202E}') && !warn_msg.contains('\u{2066}'));
        match loc {
            UiLocale::ZhCn => {
                assert!(warn_msg.contains("解析：bad kdl"));
                assert!(warn_msg.contains("重载：ipc down"));
            }
            UiLocale::EnUs => {
                assert!(warn_msg.contains("parse: bad kdl"));
                assert!(warn_msg.contains("reload: ipc down"));
            }
        }
        let clean_warn = format_save_warnings_message(Some("1"), Some("2"), loc).unwrap();
        assert_eq!(validate_single_language_copy(loc, &clean_warn), Ok(()));

        let oversized = format!("{} {}", "x".repeat(KEYBIND_ERROR_MAX_CHARS + 20), "tail");
        let err_msg = format_save_error_message(&oversized, loc);
        assert!(err_msg.contains('…'));
        assert!(err_msg.chars().all(|c| !c.is_control()));

        // Base copy with numeric error code remains strictly single-language compliant.
        let clean_err = format_save_error_message("1", loc);
        assert!(clean_err.ends_with("(1)"));
        assert_eq!(validate_single_language_copy(loc, &clean_err), Ok(()));
    }

    // Raw chords/actions passed directly to niridesk-sys remain strictly validated and verbatim.
    assert_eq!(
        validate_custom_keybind_chord("Mod+Shift+T").unwrap(),
        "Mod+Shift+T"
    );
    assert!(validate_custom_keybind_chord("Mod+Shift T").is_err());
    assert_eq!(
        split_command_args("alacritty -e \"tmux new\"").unwrap(),
        vec!["alacritty", "-e", "tmux new"]
    );
}
