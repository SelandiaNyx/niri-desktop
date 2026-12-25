//! Unit tests for `card_profiles`: display sanitization (whitespace-first Bidi/control stripping,
//! trailing-space trim before `'…'`, raw backend name preservation) and monotonic generation /
//! topology signature helpers.
//!
//! - **Owns**: Pure regression tests for `card_profiles/labels_sanitize.rs`.
//! - **Does NOT own**: Parent single-language badge/profile label tests (`devices_profiles/tests.rs`).

use std::cell::Cell;

use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioCardBus, AudioCardInfo, AudioCardProfileInfo};

use super::labels_sanitize::{
    TOAST_ERROR_MAX_CHARS, advance_generation, format_card_subtitle, format_profile_dropdown_label,
    format_switch_error_toast, is_current_generation, localize_card_profile_label,
    sanitize_card_title, sanitize_display_text,
};

#[test]
fn display_sanitization_collapses_whitespace_strips_bidi_and_preserves_raw_names() {
    assert_eq!(sanitize_display_text("anything", 0), "");

    // Line breaks, tabs, and non-control whitespace collapse to ASCII spaces BEFORE is_control().
    let hostile = "  \r\nUSB\t\u{202E}DAC\u{2066}\u{2069}\u{200F}\u{061C}\0\x07\u{0085}\u{009B}\t\n  Pro\u{00A0}\u{00A0}Mk2  ";
    assert_eq!(sanitize_display_text(hostile, 64), "USB DAC Pro Mk2");

    // Trailing space before appended ellipsis must be trimmed.
    assert_eq!(sanitize_display_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_display_text("abcdef", 6), "abcdef");

    // Controls-only string sanitizes to empty.
    assert_eq!(sanitize_display_text("\u{202E}\0\x07\r\n\t ", 32), "");

    let raw_name = "output:vendor\r\nmode\u{202E}";
    let profile = AudioCardProfileInfo {
        name: raw_name.to_string(),
        description: "Vendor\r\n\u{202E}Mode\tCustom".to_string(),
        sinks: 1,
        sources: 0,
        priority: 10,
        available: true,
        active: true,
        bluetooth_codec: None,
    };
    let card = AudioCardInfo {
        index: 7,
        name: "alsa_card.usb-raw\nname".to_string(),
        description: "\t\r\nHostile\u{202E}Card\u{00A0}\u{00A0}1  ".to_string(),
        driver: "alsa".to_string(),
        bus: AudioCardBus::Usb,
        bus_raw: Some("usb".to_string()),
        icon_name: None,
        active_profile: Some(raw_name.to_string()),
        bluetooth_address: Some("11:22:33:44:55:66\u{202E}\r\n".to_string()),
        profiles: vec![profile.clone()],
    };

    // Raw identifiers passed to backend remain completely untouched.
    assert_eq!(profile.name, raw_name);
    assert_eq!(card.name, "alsa_card.usb-raw\nname");

    // Display helpers sanitize every untrusted field and mark user content.
    assert_eq!(sanitize_card_title(&card), "HostileCard 1");
    let (lbl, is_user) = localize_card_profile_label(&profile, UiLocale::EnUs);
    assert!(is_user);
    assert_eq!(lbl, "Vendor Mode Custom");
    let (dd_zh, dd_user) = format_profile_dropdown_label(&profile, UiLocale::ZhCn);
    assert!(dd_user);
    assert_eq!(dd_zh, "声卡模式 (output:vendor mode)");
    let (sub, sub_user) = format_card_subtitle(&card, UiLocale::EnUs);
    assert!(sub_user);
    assert!(sub.contains("Vendor Mode Custom"));
    assert!(sub.contains("11:22:33:44:55:66"));
    assert!(!sub.contains(['\r', '\n', '\t', '\u{202E}']));

    let long_err = "pactl\r\nfailed\u{202E}\0\t".to_string() + &"x".repeat(TOAST_ERROR_MAX_CHARS + 32);
    let toast_zh = format_switch_error_toast(
        "切换声卡配置失败：",
        "Failed switching profile: ",
        &long_err,
        UiLocale::ZhCn,
    );
    let body = toast_zh
        .strip_prefix("切换声卡配置失败：")
        .unwrap_or_default();
    assert!(body.starts_with("pactl failed"));
    assert!(body.ends_with('…'));
    assert!(body.chars().count() <= TOAST_ERROR_MAX_CHARS);
    assert!(!body.contains(['\r', '\n', '\t', '\0', '\u{202E}']));

    assert_eq!(
        format_switch_error_toast(
            "切换声卡配置失败：",
            "Failed switching profile: ",
            "\u{202E}\r\n\0",
            UiLocale::EnUs
        ),
        "Failed switching profile: unknown error"
    );
}

#[test]
fn monotonic_generation_rejects_stale_tokens_and_handles_wraparound() {
    let seq = Cell::new(0_u64);
    let g1 = advance_generation(&seq);
    assert_eq!(g1, 1);
    assert!(is_current_generation(&seq, g1));

    let g2 = advance_generation(&seq);
    assert_eq!(g2, 2);
    assert!(!is_current_generation(&seq, g1));
    assert!(is_current_generation(&seq, g2));

    // Wraparound boundary must continue issuing distinct current tokens without stalling.
    let wrap_seq = Cell::new(u64::MAX);
    let wrapped = advance_generation(&wrap_seq);
    assert_eq!(wrapped, 0);
    assert!(!is_current_generation(&wrap_seq, u64::MAX));
    assert!(is_current_generation(&wrap_seq, wrapped));
}
