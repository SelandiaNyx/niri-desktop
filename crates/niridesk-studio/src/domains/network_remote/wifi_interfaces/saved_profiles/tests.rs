//! Focused unit tests for `network_remote::wifi_interfaces::saved_profiles`.
//!
//! - **Owns**: Verification of whitespace-first bounded Unicode Bidi/format/control sanitization,
//!   empty/invisible fallback labeling, UUID/device sanitization, and pure single-language copy
//!   for toasts, confirmation headings, and sanitized error messages.
//! - **Does NOT own**: Live NetworkManager D-Bus integration or GTK display-server tests.
//! - **Safety & fault-isolation boundaries**: Pure offline tests with zero side effects.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::format::{
    PROFILE_DEVICE_MAX_CHARS, PROFILE_NAME_MAX_CHARS, PROFILE_UUID_MAX_CHARS,
    ProfileActionErrorKind, format_autoconnect_toast, format_delete_heading, format_delete_toast,
    format_disconnect_heading, format_profile_device_display, format_profile_error,
    format_profile_name_display, format_profile_uuid_tooltip, format_toggle_toast,
    sanitize_profile_display_text,
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn sanitize_profile_display_text_is_whitespace_first_bidi_safe_and_bounded() {
    let dirty = "  Office\r\n\t\u{061C}\u{200B}\u{200E}\u{200F}\u{202A}\u{202E}\u{2066}\u{2069}\u{FEFF}\u{0007}VPN\u{00A0}\u{00A0}5G  ";
    let clean = sanitize_profile_display_text(dirty, PROFILE_NAME_MAX_CHARS);
    assert_eq!(clean, "Office VPN 5G");

    for forbidden in [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}',
        '\u{2069}', '\u{FEFF}', '\u{0007}', '\r', '\n', '\t',
    ] {
        assert!(
            !clean.contains(forbidden),
            "forbidden char {forbidden:?} leaked through sanitizer"
        );
    }

    assert_eq!(sanitize_profile_display_text("hello   world", 7), "hello…");
    assert_eq!(sanitize_profile_display_text("hello   world", 8), "hello w…");
    assert_eq!(sanitize_profile_display_text(" \u{202E}\n\t\u{FEFF} ", 32), "");
    assert_eq!(sanitize_profile_display_text("abc", 0), "");

    let long_name = "a".repeat(90);
    let capped = sanitize_profile_display_text(&long_name, PROFILE_NAME_MAX_CHARS);
    assert_eq!(capped.chars().count(), PROFILE_NAME_MAX_CHARS);
    assert!(capped.ends_with('…'));
}

#[test]
fn profile_metadata_formatters_tag_real_names_and_keep_bounds() {
    let raw_uuid = "12345678-1234-1234-1234-1234567890ab";
    let raw_name = "  Lab\u{202E}\tEth  ";
    let (display_name, is_real) = format_profile_name_display(raw_name, UiLocale::EnUs);
    assert_eq!(display_name, "Lab Eth");
    assert!(is_real);
    // Raw identifier contract: callers must still hold the untouched raw string for D-Bus.
    assert_eq!(raw_name, "  Lab\u{202E}\tEth  ");
    assert_eq!(format_profile_uuid_tooltip(raw_uuid), raw_uuid);

    let dirty_uuid = format!("  {raw_uuid}\u{202E}\n{}", "f".repeat(40));
    let safe_uuid = format_profile_uuid_tooltip(&dirty_uuid);
    assert!(!safe_uuid.contains('\u{202E}'));
    assert!(!safe_uuid.contains('\n'));
    assert_eq!(safe_uuid.chars().count(), PROFILE_UUID_MAX_CHARS);

    let dirty_dev = format!("  wlan0\u{2066}\t{}", "9".repeat(60));
    let safe_dev = format_profile_device_display(&dirty_dev);
    assert!(safe_dev.starts_with("wlan0 "));
    assert!(!safe_dev.contains('\u{2066}'));
    assert_eq!(safe_dev.chars().count(), PROFILE_DEVICE_MAX_CHARS);

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let (fallback, is_real_fallback) =
            format_profile_name_display(" \u{202E}\u{200B}\r\n ", loc);
        assert!(!is_real_fallback);
        assert!(!fallback.is_empty());
        assert_eq!(validate_single_language_copy(d_loc, &fallback), Ok(()));
    }
}

#[test]
fn profile_toasts_headings_and_errors_are_single_language_and_sanitized() {
    let zh_samples = [
        format_autoconnect_toast("家用网络", true, UiLocale::ZhCn),
        format_autoconnect_toast("家用网络", false, UiLocale::ZhCn),
        format_toggle_toast("家用网络", true, UiLocale::ZhCn),
        format_toggle_toast("家用网络", false, UiLocale::ZhCn),
        format_delete_toast("家用网络", UiLocale::ZhCn),
        format_disconnect_heading("家用网络", UiLocale::ZhCn),
        format_delete_heading("家用网络", UiLocale::ZhCn),
        format_profile_error("权限不足", ProfileActionErrorKind::Autoconnect, UiLocale::ZhCn),
        format_profile_error("连接超时", ProfileActionErrorKind::Toggle, UiLocale::ZhCn),
        format_profile_error("配置正忙", ProfileActionErrorKind::Delete, UiLocale::ZhCn),
    ];
    for sample in zh_samples {
        assert_eq!(
            validate_single_language_copy(DesignLocale::ZhCn, &sample),
            Ok(()),
            "ZhCn copy failed audit: {sample}"
        );
    }

    let en_samples = [
        format_autoconnect_toast("Home Wi-Fi", true, UiLocale::EnUs),
        format_autoconnect_toast("Home Wi-Fi", false, UiLocale::EnUs),
        format_toggle_toast("Home Wi-Fi", true, UiLocale::EnUs),
        format_toggle_toast("Home Wi-Fi", false, UiLocale::EnUs),
        format_delete_toast("Home Wi-Fi", UiLocale::EnUs),
        format_disconnect_heading("Home Wi-Fi", UiLocale::EnUs),
        format_delete_heading("Home Wi-Fi", UiLocale::EnUs),
        format_profile_error("dbus\u{202E}\nerror", ProfileActionErrorKind::Autoconnect, UiLocale::EnUs),
        format_profile_error("dbus\u{202E}\nerror", ProfileActionErrorKind::Toggle, UiLocale::EnUs),
        format_profile_error("dbus\u{202E}\nerror", ProfileActionErrorKind::Delete, UiLocale::EnUs),
    ];
    for sample in en_samples {
        assert!(!sample.contains('\u{202E}'));
        assert!(!sample.contains('\n'));
        assert_eq!(
            validate_single_language_copy(DesignLocale::EnUs, &sample),
            Ok(()),
            "EnUs copy failed audit: {sample}"
        );
    }
}
