//! Tests for `card_profiles` display sanitization edge cases, truncation boundaries,
//! switch error toast formatting, topology signature extraction, and monotonic generation counters.
//!
//! - **Owns**: Offline regression tests covering `sanitize_display_text`,
//!   `format_switch_error_toast`, `topology_signature`, `advance_generation`, and `is_current_generation`.
//! - **Does NOT own**: Title/subtitle formatting, count badges, or codec/profile label
//!   localization (`codecs_and_labels.rs`).

use std::cell::Cell;

use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioSnapshot, PipeWireClockSettings};

use super::super::labels_sanitize::{
    BT_ADDR_MAX_CHARS, CARD_DESC_MAX_CHARS, PROFILE_LABEL_MAX_CHARS, TOAST_ERROR_MAX_CHARS,
    advance_generation, format_switch_error_toast, is_current_generation, sanitize_display_text,
    topology_signature,
};
use super::{ALL_17_BIDI_CHARS, GenCounter, assert_single_lang, make_sink, make_source};

#[test]
fn display_sanitization_strips_all_17_bidi_c0_c1_and_collapses_unicode_whitespace() {
    const {
        assert!(CARD_DESC_MAX_CHARS > 0);
        assert!(BT_ADDR_MAX_CHARS > 0);
        assert!(PROFILE_LABEL_MAX_CHARS >= CARD_DESC_MAX_CHARS);
        assert!(TOAST_ERROR_MAX_CHARS >= PROFILE_LABEL_MAX_CHARS);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
    }

    assert_eq!(sanitize_display_text("", 32), "");
    assert_eq!(sanitize_display_text("anything", 0), "");

    // Every canonical Bidi/invisible format char must be stripped individually without adding spaces.
    for ch in ALL_17_BIDI_CHARS {
        let input = format!("A{ch}B");
        assert_eq!(
            sanitize_display_text(&input, 32),
            "AB",
            "invisible char {ch:?} was not stripped"
        );
    }

    // Combined 17 Bidi chars plus C0/DEL/C1 controls (excluding \r/\n/\t/\u{0085} whitespace).
    let mut hostile = String::from("  \u{202E}USB\r\n\t\u{000B}\u{000C}\u{0085}");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    for code in 0x00_u32..=0x1F {
        if !matches!(code, 0x09..=0x0D)
            && let Some(c) = char::from_u32(code)
        {
            hostile.push(c);
        }
    }
    hostile.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        if code != 0x85
            && let Some(c) = char::from_u32(code)
        {
            hostile.push(c);
        }
    }
    hostile.push_str("DAC\u{00A0}\u{2003}\u{3000}Pro  ");
    assert_eq!(sanitize_display_text(&hostile, 64), "USB DAC Pro");

    // ALL Unicode whitespace (incl. \r, \n, \t, VT \u{000B}, FF \u{000C}, NEL \u{0085}, and
    // non-control spaces) collapses to single ASCII spaces BEFORE is_control() so tokens never fuse.
    assert_eq!(
        sanitize_display_text("a\rb\nc\td\u{00A0}e\u{2003}f\u{3000}g", 64),
        "a b c d e f g"
    );
    assert_eq!(
        sanitize_display_text("d\u{000B}e\u{000C}f\u{0085}g", 64),
        "d e f g"
    );

    // Controls/Bidi/whitespace-only inputs collapse strictly to empty.
    let mut only_invisible = String::from(" \r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}\x00\x07\x1b\x7f\u{009B}");
    for ch in ALL_17_BIDI_CHARS {
        only_invisible.push(ch);
    }
    assert_eq!(sanitize_display_text(&only_invisible, 64), "");
}

#[test]
fn display_sanitization_truncation_handles_scalar_and_space_before_ellipsis_boundaries() {
    const {
        assert!(TOAST_ERROR_MAX_CHARS == 200);
        assert!(BT_ADDR_MAX_CHARS == 64);
    }

    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("a ", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text(" a b", 1), "…");
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("ab", 2), "ab");
    assert_eq!(sanitize_display_text("abc", 2), "a…");
    assert_eq!(sanitize_display_text("a bc", 3), "a…");
    assert_eq!(sanitize_display_text("ab c", 3), "ab…");
    assert_eq!(sanitize_display_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_display_text("abcdef", 6), "abcdef");

    // Multi-byte CJK and 4-byte emoji truncate cleanly on Unicode scalar boundaries.
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("🎵🎶🎧🎤", 3), "🎵🎶…");
    assert_eq!(sanitize_display_text("🎵🎶 🎧", 3), "🎵🎶…");

    // Collapsing multiple whitespace chars right before the truncation cut never emits " …".
    let spaced = "word \r\n\t\u{00A0}  next \n tail";
    let capped = sanitize_display_text(spaced, 6);
    assert_eq!(capped, "word…");
    assert!(!capped.ends_with(" …"));

    // Exact constant limits for card descriptions, BT addresses, and toast errors.
    let long_ascii = "k".repeat(TOAST_ERROR_MAX_CHARS + 40);
    for limit in [
        CARD_DESC_MAX_CHARS,
        BT_ADDR_MAX_CHARS,
        PROFILE_LABEL_MAX_CHARS,
        TOAST_ERROR_MAX_CHARS,
    ] {
        let out = sanitize_display_text(&long_ascii, limit);
        assert_eq!(out.chars().count(), limit);
        assert!(out.ends_with('…'));
        // Sanitizer must be idempotent once bounded.
        assert_eq!(sanitize_display_text(&out, limit), out);
    }
}

#[test]
fn format_switch_error_toast_sanitizes_truncates_and_handles_empty_payloads() {
    let prefix_zh = "切换声卡配置失败：";
    let prefix_en = "Failed switching profile: ";

    let long_err = "pactl\r\nfailed\u{202E}\0\t".to_string() + &"x".repeat(TOAST_ERROR_MAX_CHARS + 32);
    let toast_zh = format_switch_error_toast(prefix_zh, prefix_en, &long_err, UiLocale::ZhCn);
    let body = toast_zh.strip_prefix(prefix_zh).unwrap_or_default();
    assert!(body.starts_with("pactl failed"));
    assert!(body.ends_with('…'));
    assert!(!body.ends_with(" …"));
    assert!(body.chars().count() <= TOAST_ERROR_MAX_CHARS);
    assert!(!body.contains(['\r', '\n', '\t', '\0', '\u{202E}']));

    let mut invisible_err = String::from(" \r\n\t\x00\u{0085}\u{009B}");
    for ch in ALL_17_BIDI_CHARS {
        invisible_err.push(ch);
    }
    let empty_zh = format_switch_error_toast(prefix_zh, prefix_en, &invisible_err, UiLocale::ZhCn);
    let empty_en = format_switch_error_toast(prefix_zh, prefix_en, &invisible_err, UiLocale::EnUs);
    assert_eq!(empty_zh, "切换声卡配置失败：未知错误");
    assert_eq!(empty_en, "Failed switching profile: unknown error");
    assert_single_lang(UiLocale::ZhCn, &empty_zh);
    assert_single_lang(UiLocale::EnUs, &empty_en);

    let clean_en = format_switch_error_toast(prefix_zh, prefix_en, "device busy\nretry", UiLocale::EnUs);
    assert_eq!(clean_en, "Failed switching profile: device busy retry");
    assert_single_lang(UiLocale::EnUs, &clean_en);
}

#[test]
fn topology_signature_excludes_monitor_sources_and_tracks_order() {
    let empty = AudioSnapshot::default();
    assert!(topology_signature(&empty).is_empty());

    let snap_a = AudioSnapshot {
        server_name: "PipeWire".to_string(),
        default_sink: Some("sink-1".to_string()),
        default_source: Some("mic-1".to_string()),
        sinks: vec![make_sink(1, "sink-1"), make_sink(2, "sink-2")],
        sources: vec![
            make_source(10, "sink-1.monitor", true),
            make_source(11, "mic-1", false),
            make_source(12, "sink-2.monitor", true),
            make_source(13, "mic-2", false),
        ],
        sink_inputs: vec![],
        overamp_enabled: false,
        clock: PipeWireClockSettings::default(),
    };
    let mut snap_b = snap_a.clone();
    snap_b.sources.push(make_source(14, "sink-3.monitor", true));
    snap_b.sinks[0].volume_percent = 12;

    assert_eq!(
        topology_signature(&snap_a),
        vec!["sink-1", "sink-2", "mic-1", "mic-2"]
    );
    assert_eq!(topology_signature(&snap_a), topology_signature(&snap_b));

    let mut snap_reordered = snap_a.clone();
    snap_reordered.sinks.swap(0, 1);
    assert_ne!(topology_signature(&snap_a), topology_signature(&snap_reordered));
}

#[test]
fn monotonic_generation_rejects_stale_tokens_and_handles_wraparound() {
    const {
        assert!(u64::MAX.wrapping_add(1) == 0);
        assert!(0_u64.wrapping_add(1) == 1);
    }

    let seq: GenCounter = Cell::new(0_u64);
    assert!(is_current_generation(&seq, 0));

    let g1 = advance_generation(&seq);
    assert_eq!(g1, 1);
    assert!(!is_current_generation(&seq, 0));
    assert!(is_current_generation(&seq, g1));

    let g2 = advance_generation(&seq);
    assert_eq!(g2, 2);
    assert!(!is_current_generation(&seq, g1));
    assert!(is_current_generation(&seq, g2));

    // Wraparound across u64::MAX -> 0 -> 1 must keep issuing distinct current tokens.
    let wrap_seq: GenCounter = Cell::new(u64::MAX - 1);
    let near_max = advance_generation(&wrap_seq);
    assert_eq!(near_max, u64::MAX);
    assert!(is_current_generation(&wrap_seq, u64::MAX));

    let wrapped = advance_generation(&wrap_seq);
    assert_eq!(wrapped, 0);
    assert!(!is_current_generation(&wrap_seq, u64::MAX));
    assert!(is_current_generation(&wrap_seq, wrapped));

    let post_wrap = advance_generation(&wrap_seq);
    assert_eq!(post_wrap, 1);
    assert!(!is_current_generation(&wrap_seq, wrapped));
    assert!(is_current_generation(&wrap_seq, post_wrap));
}
