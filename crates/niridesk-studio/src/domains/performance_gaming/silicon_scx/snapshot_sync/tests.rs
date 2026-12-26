//! Unit tests for `silicon_scx::snapshot_sync` sysfs sanitization and clock badge formatting.

use niridesk_ipc::UiLocale;

use super::super::formatters::{
    MAX_SYSFS_DISPLAY_CHARS, sanitize_display_text_bounded, sanitize_sysfs_display_token,
};
use super::weak_widgets::format_cpu_freq_badge;

#[test]
fn sysfs_display_token_sanitizes_all_canonical_bidi_and_control_chars() {
    let dirty = "  lavd\u{202E}\u{0007}\n\t1.2.3\u{2066}   x86_64\u{061C}\u{200B}\u{200C}\u{200D}\u{2060}\u{FEFF}  ";
    assert_eq!(sanitize_sysfs_display_token(dirty), "lavd 1.2.3 x86_64");

    let all_17 = "\r\n\t\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}";
    assert_eq!(sanitize_sysfs_display_token(all_17), "");

    let long: String = "x".repeat(MAX_SYSFS_DISPLAY_CHARS + 24);
    let capped = sanitize_sysfs_display_token(&long);
    assert_eq!(capped.chars().count(), MAX_SYSFS_DISPLAY_CHARS);
    assert!(capped.ends_with('…'));

    assert_eq!(sanitize_display_text_bounded("a bc", 3), "a…");
    assert_eq!(sanitize_display_text_bounded("hello\u{200B}", 5), "hello");
}

#[test]
fn cpu_freq_badge_formats_valid_and_zero_max_clocks() {
    assert_eq!(
        format_cpu_freq_badge(3600, 800, 5200, UiLocale::EnUs),
        "3600 MHz (800–5200 MHz)"
    );
    assert_eq!(
        format_cpu_freq_badge(0, 0, 0, UiLocale::ZhCn),
        "频率未知"
    );
    assert_eq!(
        format_cpu_freq_badge(0, 0, 0, UiLocale::EnUs),
        "Clock N/A"
    );
}
