//! Focused headless unit tests for `ai_drawer::widgets_and_wire`.
//!
//! ## What This Module Owns
//! - Pure tests for `reply_cache::record_reply_duration` (overwrite-in-place, oldest-id eviction
//!   with sparse/negative/extreme IDs, reverse-order insertion, zero/max durations, and capacity).
//! - Pure tests for `prompt_input::resolve_effective_prompt` (whitespace/control/Bidi emptiness
//!   checks, hardware-over-system diagnostic precedence, full flag matrix, Unicode whitespace, and
//!   monolingual `zh_CN`/`en_US` fallback copy).
//! - Pure tests for `header_and_sessions::sanitize_session_title` (collapsing `\r`/`\n`/`\t` and
//!   non-control Unicode whitespace vs stripping `\x0B`/`\x0C`/`\u{0085}`, other controls, and the
//!   canonical 17 Bidi/invisible format characters).
//!
//! ## What This Module Does NOT Own
//! - GTK widget rendering or compositor lifecycle tests (`super::super::lifecycle_tests`).

use std::collections::HashMap;

use niridesk_ipc::UiLocale;

use super::header_and_sessions::sanitize_session_title;
use super::prompt_input::resolve_effective_prompt;
use super::reply_cache::{MAX_REPLY_DURATIONS_CACHE, record_reply_duration};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

type DurationMap = HashMap<i64, u64>;

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

#[test]
fn reply_cache_capacity_constant_is_usable() {
    const {
        assert!(MAX_REPLY_DURATIONS_CACHE >= 2);
    }
}

#[test]
fn resolve_effective_prompt_prefers_hw_diag_over_sys_diag_when_blank() {
    assert_eq!(
        resolve_effective_prompt("   \n\t ", true, true, UiLocale::ZhCn),
        "请分析附带的脱敏硬件与系统诊断报告，并定位潜在问题或优化建议。"
    );
    assert_eq!(
        resolve_effective_prompt("", true, true, UiLocale::EnUs),
        "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations."
    );
    // Hardware diagnostic alone also triggers the hardware fallback.
    assert_eq!(
        resolve_effective_prompt("\t", false, true, UiLocale::ZhCn),
        "请分析附带的脱敏硬件与系统诊断报告，并定位潜在问题或优化建议。"
    );
    assert_eq!(
        resolve_effective_prompt(" ", false, true, UiLocale::EnUs),
        "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations."
    );
}

#[test]
fn resolve_effective_prompt_uses_sys_diag_fallback_only_when_hw_diag_off() {
    assert_eq!(
        resolve_effective_prompt("  ", true, false, UiLocale::ZhCn),
        "请分析当前系统与桌面运行状态并给出优化建议。"
    );
    assert_eq!(
        resolve_effective_prompt("", true, false, UiLocale::EnUs),
        "Analyze the current desktop and hardware status and suggest optimizations."
    );
}

#[test]
fn resolve_effective_prompt_preserves_trimmed_user_text_and_empty_without_flags() {
    assert_eq!(
        resolve_effective_prompt("  why is gpu idle?  ", true, true, UiLocale::EnUs),
        "why is gpu idle?"
    );
    assert_eq!(
        resolve_effective_prompt("   ", false, false, UiLocale::ZhCn),
        ""
    );
}

#[test]
fn resolve_effective_prompt_trims_unicode_whitespace_and_keeps_internal_newlines() {
    assert_eq!(
        resolve_effective_prompt("\u{00A0}\u{3000}\r\n  ", true, false, UiLocale::EnUs),
        "Analyze the current desktop and hardware status and suggest optimizations."
    );
    assert_eq!(
        resolve_effective_prompt("  第一行\n  第二行\t内容  ", true, true, UiLocale::ZhCn),
        "第一行\n  第二行\t内容"
    );
    assert_eq!(
        resolve_effective_prompt("\u{3000}🎧 检查\u{00A0}", false, false, UiLocale::ZhCn),
        "🎧 检查"
    );
}

#[test]
fn resolve_effective_prompt_fallback_copy_stays_strictly_monolingual() {
    for (sys, hw) in [(false, true), (true, true), (true, false)] {
        let zh = resolve_effective_prompt("", sys, hw, UiLocale::ZhCn);
        let en = resolve_effective_prompt("", sys, hw, UiLocale::EnUs);
        assert!(has_cjk(&zh), "zh fallback missing CJK for ({sys},{hw}): {zh}");
        assert!(!has_cjk(&en), "en fallback leaked CJK for ({sys},{hw}): {en}");
    }
}

#[test]
fn resolve_effective_prompt_full_flag_matrix_matches_expected_emptiness() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for sys in [false, true] {
            for hw in [false, true] {
                let blank = resolve_effective_prompt(" \n\t ", sys, hw, loc);
                assert_eq!(blank.is_empty(), !(sys || hw));
                let text = resolve_effective_prompt("  ping  ", sys, hw, loc);
                assert_eq!(text, "ping");
            }
        }
    }
}

#[test]
fn resolve_effective_prompt_treats_bidi_invisible_and_controls_as_empty() {
    for ch in ALL_17_BIDI {
        let only = ch.to_string();
        assert_eq!(
            resolve_effective_prompt(&only, true, true, UiLocale::EnUs),
            "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations.",
            "hw fallback failed for {ch:?}"
        );
        assert_eq!(
            resolve_effective_prompt(&only, true, false, UiLocale::ZhCn),
            "请分析当前系统与桌面运行状态并给出优化建议。",
            "sys fallback failed for {ch:?}"
        );
        assert_eq!(
            resolve_effective_prompt(&only, false, false, UiLocale::EnUs),
            "",
            "empty guard failed for {ch:?}"
        );
    }
    assert_eq!(
        resolve_effective_prompt(" \u{200B}\x00\x0B\x0C\u{0085}\u{FEFF}\t\n ", true, false, UiLocale::EnUs),
        "Analyze the current desktop and hardware status and suggest optimizations."
    );
    assert_eq!(
        resolve_effective_prompt(" \u{200B}\x07\u{202E} ", false, false, UiLocale::ZhCn),
        ""
    );
    // Visible text containing internal format chars is still forwarded unchanged after trim.
    assert_eq!(
        resolve_effective_prompt("  a\u{200B}b  ", true, true, UiLocale::EnUs),
        "a\u{200B}b"
    );
}

#[test]
fn sanitize_session_title_collapses_expected_ws_and_strips_other_controls_and_bidi() {
    // `\r`, `\n`, `\t` and non-control Unicode whitespace collapse to a single ASCII space.
    assert_eq!(
        sanitize_session_title("  alpha\r\n\tbeta\u{00A0}\u{3000}gamma  "),
        "alpha beta gamma"
    );
    // `\x0B`, `\x0C`, and `\u{0085}` are stripped as controls without inserting spaces.
    assert_eq!(
        sanitize_session_title("a\x0Bb\x0Cc\u{0085}d\x00e\x1Bf\x7Fg"),
        "abcdefg"
    );
    // Leading/trailing whitespace, controls, and Bidi formatters never emit edge spaces.
    let mut hostile = String::from("\r\n\t\u{00A0}\x0B\u{0085}");
    hostile.extend(ALL_17_BIDI);
    hostile.push_str("  hello");
    hostile.extend(ALL_17_BIDI);
    hostile.push_str("\x0C\u{0085}\tworld\x0B\r\n ");
    assert_eq!(sanitize_session_title(&hostile), "hello world");
    // Inputs with only whitespace, controls, and canonical 17 Bidi chars become empty.
    let mut empty_like = String::from(" \r\n\t\x0B\x0C\u{0085}\u{00A0}\u{3000}\x00\x7F");
    empty_like.extend(ALL_17_BIDI);
    assert_eq!(sanitize_session_title(&empty_like), "");
    // Bidi between two spaces does not double-space or leave artifacts.
    assert_eq!(sanitize_session_title("foo \u{202E} bar"), "foo bar");
}

#[test]
fn record_reply_duration_evicts_smallest_sparse_id_without_dropping_on_update() {
    let mut map = DurationMap::new();
    for i in 0..MAX_REPLY_DURATIONS_CACHE {
        record_reply_duration(&mut map, (i as i64 + 1) * 10, i as u64);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&10), Some(&0));

    // Updating an existing sparse ID keeps the ring full without evicting ID 10.
    record_reply_duration(&mut map, 50, 777);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&10), Some(&0));
    assert_eq!(map.get(&50), Some(&777));

    // Adding a new key evicts the smallest sparse key (10).
    let newest = (MAX_REPLY_DURATIONS_CACHE as i64 + 5) * 10;
    record_reply_duration(&mut map, newest, 1234);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&10), None);
    assert_eq!(map.get(&newest), Some(&1234));
}

#[test]
fn record_reply_duration_handles_singleton_zero_and_u64_max() {
    let mut map = DurationMap::new();
    record_reply_duration(&mut map, 1, 0);
    assert_eq!(map.len(), 1);
    assert_eq!(map.get(&1), Some(&0));

    record_reply_duration(&mut map, 1, u64::MAX);
    assert_eq!(map.len(), 1);
    assert_eq!(map.get(&1), Some(&u64::MAX));

    record_reply_duration(&mut map, 1, 0);
    assert_eq!(map.len(), 1);
    assert_eq!(map.get(&1), Some(&0));
}

#[test]
fn record_reply_duration_handles_negative_and_extreme_i64_ids() {
    let mut map = DurationMap::new();
    record_reply_duration(&mut map, i64::MIN, 11);
    record_reply_duration(&mut map, i64::MAX, 99);
    for i in 0..(MAX_REPLY_DURATIONS_CACHE as i64 - 2) {
        record_reply_duration(&mut map, -100 + i, i as u64);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&i64::MIN), Some(&11));

    // Next insert evicts `i64::MIN` (the smallest key).
    record_reply_duration(&mut map, 50_000, 500);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&i64::MIN), None);
    assert_eq!(map.get(&-100), Some(&0));
    assert_eq!(map.get(&i64::MAX), Some(&99));
    assert_eq!(map.get(&50_000), Some(&500));

    // Next insert evicts `-100`.
    record_reply_duration(&mut map, 50_001, 501);
    assert_eq!(map.get(&-100), None);
    assert_eq!(map.get(&50_001), Some(&501));
}

#[test]
fn record_reply_duration_inserting_smaller_id_evicts_previous_min() {
    let mut map = DurationMap::new();
    let base = 1_000_i64;
    for i in (0..MAX_REPLY_DURATIONS_CACHE as i64).rev() {
        record_reply_duration(&mut map, base + i, i as u64);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&base), Some(&0));

    // Because `record_reply_duration` evicts `map.keys().min()` *before* inserting, `base - 1`
    // survives while `base` is evicted.
    record_reply_duration(&mut map, base - 1, 999);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&base), None);
    assert_eq!(map.get(&(base - 1)), Some(&999));
}

#[test]
fn record_reply_duration_bounds_length_under_ascending_overflow_and_updates() {
    let mut map = DurationMap::new();
    let total = MAX_REPLY_DURATIONS_CACHE * 2;
    for i in 0..total {
        record_reply_duration(&mut map, i as i64, i as u64);
        assert!(map.len() <= MAX_REPLY_DURATIONS_CACHE);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    for old in 0..MAX_REPLY_DURATIONS_CACHE {
        assert_eq!(map.get(&(old as i64)), None);
    }
    for kept in MAX_REPLY_DURATIONS_CACHE..total {
        assert_eq!(map.get(&(kept as i64)), Some(&(kept as u64)));
    }
    // Overwriting the newest entry keeps every retained key intact.
    let newest = (total - 1) as i64;
    record_reply_duration(&mut map, newest, 42);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&(MAX_REPLY_DURATIONS_CACHE as i64)), Some(&(MAX_REPLY_DURATIONS_CACHE as u64)));
    assert_eq!(map.get(&newest), Some(&42));
}

#[test]
fn record_reply_duration_update_on_prepopulated_existing_key_preserves_siblings() {
    let mut map = DurationMap::new();
    for i in 0..MAX_REPLY_DURATIONS_CACHE {
        record_reply_duration(&mut map, i as i64 * 2, i as u64);
    }
    let min_key = 0_i64;
    let max_key = (MAX_REPLY_DURATIONS_CACHE as i64 - 1) * 2;
    record_reply_duration(&mut map, min_key, 123);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&min_key), Some(&123));
    assert_eq!(map.get(&max_key), Some(&(MAX_REPLY_DURATIONS_CACHE as u64 - 1)));
}
