//! Unit tests for Home Card 2 (`"home-quick"`) display sanitization and toast error formatters.
//!
//! - **Owns**: Pure regression tests for `display_sanitize` (bounds constants, Bidi/invisible and
//!   C0/C1 control stripping, Unicode whitespace vs control-whitespace contract, scalar-bounded
//!   `'…'` truncation with trailing-space trim, idempotence, and locale-pure error formatters).
//! - **Does NOT own**: Quick tile descriptor/classifier tests (`quick_tiles/tests.rs`).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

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

    // usize::MAX must not overflow capacity calculation (`saturating_mul(4)`).
    assert_eq!(sanitize_display_text("hello", usize::MAX), "hello");
}

#[test]
fn sanitize_display_text_handles_unicode_whitespace_and_control_whitespace_contract() {
    // Non-control Unicode whitespace (including NBSP, en/em/ideographic spaces, and line/para sep)
    // collapses to a single ASCII space.
    for ws in [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2002}', '\u{2003}', '\u{2009}', '\u{200A}',
        '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ] {
        let s = format!("{ws}left{ws}{ws}right{ws}");
        assert_eq!(
            sanitize_display_text(&s, 64),
            "left right",
            "unexpected collapse for U+{:04X}",
            u32::from(ws)
        );
    }

    // Documented contract: control whitespace other than \r/\n/\t (VT, FF, NEL) is intentionally
    // dropped rather than collapsed to ' '.
    assert_eq!(sanitize_display_text("a\u{000B}b", 64), "ab");
    assert_eq!(sanitize_display_text("a\u{000C}b", 64), "ab");
    assert_eq!(sanitize_display_text("a\u{0085}b", 64), "ab");

    // All remaining C0, DEL, and C1 control bytes are dropped.
    for code in (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
    {
        if matches!(code, 0x09 | 0x0A | 0x0D) {
            continue;
        }
        let ch = char::from_u32(code).expect("valid scalar");
        let s = format!("X{ch}Y");
        assert_eq!(
            sanitize_display_text(&s, 64),
            "XY",
            "control U+{code:04X} was not stripped"
        );
    }
}

#[test]
fn sanitize_display_text_strips_every_bidi_and_invisible_format_char_individually() {
    for ch in ALL_BIDI_AND_INVISIBLE_CHARS {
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
}

#[test]
fn sanitize_display_text_preserves_literal_escapes_and_is_idempotent() {
    let literal = r"C:\n\r\t\0 'quoted' & 100% $PATH Café Привет ひらがな";
    assert_eq!(sanitize_display_text(literal, 120), literal);

    let corpus = [
        "",
        "   ",
        "\u{202E}\u{FEFF}\0\x07",
        "Home\u{202E}WiFi\t\n5G\u{00A0}Pro",
        "你好 世界 😀😁😂😃😄",
        "abcd efgh ijkl mnop",
        literal,
    ];
    for input in corpus {
        for limit in [0, 1, 2, 5, 6, 32, WIFI_SSID_MAX_CHARS, TOAST_ERROR_MAX_CHARS] {
            let once = sanitize_display_text(input, limit);
            let twice = sanitize_display_text(&once, limit);
            assert_eq!(twice, once, "non-idempotent for {input:?} limit={limit}");
            assert!(once.chars().count() <= limit);
        }
    }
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
    let exact = "e".repeat(TOAST_ERROR_MAX_CHARS);
    let over_one = "e".repeat(TOAST_ERROR_MAX_CHARS + 1);
    let space_at_cut = format!("{} tail", "e".repeat(TOAST_ERROR_MAX_CHARS - 2));
    let unicode_ws_only = "\u{00A0}\u{3000}\u{2028}\u{2029}\u{FEFF}";

    for (loc, nl_prefix, perf_prefix, dnd_prefix, empty_fallback) in LOCALE_ERROR_CASES {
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
    }
}
