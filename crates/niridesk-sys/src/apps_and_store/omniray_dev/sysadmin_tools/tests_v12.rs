//! Unit tests for Omni-Ray Offline Toolkit v12 (`text_metrics.rs`):
//! UTF-8/CJK/emoji `wc` metrics, `rot13` cipher round-trip & canonical 17 Bidi/BOM/ZWSP & control
//! sanitization, bidirectional `dur` converter (`u128` ms math, overflow, duplicates, negatives),
//! bare-word anti-hijack invariants, and oversized input rejection.

use super::text_metrics::{eval_dur, eval_rot13, eval_wc};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

#[test]
fn wc_counts_ascii_cjk_emoji_and_utf16_units() {
    let ascii = try_eval_dev_tool("wc hello world").expect("ascii wc");
    assert_eq!(ascii.primary_output, "11 chars · 11 B · 2 words");
    assert_eq!(ascii.subtitle, "ASCII 11 · non-ASCII 0 · UTF-16 11");
    assert!(ascii.color.is_none());

    let mixed = try_eval_dev_tool("WC 你好 🦀").expect("mixed wc");
    assert_eq!(mixed.primary_output, "4 chars · 11 B · 2 words");
    assert_eq!(mixed.subtitle, "ASCII 1 · non-ASCII 3 · UTF-16 5");
    assert!(mixed.color.is_none());

    let multi_ws = eval_wc("a\tb\n  c").expect("whitespace wc");
    assert_eq!(multi_ws.primary_output, "7 chars · 7 B · 3 words");
    assert_eq!(multi_ws.subtitle, "ASCII 7 · non-ASCII 0 · UTF-16 7");

    let emoji = eval_wc("🦀").expect("emoji wc");
    assert_eq!(emoji.primary_output, "1 chars · 4 B · 1 words");
    assert_eq!(emoji.subtitle, "ASCII 0 · non-ASCII 1 · UTF-16 2");
}

#[test]
fn rot13_round_trips_preserves_unicode_and_strips_controls_and_bidi() {
    let encoded = try_eval_dev_tool("rot13 Hello, 你好 123! 🦀").expect("rot13 encode");
    assert_eq!(encoded.primary_output, "Uryyb, 你好 123! 🦀");
    assert_eq!(
        encoded.subtitle,
        format!(
            "ROT13 · {} chars · {} B",
            encoded.primary_output.chars().count(),
            encoded.primary_output.len()
        )
    );
    assert!(encoded.color.is_none());

    let decoded = try_eval_dev_tool(&format!("ROT13 {}", encoded.primary_output))
        .expect("rot13 decode");
    assert_eq!(decoded.primary_output, "Hello, 你好 123! 🦀");

    let alpha_low = eval_rot13("abcdefghijklmnopqrstuvwxyz").expect("alpha lower");
    assert_eq!(alpha_low.primary_output, "nopqrstuvwxyzabcdefghijklm");
    let alpha_up = eval_rot13("ABCDEFGHIJKLMNOPQRSTUVWXYZ").expect("alpha upper");
    assert_eq!(alpha_up.primary_output, "NOPQRSTUVWXYZABCDEFGHIJKLM");

    // Strip all 17 canonical Bidi/BOM/ZWSP chars plus C0/DEL/C1 controls before rotating.
    let dirty = "Abc\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}\u{009B}Xyz";
    let cleaned = eval_rot13(dirty).expect("dirty rot13");
    assert_eq!(cleaned.primary_output, "NopKlm");
    assert_eq!(cleaned.subtitle, "ROT13 · 6 chars · 6 B");
    for text in [&cleaned.primary_output, &cleaned.subtitle] {
        assert!(!text.chars().any(char::is_control));
        assert!(!text.chars().any(is_bidi_or_invisible));
    }

    let only_dirty =
        "\u{061C}\u{200B}\u{202E}\u{2066}\u{2069}\u{FEFF}\u{0000}\u{001B}\u{007F}\u{009B}   ";
    assert!(eval_rot13(only_dirty).is_none());
}

#[test]
fn dur_converts_seconds_and_human_expressions_bidirectionally() {
    let zero = try_eval_dev_tool("dur 0").expect("dur 0");
    assert_eq!(zero.primary_output, "0s");
    assert_eq!(zero.subtitle, "0s · 0 ms · 0 min · 0 hr");
    assert!(zero.color.is_none());

    let hour_min_sec = try_eval_dev_tool("dur 3661").expect("dur 3661");
    assert_eq!(hour_min_sec.primary_output, "1h 1m 1s");
    assert_eq!(
        hour_min_sec.subtitle,
        "3661s · 3661000 ms · 61.02 min · 1.02 hr"
    );

    let day_hms = try_eval_dev_tool("DUR 90061").expect("dur 90061");
    assert_eq!(day_hms.primary_output, "1d 1h 1m 1s");
    assert_eq!(
        day_hms.subtitle,
        "90061s · 90061000 ms · 1501.02 min · 25.02 hr"
    );

    let week = eval_dur("604800").expect("dur week");
    assert_eq!(week.primary_output, "1w");
    assert_eq!(week.subtitle, "604800s · 604800000 ms · 10080 min · 168 hr");

    let human_spaced = try_eval_dev_tool("dur 1d 2h 30m").expect("dur 1d 2h 30m");
    assert_eq!(human_spaced.primary_output, "95400s");
    assert_eq!(
        human_spaced.subtitle,
        "95400s · 95400000 ms · 1590 min · 26.5 hr"
    );

    let ninety_min = try_eval_dev_tool("dur 90m").expect("dur 90m");
    assert_eq!(ninety_min.primary_output, "5400s");
    assert_eq!(ninety_min.subtitle, "5400s · 5400000 ms · 90 min · 1.5 hr");

    let compact = try_eval_dev_tool("dur 2h30m").expect("dur 2h30m");
    assert_eq!(compact.primary_output, "9000s");
    assert_eq!(compact.subtitle, "9000s · 9000000 ms · 150 min · 2.5 hr");

    let subsec = try_eval_dev_tool("dur 1500ms").expect("dur 1500ms");
    assert_eq!(subsec.primary_output, "1.5s");
    assert_eq!(subsec.subtitle, "1.5s · 1500 ms · 0.025 min · 0.0004 hr");

    let exact_ms = eval_dur("1000ms").expect("dur 1000ms");
    assert_eq!(exact_ms.primary_output, "1s");
    assert_eq!(eval_dur("1m 500ms").expect("1m 500ms").primary_output, "60.5s");
    assert_eq!(eval_dur("1w 2d 3h 4m 5s 6ms").expect("all units").primary_output, "788645.006s");
    assert_eq!(eval_dur("  2H 30M  ").expect("uppercase trimmed").primary_output, "9000s");
}

#[test]
fn dur_rejects_negative_unknown_duplicate_malformed_overflow_and_long_inputs() {
    let invalid = [
        "-1",
        "-5s",
        "1h -5m",
        "1.5h",
        "1y",
        "10min",
        "5sec",
        "1h 2x",
        "1h 2h",
        "30m 15M",
        "1s 2s",
        "5ms 10ms",
        "h",
        "ms",
        "1h 20",
        "1h 20 30m",
        "1hé",
        "340282366920938463463374607431768211455s",
        "340282366920938463463374607431768211455ms 1s",
        "999999999999999999999999999999999999999",
    ];
    for bad in invalid {
        assert!(eval_dur(bad).is_none(), "invalid dur {bad:?} must fail");
    }

    // Exact boundary at 128 trimmed bytes succeeds; 129 bytes fails.
    let dur_at_limit = format!("{}1s", "0".repeat(126));
    assert_eq!(dur_at_limit.len(), 128);
    assert_eq!(
        eval_dur(&dur_at_limit).expect("128-byte dur").primary_output,
        "1s"
    );
    let dur_over_limit = format!("{}1s", "0".repeat(127));
    assert_eq!(dur_over_limit.len(), 129);
    assert!(eval_dur(&dur_over_limit).is_none());
}

#[test]
fn v12_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "wc", "rot13", "dur", "WC", "ROT13", "DUR", "wc   ", "rot13   ", "dur   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare/empty query {bare:?} must return None"
        );
    }

    assert!(eval_wc("").is_none());
    assert!(eval_wc("   \t\n").is_none());
    assert!(eval_rot13("").is_none());
    assert!(eval_rot13("   \t\n").is_none());
    assert!(eval_dur("").is_none());
    assert!(eval_dur("   \t\n").is_none());

    let at_limit = "a".repeat(MAX_DEV_INPUT_BYTES);
    assert!(eval_wc(&at_limit).is_some());
    assert!(eval_rot13(&at_limit).is_some());

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_wc(&over_limit).is_none());
    assert!(eval_rot13(&over_limit).is_none());
    assert!(eval_dur(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("wc {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("rot13 {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("dur {over_limit}")).is_none());
}
