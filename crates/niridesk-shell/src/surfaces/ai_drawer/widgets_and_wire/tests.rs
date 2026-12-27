//! Focused headless unit tests for `ai_drawer::widgets_and_wire`.
//!
//! ## What This Module Owns
//! - Pure tests for `reply_cache::record_reply_duration` (overwrite-in-place, oldest-id eviction
//!   with sparse/negative/extreme IDs, reverse-order insertion, zero/max durations, exact boundary
//!   conditions, over-capacity pre-populated maps, and capacity constant).
//! - Pure tests for `prompt_input::resolve_effective_prompt` (whitespace/control/Bidi emptiness
//!   checks across all 17 Bidi chars, all 65 C0+DEL+C1 controls, and all 18 non-ASCII non-control
//!   Unicode whitespace chars, hardware-over-system diagnostic precedence, full flag matrix, and
//!   strictly monolingual `zh_CN`/`en_US` fallback copy).
//! - Pure tests for `header_and_sessions::sanitize_session_title` (collapsing `\r`/`\n`/`\t` and
//!   all 18 non-ASCII non-control Unicode whitespace chars vs stripping the remaining 62 controls
//!   and the canonical 17 Bidi/invisible format characters, plus long-input stability).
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

/// All 18 non-ASCII, non-control Unicode `char::is_whitespace()` characters (excludes ASCII `' '`
/// and the 6 control whitespace chars `\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}`).
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const ZH_HW_FALLBACK: &str =
    "请分析附带的脱敏硬件与系统诊断报告，并定位潜在问题或优化建议。";
const EN_HW_FALLBACK: &str =
    "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations.";
const ZH_SYS_FALLBACK: &str = "请分析当前系统与桌面运行状态并给出优化建议。";
const EN_SYS_FALLBACK: &str =
    "Analyze the current desktop and hardware status and suggest optimizations.";

type DurationMap = HashMap<i64, u64>;

fn all_65_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    out.extend((0x00u32..=0x1F).filter_map(char::from_u32));
    out.push('\x7F');
    out.extend((0x80u32..=0x9F).filter_map(char::from_u32));
    assert_eq!(out.len(), 65);
    out
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn has_fullwidth_or_cjk_punct(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}'))
}

#[test]
fn unicode_ws_table_matches_rust_char_is_whitespace_contract() {
    for ch in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(
            ch.is_whitespace() && !ch.is_control() && ch != ' ',
            "unexpected entry in unicode ws table: {ch:?}"
        );
    }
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
        ZH_HW_FALLBACK
    );
    assert_eq!(
        resolve_effective_prompt("", true, true, UiLocale::EnUs),
        EN_HW_FALLBACK
    );
    assert_eq!(
        resolve_effective_prompt("\t", false, true, UiLocale::ZhCn),
        ZH_HW_FALLBACK
    );
    assert_eq!(
        resolve_effective_prompt(" ", false, true, UiLocale::EnUs),
        EN_HW_FALLBACK
    );
}

#[test]
fn resolve_effective_prompt_uses_sys_diag_fallback_only_when_hw_diag_off() {
    assert_eq!(
        resolve_effective_prompt("  ", true, false, UiLocale::ZhCn),
        ZH_SYS_FALLBACK
    );
    assert_eq!(
        resolve_effective_prompt("", true, false, UiLocale::EnUs),
        EN_SYS_FALLBACK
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
fn resolve_effective_prompt_handles_all_18_unicode_ws_and_keeps_internal_newlines() {
    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        let only = ws.to_string();
        assert_eq!(
            resolve_effective_prompt(&only, true, true, UiLocale::EnUs),
            EN_HW_FALLBACK,
            "hw fallback failed for ws {ws:?}"
        );
        assert_eq!(
            resolve_effective_prompt(&only, false, false, UiLocale::ZhCn),
            "",
            "empty guard failed for ws {ws:?}"
        );
        let padded = format!("{ws}ping{ws}");
        assert_eq!(
            resolve_effective_prompt(&padded, false, false, UiLocale::EnUs),
            "ping",
            "trim failed for ws {ws:?}"
        );
    }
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
        assert!(
            !zh.chars().any(|c| c.is_ascii_alphabetic()),
            "zh fallback leaked ASCII letters for ({sys},{hw}): {zh}"
        );
        assert!(!has_cjk(&en), "en fallback leaked CJK for ({sys},{hw}): {en}");
        assert!(
            !has_fullwidth_or_cjk_punct(&en),
            "en fallback leaked CJK punctuation for ({sys},{hw}): {en}"
        );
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
fn resolve_effective_prompt_treats_all_17_bidi_and_all_65_controls_as_empty() {
    for ch in ALL_17_BIDI {
        let only = ch.to_string();
        assert_eq!(
            resolve_effective_prompt(&only, true, true, UiLocale::EnUs),
            EN_HW_FALLBACK,
            "hw fallback failed for Bidi {ch:?}"
        );
        assert_eq!(
            resolve_effective_prompt(&only, true, false, UiLocale::ZhCn),
            ZH_SYS_FALLBACK,
            "sys fallback failed for Bidi {ch:?}"
        );
        assert_eq!(
            resolve_effective_prompt(&only, false, false, UiLocale::EnUs),
            "",
            "empty guard failed for Bidi {ch:?}"
        );
    }

    for ch in all_65_controls() {
        let only = ch.to_string();
        assert_eq!(
            resolve_effective_prompt(&only, true, true, UiLocale::EnUs),
            EN_HW_FALLBACK,
            "hw fallback failed for control {ch:?}"
        );
        assert_eq!(
            resolve_effective_prompt(&only, true, false, UiLocale::ZhCn),
            ZH_SYS_FALLBACK,
            "sys fallback failed for control {ch:?}"
        );
        assert_eq!(
            resolve_effective_prompt(&only, false, false, UiLocale::EnUs),
            "",
            "empty guard failed for control {ch:?}"
        );
    }

    let mut kitchen_sink = String::new();
    kitchen_sink.extend(all_65_controls());
    kitchen_sink.extend(ALL_17_BIDI);
    kitchen_sink.extend(ALL_18_NON_CONTROL_UNICODE_WS);
    kitchen_sink.push(' ');
    assert_eq!(
        resolve_effective_prompt(&kitchen_sink, true, false, UiLocale::EnUs),
        EN_SYS_FALLBACK
    );
    assert_eq!(
        resolve_effective_prompt(&kitchen_sink, false, false, UiLocale::ZhCn),
        ""
    );

    // NOTE: When visible text is present, `resolve_effective_prompt` calls `raw.trim()`, which
    // trims Unicode whitespace only — leading/trailing/internal Bidi and non-whitespace control
    // chars are preserved verbatim in the returned prompt.
    assert_eq!(
        resolve_effective_prompt("  a\u{200B}b  ", true, true, UiLocale::EnUs),
        "a\u{200B}b"
    );
    assert_eq!(
        resolve_effective_prompt("\u{200B}hello\u{202E}", true, true, UiLocale::EnUs),
        "\u{200B}hello\u{202E}"
    );
}

#[test]
fn sanitize_session_title_collapses_all_18_unicode_ws_and_handles_all_65_controls_and_17_bidi() {
    // `\r`, `\n`, `\t` and all 18 non-ASCII non-control Unicode whitespace chars collapse to ' '.
    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        assert_eq!(
            sanitize_session_title(&format!("{ws}alpha{ws}{ws}beta{ws}")),
            "alpha beta",
            "unicode ws {ws:?} did not collapse cleanly"
        );
    }
    assert_eq!(
        sanitize_session_title("  alpha\r\n\tbeta\u{00A0}\u{3000}gamma  "),
        "alpha beta gamma"
    );

    // Every one of the 65 C0+DEL+C1 controls: `\r`/`\n`/`\t` separate words; the other 62 are
    // stripped without inserting spaces.
    // NOTE: Unlike `niridesk_sys::text_sanitize::sanitize_single_line` (which checks
    // `is_whitespace()` before `is_control()` so `\x0B`, `\x0C`, and `\u{0085}` separate tokens),
    // `sanitize_session_title` intentionally strips `\x0B`, `\x0C`, and `\u{0085}` as controls.
    for ch in all_65_controls() {
        let input = format!("a{ch}b");
        if matches!(ch, '\r' | '\n' | '\t') {
            assert_eq!(sanitize_session_title(&input), "a b", "ws ctrl {ch:?}");
        } else {
            assert_eq!(sanitize_session_title(&input), "ab", "stripped ctrl {ch:?}");
        }
    }

    // All 17 Bidi/invisible format chars: stripped with zero artifacts between words or letters.
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_session_title(&format!("a{ch}b")), "ab", "bidi {ch:?}");
        assert_eq!(
            sanitize_session_title(&format!("foo {ch} bar")),
            "foo bar",
            "spaced bidi {ch:?}"
        );
        assert_eq!(sanitize_session_title(&ch.to_string()), "", "solo bidi {ch:?}");
    }

    // Combined hostile input with leading/trailing controls, whitespace, and Bidi chars.
    let mut hostile = String::from("\r\n\t\u{00A0}\x0B\u{0085}");
    hostile.extend(ALL_17_BIDI);
    hostile.push_str("  hello");
    hostile.extend(ALL_17_BIDI);
    hostile.extend(all_65_controls());
    hostile.push_str("world\x0B\r\n ");
    assert_eq!(sanitize_session_title(&hostile), "hello world");

    // Empty-like input consisting solely of all 65 controls, 17 Bidi, and 18 Unicode WS + ' '.
    let mut empty_like = String::from(" ");
    empty_like.extend(all_65_controls());
    empty_like.extend(ALL_17_BIDI);
    empty_like.extend(ALL_18_NON_CONTROL_UNICODE_WS);
    assert_eq!(sanitize_session_title(&empty_like), "");
    assert_eq!(sanitize_session_title(""), "");
    assert_eq!(sanitize_session_title("x"), "x");
}

#[test]
fn sanitize_session_title_handles_long_multibyte_input_without_data_loss() {
    let chunk = "\u{3000}主题\u{200B}\x07\tAI\r\n";
    let long_input = chunk.repeat(256);
    let sanitized = sanitize_session_title(&long_input);
    let words: Vec<&str> = sanitized.split(' ').collect();
    assert_eq!(words.len(), 512);
    assert_eq!(words[0], "主题");
    assert_eq!(words[1], "AI");
    assert_eq!(words[511], "AI");
}

#[test]
fn record_reply_duration_evicts_smallest_sparse_id_without_dropping_on_update() {
    let mut map = DurationMap::new();
    for i in 0..MAX_REPLY_DURATIONS_CACHE {
        record_reply_duration(&mut map, (i as i64 + 1) * 10, i as u64);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&10), Some(&0));

    // Updating an existing sparse ID keeps the cache full without evicting ID 10.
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
fn record_reply_duration_exact_capacity_boundary_and_over_capacity_drain() {
    let mut map = DurationMap::new();
    for i in 0..(MAX_REPLY_DURATIONS_CACHE - 1) {
        record_reply_duration(&mut map, i as i64, i as u64);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE - 1);

    // Filling the last free slot must not evict key 0.
    let last_free = (MAX_REPLY_DURATIONS_CACHE - 1) as i64;
    record_reply_duration(&mut map, last_free, 999);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&0), Some(&0));
    assert_eq!(map.get(&last_free), Some(&999));

    // Pre-populate past capacity: updating an existing key does not shrink, while inserting a new
    // key drains smallest keys until length equals `MAX_REPLY_DURATIONS_CACHE`.
    map.insert(10_000, 1);
    map.insert(10_001, 2);
    map.insert(10_002, 3);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE + 3);

    record_reply_duration(&mut map, 10_000, 42);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE + 3);
    assert_eq!(map.get(&10_000), Some(&42));

    record_reply_duration(&mut map, 20_000, 88);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&0), None);
    assert_eq!(map.get(&1), None);
    assert_eq!(map.get(&2), None);
    assert_eq!(map.get(&3), None);
    assert_eq!(map.get(&4), Some(&4));
    assert_eq!(map.get(&20_000), Some(&88));
}

#[test]
fn record_reply_duration_handles_singleton_zero_and_u64_max() {
    let mut map = DurationMap::new();
    record_reply_duration(&mut map, 0, 0);
    assert_eq!(map.len(), 1);
    assert_eq!(map.get(&0), Some(&0));

    record_reply_duration(&mut map, 0, u64::MAX);
    assert_eq!(map.len(), 1);
    assert_eq!(map.get(&0), Some(&u64::MAX));

    record_reply_duration(&mut map, 0, 0);
    assert_eq!(map.len(), 1);
    assert_eq!(map.get(&0), Some(&0));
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

    // Updating extreme keys while full must not evict either extreme.
    record_reply_duration(&mut map, i64::MIN, 12);
    record_reply_duration(&mut map, i64::MAX, 100);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&i64::MIN), Some(&12));
    assert_eq!(map.get(&i64::MAX), Some(&100));

    // Next insert evicts `i64::MIN` (the smallest key).
    record_reply_duration(&mut map, 50_000, 500);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&i64::MIN), None);
    assert_eq!(map.get(&-100), Some(&0));
    assert_eq!(map.get(&i64::MAX), Some(&100));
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
    let newest = (total - 1) as i64;
    record_reply_duration(&mut map, newest, 42);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(
        map.get(&(MAX_REPLY_DURATIONS_CACHE as i64)),
        Some(&(MAX_REPLY_DURATIONS_CACHE as u64))
    );
    assert_eq!(map.get(&newest), Some(&42));
}
