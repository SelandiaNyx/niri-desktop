//! Unit tests for Home Card 2 (`"home-quick"`) display sanitization and toast error formatters.
//!
//! - **Owns**: Pure regression tests for `display_sanitize` (bounds constants, Bidi/invisible and
//!   C0/C1 control stripping, Unicode whitespace vs control-whitespace contract, scalar-bounded
//!   `'…'` truncation with trailing-space trim, idempotence, and locale-pure error formatters).
//! - **Does NOT own**: Quick tile descriptor/classifier tests (`quick_tiles/tests.rs`).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::display_sanitize::{
    TOAST_ERROR_MAX_CHARS, WIFI_SSID_MAX_CHARS, WIRELESS_NAME_MAX_CHARS, format_dnd_toggle_error,
    format_night_light_save_error, format_perf_switch_error, sanitize_display_text,
};

type LocaleErrorCase = (
    UiLocale,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

const ALL_BIDI_AND_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` scalar values (`char::is_whitespace()`
/// excluding ASCII `' '` and the 6 control whitespace chars `\t`, `\n`, `\x0B`, `\x0C`, `\r`,
/// `\u{0085}`).
const ALL_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls() -> impl Iterator<Item = char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
}

const LOCALE_ERROR_CASES: [LocaleErrorCase; 2] = [
    (
        UiLocale::ZhCn,
        "保存夜灯设置失败：",
        "切换性能模式失败：",
        "切换勿扰模式失败：",
        "未知错误",
    ),
    (
        UiLocale::EnUs,
        "Failed saving Night Light: ",
        "Failed switching performance mode: ",
        "Failed toggling Do Not Disturb: ",
        "unknown error",
    ),
];

#[test]
fn display_sanitize_bounds_constants_are_sane() {
    const {
        assert!(WIFI_SSID_MAX_CHARS >= 32 && WIFI_SSID_MAX_CHARS <= 128);
        assert!(WIRELESS_NAME_MAX_CHARS >= 32 && WIRELESS_NAME_MAX_CHARS <= 128);
        assert!(TOAST_ERROR_MAX_CHARS >= 80 && TOAST_ERROR_MAX_CHARS <= 512);
    }
}

#[test]
fn sanitize_display_text_strips_bidi_controls_collapses_ws_and_trims_before_ellipsis() {
    assert_eq!(sanitize_display_text("anything", 0), "");

    let hostile = "  \t\r\nHome\u{202E}WiFi\u{2066}\u{2069}\u{200F}\u{061C}\0\x07\u{0085}\u{009B}\t\n  5G\u{00A0}\u{00A0}Pro  ";
    assert_eq!(sanitize_display_text(hostile, 64), "HomeWiFi 5G Pro");

    // Controls only yield empty so callers can fall back to localized copy.
    assert_eq!(sanitize_display_text("\u{202E}\0\x07\r\n\t ", 32), "");

    // Exact boundary must not append ellipsis.
    assert_eq!(sanitize_display_text("abcdef", 6), "abcdef");

    // Truncation must trim any space immediately before the appended ellipsis.
    assert_eq!(sanitize_display_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_display_text("abcde fgh", 6), "abcde…");
}

#[test]
fn sanitize_display_text_handles_empty_and_tiny_max_chars() {
    for limit in [0, 1, 2, 10] {
        assert_eq!(sanitize_display_text("", limit), "");
        assert_eq!(sanitize_display_text("   \t\r\n  ", limit), "");
    }

    // max_chars == 1 keeps a single scalar without ellipsis, or emits lone '…' when truncating.
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("😀", 1), "😀");
    assert_eq!(sanitize_display_text("😀😁", 1), "…");
    assert_eq!(sanitize_display_text("  a  ", 1), "a");

    // max_chars == 2 handles spaces and multi-byte scalars cleanly.
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("ab c", 2), "a…");
    assert_eq!(sanitize_display_text("你好世界", 2), "你…");

    // usize::MAX and just-past-overflow thresholds must not panic in capacity calculation
    // (`max_chars.saturating_mul(4)`).
    for huge in [usize::MAX / 4 + 1, usize::MAX - 1, usize::MAX] {
        assert_eq!(sanitize_display_text("hello", huge), "hello");
        assert_eq!(sanitize_display_text("", huge), "");
    }
}

#[test]
fn sanitize_display_text_handles_unicode_whitespace_and_control_whitespace_contract() {
    // Verify the constant truly covers every non-ASCII, non-control `char::is_whitespace()`.
    assert_eq!(ALL_NON_CONTROL_UNICODE_WS.len(), 18);
    for ws in ALL_NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control());
        let s = format!("{ws}left{ws}{ws}right{ws}");
        assert_eq!(
            sanitize_display_text(&s, 64),
            "left right",
            "unexpected collapse for U+{:04X}",
            u32::from(ws)
        );
        // Standalone Unicode whitespace collapses and trims to empty.
        assert_eq!(
            sanitize_display_text(&ws.to_string(), 64),
            "",
            "standalone U+{:04X} should trim to empty",
            u32::from(ws)
        );
    }

    // \t, \n, \r are explicitly collapsed to single ASCII spaces before `is_control()`.
    for ws in ['\t', '\n', '\r'] {
        let s = format!("{ws}left{ws}{ws}right{ws}");
        assert_eq!(
            sanitize_display_text(&s, 64),
            "left right",
            "expected collapse for control ws U+{:04X}",
            u32::from(ws)
        );
    }

    // Documented contract: control whitespace other than \r/\n/\t (VT, FF, NEL) is intentionally
    // dropped rather than collapsed to ' '.
    // NOTE: This diverges from canonical `niridesk_sys::text_sanitize::sanitize_single_line`
    // (used by `rules_list::weak_editor` and `domains::sanitize`), which collapses VT/FF/NEL to
    // `' '` to prevent token-fusing spoofing (e.g. `"admin\u{0085}user"` -> `"adminuser"` here).
    assert_eq!(sanitize_display_text("a\u{000B}b", 64), "ab");
    assert_eq!(sanitize_display_text("a\u{000C}b", 64), "ab");
    assert_eq!(sanitize_display_text("a\u{0085}b", 64), "ab");

    // Exhaustively check all 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) controls.
    let controls: Vec<char> = all_c0_c1_controls().collect();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let code = u32::from(ch);
        if matches!(code, 0x09 | 0x0A | 0x0D) {
            continue;
        }
        let s = format!("X{ch}Y");
        assert_eq!(
            sanitize_display_text(&s, 64),
            "XY",
            "control U+{code:04X} was not stripped"
        );
        // A dropped control between spaces must not introduce a double space.
        assert_eq!(
            sanitize_display_text(&format!("X {ch} Y"), 64),
            "X Y",
            "control U+{code:04X} broke space deduplication"
        );
    }
}

#[test]
fn sanitize_display_text_strips_every_bidi_and_invisible_format_char_individually() {
    for ch in ALL_BIDI_AND_INVISIBLE_CHARS {
        assert!(
            is_bidi_or_invisible_format(ch),
            "canonical predicate missing U+{:04X}",
            u32::from(ch)
        );
        let alone = ch.to_string();
        assert_eq!(
            sanitize_display_text(&alone, 64),
            "",
            "U+{:04X} should yield empty alone",
            u32::from(ch)
        );
        let embedded = format!("X{ch}Y");
        assert_eq!(
            sanitize_display_text(&embedded, 64),
            "XY",
            "U+{:04X} was not stripped between letters",
            u32::from(ch)
        );
        // Invisible chars inside a whitespace run must not break deduplication into double spaces.
        let between_spaces = format!("foo {ch} bar");
        assert_eq!(
            sanitize_display_text(&between_spaces, 64),
            "foo bar",
            "U+{:04X} caused double space",
            u32::from(ch)
        );
    }

    // Leading/trailing invisible chars adjacent to spaces must not leave stray spaces.
    assert_eq!(sanitize_display_text("\u{FEFF}\0\t  foo", 64), "foo");
    assert_eq!(sanitize_display_text("foo \u{202E}\0\t ", 64), "foo");

    // Non-bidi lookalike punctuation/letters and ellipsis remain untouched.
    assert_eq!(
        sanitize_display_text("a\u{061B}b\u{2010}c…中", 64),
        "a\u{061B}b\u{2010}c…中"
    );
    // NOTE: U+200D (ZWJ) is in the canonical 17 Bidi/invisible strip set, so ZWJ emoji sequences
    // are split into their constituent code points.
    assert_eq!(sanitize_display_text("👨\u{200D}💻", 64), "👨💻");
}

#[test]
fn sanitize_display_text_counts_unicode_scalars_and_trims_space_before_ellipsis() {
    // Multi-byte CJK and 4-byte emoji truncate cleanly on scalar boundaries.
    assert_eq!(sanitize_display_text("你好世界和平", 4), "你好世…");
    assert_eq!(sanitize_display_text("😀😁😂😃😄", 3), "😀😁…");
    assert_eq!(sanitize_display_text("abcd\u{00A0}efgh", 6), "abcd…");

    // Exact SSID/wireless boundary lengths preserve verbatim; +1 truncates with '…'.
    let exact_ssid = "S".repeat(WIFI_SSID_MAX_CHARS);
    let long_ssid = "S".repeat(WIFI_SSID_MAX_CHARS + 1);
    assert_eq!(sanitize_display_text(&exact_ssid, WIFI_SSID_MAX_CHARS), exact_ssid);
    let trunc_ssid = sanitize_display_text(&long_ssid, WIFI_SSID_MAX_CHARS);
    assert_eq!(trunc_ssid.chars().count(), WIFI_SSID_MAX_CHARS);
    assert!(trunc_ssid.ends_with('…'));

    // Space right at `keep - 1` (`max_chars - 2`) is trimmed before appending '…'.
    let spaced = format!("{} tail", "a".repeat(WIRELESS_NAME_MAX_CHARS - 2));
    let trunc_spaced = sanitize_display_text(&spaced, WIRELESS_NAME_MAX_CHARS);
    assert_eq!(trunc_spaced, format!("{}…", "a".repeat(WIRELESS_NAME_MAX_CHARS - 2)));

    // Truncation counts Unicode scalar values, not grapheme clusters; combining acute splits cleanly.
    // NOTE: `sanitize_display_text` operates on `char` scalars, so NFD `"e\u{0301}x"` at limit 2
    // splits the base letter from its combining mark (`"e…"`).
    assert_eq!(sanitize_display_text("e\u{0301}x", 2), "e…");
    assert_eq!(sanitize_display_text("e\u{0301}x", 3), "e\u{0301}x");

    // Trailing C0/C1/Bidi noise after a word and spaces must not prevent trimming.
    assert_eq!(sanitize_display_text("wifi   \x00\x07\u{202E}\u{0085}", 64), "wifi");
    // Mixed `\r\n`, NEL, `\t`, and non-control Unicode WS collapse into a single space.
    assert_eq!(sanitize_display_text("a\r\n\u{0085}\t\u{2007}\u{3000}b", 64), "a b");
}

#[test]
fn sanitize_display_text_preserves_literal_escapes_and_is_idempotent() {
    let literal = r"C:\n\r\t\0 'quoted' & 100% $PATH Café Привет ひらがな";
    assert_eq!(sanitize_display_text(literal, 120), literal);

    let all_bidi: String = ALL_BIDI_AND_INVISIBLE_CHARS.into_iter().collect();
    let all_ctrl: String = all_c0_c1_controls().collect();
    let all_ws: String = ALL_NON_CONTROL_UNICODE_WS.into_iter().collect();
    let combined_hostile = format!("{all_ws}A{all_bidi}B{all_ctrl}C{all_ws}");

    let corpus = [
        "",
        "   ",
        "\u{202E}\u{FEFF}\0\x07",
        "Home\u{202E}WiFi\t\n5G\u{00A0}Pro",
        "你好 世界 😀😁😂😃😄",
        "abcd efgh ijkl mnop",
        "e\u{0301}x\u{200B}y\u{00A0}z",
        literal,
        all_bidi.as_str(),
        all_ctrl.as_str(),
        all_ws.as_str(),
        combined_hostile.as_str(),
    ];
    for input in corpus {
        for limit in [0, 1, 2, 5, 6, 32, WIFI_SSID_MAX_CHARS, TOAST_ERROR_MAX_CHARS] {
            let once = sanitize_display_text(input, limit);
            let twice = sanitize_display_text(&once, limit);
            assert_eq!(twice, once, "non-idempotent for {input:?} limit={limit}");
            assert!(once.chars().count() <= limit);
            assert!(!once.starts_with(' ') && !once.ends_with(' '));
            assert!(!once.contains("  "), "double space in {once:?}");
            assert!(
                !once.chars().any(|c| {
                    c.is_control()
                        || is_bidi_or_invisible_format(c)
                        || ALL_NON_CONTROL_UNICODE_WS.contains(&c)
                }),
                "output leaked control/bidi/unicode-ws for {input:?} limit={limit}: {once:?}"
            );
        }
    }
    assert_eq!(sanitize_display_text(&combined_hostile, 64), "AB C");
    // Noise prefix longer than `max_chars` must not consume visible scalar budget.
    let long_noise = all_bidi.repeat(20) + &all_ctrl.repeat(4) + &all_ws.repeat(4);
    assert_eq!(sanitize_display_text(&format!("{long_noise}ok"), 2), "ok");
    // Leading/trailing noise around exact WIFI_SSID_MAX_CHARS must not trigger ellipsis.
    let padded_exact = format!("{long_noise}{}{long_noise}", "S".repeat(WIFI_SSID_MAX_CHARS));
    assert_eq!(
        sanitize_display_text(&padded_exact, WIFI_SSID_MAX_CHARS),
        "S".repeat(WIFI_SSID_MAX_CHARS)
    );
}

#[test]
fn error_formatters_sanitize_untrusted_payload_and_preserve_single_language_prefix() {
    let raw_err = "disk\r\nfull\u{202E}\0\t".to_string() + &"x".repeat(TOAST_ERROR_MAX_CHARS + 50);

    for (loc, nl_prefix, perf_prefix, dnd_prefix, empty_fallback) in LOCALE_ERROR_CASES {
        for (formatted, prefix) in [
            (format_night_light_save_error(&raw_err, loc), nl_prefix),
            (format_perf_switch_error(&raw_err, loc), perf_prefix),
            (format_dnd_toggle_error(&raw_err, loc), dnd_prefix),
        ] {
            let body = formatted
                .strip_prefix(prefix)
                .expect("toast message should preserve exact locale prefix");
            assert!(body.starts_with("disk full"));
            assert!(body.ends_with('…'));
            assert!(body.chars().count() <= TOAST_ERROR_MAX_CHARS);
            assert!(!body.contains(['\r', '\n', '\t', '\0', '\u{202E}']));
        }

        assert_eq!(
            format_night_light_save_error("\u{202E}\n\t", loc),
            format!("{nl_prefix}{empty_fallback}")
        );
        assert_eq!(
            format_perf_switch_error("", loc),
            format!("{perf_prefix}{empty_fallback}")
        );
        assert_eq!(
            format_dnd_toggle_error("\0\x07", loc),
            format!("{dnd_prefix}{empty_fallback}")
        );
    }
}

#[test]
fn error_formatters_enforce_exact_max_chars_boundary_and_single_language_purity() {
    assert_eq!(LOCALE_ERROR_CASES.len(), UiLocale::ALL.len());
    let exact = "e".repeat(TOAST_ERROR_MAX_CHARS);
    let under_one = "e".repeat(TOAST_ERROR_MAX_CHARS - 1);
    let over_one = "e".repeat(TOAST_ERROR_MAX_CHARS + 1);
    let space_at_cut = format!("{} tail", "e".repeat(TOAST_ERROR_MAX_CHARS - 2));
    let unicode_ws_only = "\u{00A0}\u{3000}\u{2028}\u{2029}\u{FEFF}";

    for (loc, nl_prefix, perf_prefix, dnd_prefix, empty_fallback) in LOCALE_ERROR_CASES {
        assert_eq!(
            format_night_light_save_error(&under_one, loc),
            format!("{nl_prefix}{under_one}")
        );
        assert_eq!(
            format_night_light_save_error(&exact, loc),
            format!("{nl_prefix}{exact}")
        );
        let trunc = format_perf_switch_error(&over_one, loc);
        let trunc_body = trunc.strip_prefix(perf_prefix).expect("perf prefix");
        assert_eq!(trunc_body.chars().count(), TOAST_ERROR_MAX_CHARS);
        assert!(trunc_body.ends_with('…'));

        let trimmed = format_dnd_toggle_error(&space_at_cut, loc);
        let trimmed_body = trimmed.strip_prefix(dnd_prefix).expect("dnd prefix");
        assert_eq!(
            trimmed_body,
            format!("{}…", "e".repeat(TOAST_ERROR_MAX_CHARS - 2))
        );

        // Pure Unicode whitespace falls back to localized unknown error and obeys purity rules.
        for formatted in [
            format_night_light_save_error(unicode_ws_only, loc),
            format_perf_switch_error(unicode_ws_only, loc),
            format_dnd_toggle_error(unicode_ws_only, loc),
        ] {
            assert!(formatted.ends_with(empty_fallback));
            assert!(
                validate_single_language_copy(loc, &formatted).is_ok(),
                "invalid single-language copy ({loc:?}): {formatted}"
            );
        }

        // Localized error bodies keep full single-language purity.
        let localized_err = match loc {
            UiLocale::ZhCn => "  权限不足\r\n无法写入  ",
            UiLocale::EnUs => "  permission denied\r\nfailed to write  ",
        };
        for formatted in [
            format_night_light_save_error(localized_err, loc),
            format_perf_switch_error(localized_err, loc),
            format_dnd_toggle_error(localized_err, loc),
        ] {
            assert!(
                validate_single_language_copy(loc, &formatted).is_ok(),
                "invalid localized error ({loc:?}): {formatted}"
            );
        }

        // All 17 Bidi + all 65 C0/C1 controls + all 18 Unicode WS alone collapse to localized fallback.
        let all_invisible: String = ALL_BIDI_AND_INVISIBLE_CHARS
            .into_iter()
            .chain(all_c0_c1_controls())
            .chain(ALL_NON_CONTROL_UNICODE_WS)
            .collect();
        for formatted in [
            format_night_light_save_error(&all_invisible, loc),
            format_perf_switch_error(&all_invisible, loc),
            format_dnd_toggle_error(&all_invisible, loc),
        ] {
            assert!(formatted.ends_with(empty_fallback));
            assert!(
                validate_single_language_copy(loc, &formatted).is_ok(),
                "invalid fallback copy ({loc:?}): {formatted}"
            );
        }
    }
}

#[test]
fn error_formatters_truncate_multibyte_cjk_and_emoji_within_toast_limit() {
    let cjk_over = "错".repeat(TOAST_ERROR_MAX_CHARS + 20);
    let emoji_over = "⚠".repeat(TOAST_ERROR_MAX_CHARS + 10);

    for (loc, nl_prefix, perf_prefix, dnd_prefix, _fallback) in LOCALE_ERROR_CASES {
        let nl = format_night_light_save_error(&cjk_over, loc);
        let nl_body = nl.strip_prefix(nl_prefix).expect("nl prefix");
        assert_eq!(nl_body.chars().count(), TOAST_ERROR_MAX_CHARS);
        assert!(nl_body.ends_with('…'));
        if loc.is_zh() {
            assert_eq!(validate_single_language_copy(loc, &nl), Ok(()));
        }

        let perf = format_perf_switch_error(&emoji_over, loc);
        let perf_body = perf.strip_prefix(perf_prefix).expect("perf prefix");
        assert_eq!(perf_body.chars().count(), TOAST_ERROR_MAX_CHARS);
        assert!(perf_body.ends_with('…'));

        let dnd = format_dnd_toggle_error(&cjk_over, loc);
        let dnd_body = dnd.strip_prefix(dnd_prefix).expect("dnd prefix");
        assert_eq!(dnd_body.chars().count(), TOAST_ERROR_MAX_CHARS);
        assert!(dnd_body.ends_with('…'));

        // Mixed 17 Bidi + 65 C0/DEL/C1 + 18 Unicode WS inside a valid body leaves zero leaks.
        let mixed = format!(
            "{}ok\u{202E}\x07\u{2003}end{}",
            ALL_BIDI_AND_INVISIBLE_CHARS.iter().collect::<String>(),
            ALL_NON_CONTROL_UNICODE_WS.iter().collect::<String>(),
        );
        for (msg, prefix) in [
            (format_night_light_save_error(&mixed, loc), nl_prefix),
            (format_perf_switch_error(&mixed, loc), perf_prefix),
            (format_dnd_toggle_error(&mixed, loc), dnd_prefix),
        ] {
            let body = msg.strip_prefix(prefix).expect("prefix");
            assert_eq!(body, "ok end");
        }
    }
}
