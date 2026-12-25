//! Headless unit tests for `card_build` Bidi/control sanitization and single-language copy purity.
//!
//! - **Covers**: Whitespace-first Bidi/control stripping, loop-bounded truncation with ellipsis,
//!   `format_safe_polkit_err` cancellation/failure formatting, and strict `validate_single_language_copy`
//!   checks across every static copy helper in `copy.rs`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemOpsError;

use super::copy::*;
use super::sanitize::{format_safe_polkit_err, sanitize_toast_error_text};

#[test]
fn sanitize_toast_error_text_collapses_whitespace_before_stripping_bidi_and_controls() {
    // Newlines, tabs, CR, and NBSP separate tokens BEFORE control chars/Bidi are removed.
    let raw = "  pkexec\r\n\t\u{00A0}failed\u{202E}with\u{0007}\u{200B}code\u{2066}127\u{2069}  ";
    assert_eq!(sanitize_toast_error_text(raw, 64), "pkexec failedwithcode127");

    // Pure whitespace, control chars, and Bidi markers collapse to empty.
    assert_eq!(
        sanitize_toast_error_text("\r\n\t\u{0000}\u{202A}\u{2067}\u{FEFF}\u{061C}", 64),
        ""
    );

    // Bounded truncation reserves ellipsis and trims trailing whitespace before '…'.
    assert_eq!(sanitize_toast_error_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_toast_error_text("abcdefgh", 5), "abcd…");
    assert_eq!(sanitize_toast_error_text("abc", 3), "abc");
    assert_eq!(sanitize_toast_error_text("abcd", 1), "…");
    assert_eq!(sanitize_toast_error_text("abc", 0), "");

    // Multibyte characters truncate on scalar boundaries without panicking.
    assert_eq!(sanitize_toast_error_text("权限不足需要管理员授权", 6), "权限不足需…");
}

#[test]
fn format_safe_polkit_err_handles_cancel_sanitizes_detail_and_drops_empty_separator() {
    let cancel = SystemOpsError::PermissionDenied("user dismissed\u{202E}\n".into());
    for loc in UiLocale::ALL {
        let msg = format_safe_polkit_err(
            &cancel,
            UDEV_CANCEL_ZH,
            UDEV_CANCEL_EN,
            UDEV_FAIL_ZH,
            UDEV_FAIL_EN,
            loc,
        );
        assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        assert!(!msg.contains('\u{202E}'));
        assert!(!msg.contains('\n'));
    }

    let dirty = SystemOpsError::CommandFailed("exit\n1\u{202E}\u{0007}boom".into());
    let en = format_safe_polkit_err(
        &dirty,
        BLUEZ_CANCEL_ZH,
        BLUEZ_CANCEL_EN,
        BLUEZ_FAIL_ZH,
        BLUEZ_FAIL_EN,
        UiLocale::EnUs,
    );
    assert_eq!(
        en,
        "Failed updating BlueZ experimental setting: command failed: exit 1boom"
    );

    let zh = format_safe_polkit_err(
        &dirty,
        BLUEZ_CANCEL_ZH,
        BLUEZ_CANCEL_EN,
        BLUEZ_FAIL_ZH,
        BLUEZ_FAIL_EN,
        UiLocale::ZhCn,
    );
    assert_eq!(
        zh,
        "更新蓝牙电量协议失败：command failed: exit 1boom"
    );
}

#[test]
fn card_build_copy_helpers_pass_strict_single_language_validation() {
    for loc in UiLocale::ALL {
        let mut samples = vec![
            card_title(loc),
            card_subtitle(loc),
            probing_badge_copy(loc),
            refresh_button_label(loc),
            devices_group_title(loc),
            upower_probing_badge(loc),
            devices_probing_caption(loc),
            readiness_group_title(loc),
            bluez_row_title(loc),
            bluez_checking_desc(loc),
            udev_row_title(loc),
            udev_row_desc(loc),
            udev_install_button_label(loc),
            read_only_tooltip(loc),
            unreported_group_title(loc),
            udev_install_success_toast(loc),
        ];
        let (udev_h, udev_b, udev_a) = udev_install_dialog_copy(loc);
        samples.extend([udev_h, udev_b, udev_a]);

        for desired in [true, false] {
            let (h, b, a) = bluez_toggle_dialog_copy(desired, loc);
            samples.extend([h, b, a, bluez_toggle_success_toast(desired, loc)]);
        }

        let (udev_c, udev_f, bz_c, bz_f) = match loc {
            UiLocale::ZhCn => (UDEV_CANCEL_ZH, UDEV_FAIL_ZH, BLUEZ_CANCEL_ZH, BLUEZ_FAIL_ZH),
            UiLocale::EnUs => (UDEV_CANCEL_EN, UDEV_FAIL_EN, BLUEZ_CANCEL_EN, BLUEZ_FAIL_EN),
        };
        samples.extend([udev_c, udev_f, bz_c, bz_f]);

        for s in samples {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "card_build copy failed ({loc:?}): {s:?}"
            );
        }
    }
}
