//! Unit tests for Home Card 1 attention-strip sanitization and display formatters.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::sanitize::{
    format_pacnew_samples_text, format_wireless_fix_error, format_wireless_perm_devices,
    sanitize_display_text,
};

#[test]
fn sanitize_collapses_whitespace_before_controls_and_trims_before_ellipsis() {
    let raw = " \t\r\n/etc/\u{202E}pacman\u{0007}.conf\u{00A0}\u{2003}\n.pacnew \u{2066}\u{061C} ";
    assert_eq!(sanitize_display_text(raw, 64), "/etc/pacman.conf .pacnew");

    // Truncation must trim any trailing space immediately before `'…'`.
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha  beta", 6), "alpha…");
    assert_eq!(sanitize_display_text("abc", 0), "");
    assert_eq!(sanitize_display_text("\r\n\t\u{202E}\u{001B}", 16), "");
}

#[test]
fn pacnew_samples_and_wireless_formatters_sanitize_and_keep_purity() {
    let paths = vec![
        " \t\u{202E}/etc/pacman.conf.pacnew\n ".to_string(),
        "\r\n\u{0007}".to_string(),
        "/etc/mkinitcpio.conf\u{2069}.pacnew".to_string(),
    ];
    assert_eq!(
        format_pacnew_samples_text(&paths, 2),
        Some("/etc/pacman.conf.pacnew, /etc/mkinitcpio.conf.pacnew (+2)".to_string())
    );
    assert_eq!(format_pacnew_samples_text(&["\t\r\n\u{202E}".into()], 0), None);

    assert_eq!(
        format_wireless_perm_devices(&["\u{202E}Razer\tViper\nV3", " \u{0000} ", "Keychron\u{00A0}K2"]),
        Some("Razer Viper V3, Keychron K2".to_string())
    );
    assert_eq!(format_wireless_perm_devices(&["", "\n\u{2066}"]), None);

    let err_zh = format_wireless_fix_error("", UiLocale::ZhCn);
    let err_en = format_wireless_fix_error("", UiLocale::EnUs);
    validate_single_language_copy(UiLocale::ZhCn, &err_zh).unwrap();
    validate_single_language_copy(UiLocale::EnUs, &err_en).unwrap();
    assert_eq!(
        format_wireless_fix_error("polkit\r\n\u{202E}failed:\tdenied", UiLocale::EnUs),
        "The fix did not complete: polkit failed: denied"
    );
}
