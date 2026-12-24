//! Unit tests for `silicon_scx::snapshot_sync` sysfs sanitization and clock badge formatting.

use niridesk_ipc::UiLocale;

use super::weak_widgets::{
    MAX_SYSFS_DISPLAY_CHARS, format_cpu_freq_badge, sanitize_sysfs_display_token,
};

#[test]
fn sysfs_display_token_sanitizes_bidi_and_control_chars() {
    let dirty = "  lavd\u{202E}\u{0007}\n\t1.2.3\u{2066}   x86_64\u{061C}  ";
    assert_eq!(sanitize_sysfs_display_token(dirty), "lavd1.2.3 x86_64");

    let long: String = "x".repeat(MAX_SYSFS_DISPLAY_CHARS + 24);
    assert_eq!(
        sanitize_sysfs_display_token(&long).chars().count(),
        MAX_SYSFS_DISPLAY_CHARS
    );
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
