//! Unit tests for Polkit prompt sanitization and single-language static copy purity.
//!
//! - **Owns**: Deterministic pure-Rust edge-case tests for [`sanitize_polkit_text`], length-cap
//!   constants, Unicode Bidi/control/whitespace stripping, UTF-8 truncation boundaries,
//!   idempotence, and single-language static copy purity (`ALL_STATIC_COPY_PAIRS`).
//! - **Does NOT own**: Live GTK widget rendering, D-Bus Polkit agent registration, or PAM auth.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::sanitize::{
    MAX_POLKIT_ACTION_ID_CHARS, MAX_POLKIT_ERROR_CHARS, MAX_POLKIT_MESSAGE_CHARS,
    MAX_POLKIT_USERNAME_CHARS, sanitize_polkit_text,
};
use super::{ALL_STATIC_COPY_PAIRS, tr_pair};

type CopyPair = (&'static str, &'static str);
type LimitCase = (usize, char);

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// All 25 Unicode White_Space scalar values (Unicode Standard, PropList.txt).
const UNICODE_25_WHITESPACE: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}',
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const LIMIT_CASES: [LimitCase; 4] = [
    (MAX_POLKIT_MESSAGE_CHARS, 'm'),
    (MAX_POLKIT_ACTION_ID_CHARS, 'a'),
    (MAX_POLKIT_USERNAME_CHARS, 'u'),
    (MAX_POLKIT_ERROR_CHARS, 'e'),
];

const _: () = {
    assert!(MAX_POLKIT_MESSAGE_CHARS == 320);
    assert!(MAX_POLKIT_ACTION_ID_CHARS == 160);
    assert!(MAX_POLKIT_USERNAME_CHARS == 64);
    assert!(MAX_POLKIT_ERROR_CHARS == 240);
    assert!(MAX_POLKIT_MESSAGE_CHARS >= MAX_POLKIT_ERROR_CHARS);
    assert!(MAX_POLKIT_ERROR_CHARS >= MAX_POLKIT_ACTION_ID_CHARS);
    assert!(MAX_POLKIT_ACTION_ID_CHARS >= MAX_POLKIT_USERNAME_CHARS);
    assert!(ALL_STATIC_COPY_PAIRS.len() == 18);
    assert!(CANONICAL_17_BIDI.len() == 17);
    assert!(UNICODE_25_WHITESPACE.len() == 25);
};

#[test]
fn sanitize_polkit_text_strips_bidi_controls_and_caps_length() {
    let spoofed =
        "  \u{202E}Admin\u{2066}\0\x07\x1B\u{0085}\u{200E}\u{200F}\u{061C}\r\n\tAction\u{2069}   \u{202A}Now\u{202C}  ";
    assert_eq!(sanitize_polkit_text(spoofed, 64), "Admin Action Now");

    // Control/Bidi-only payloads collapse to empty so callers fall back to localized defaults.
    assert_eq!(
        sanitize_polkit_text("\0\r\n\t\x1B\u{202E}\u{2067}\u{200F}\u{061C}   ", 64),
        ""
    );

    // Truncation reserves a slot for '…' and strictly obeys `max_chars`.
    let long_msg = "a".repeat(MAX_POLKIT_MESSAGE_CHARS + 40);
    let capped_msg = sanitize_polkit_text(&long_msg, MAX_POLKIT_MESSAGE_CHARS);
    assert_eq!(capped_msg.chars().count(), MAX_POLKIT_MESSAGE_CHARS);
    assert!(capped_msg.ends_with('…'));

    let long_action = "org.example.action.".repeat(20);
    let capped_action = sanitize_polkit_text(&long_action, MAX_POLKIT_ACTION_ID_CHARS);
    assert_eq!(capped_action.chars().count(), MAX_POLKIT_ACTION_ID_CHARS);
    assert!(capped_action.ends_with('…'));

    let long_user = "u".repeat(MAX_POLKIT_USERNAME_CHARS + 10);
    let capped_user = sanitize_polkit_text(&long_user, MAX_POLKIT_USERNAME_CHARS);
    assert_eq!(capped_user.chars().count(), MAX_POLKIT_USERNAME_CHARS);
    assert!(capped_user.ends_with('…'));

    let long_err = "e".repeat(MAX_POLKIT_ERROR_CHARS + 15);
    let capped_err = sanitize_polkit_text(&long_err, MAX_POLKIT_ERROR_CHARS);
    assert_eq!(capped_err.chars().count(), MAX_POLKIT_ERROR_CHARS);
    assert!(capped_err.ends_with('…'));

    // Edge cases: trailing space stripped before ellipsis and zero/one max length.
    assert_eq!(sanitize_polkit_text("hello world", 7), "hello…");
    assert_eq!(sanitize_polkit_text("hello", 0), "");
    assert_eq!(sanitize_polkit_text("hello", 1), "…");
}

#[test]
fn polkit_static_copy_passes_single_language_audit() {
    for &pair in ALL_STATIC_COPY_PAIRS {
        let pair: CopyPair = pair;
        assert_eq!(tr_pair(UiLocale::ZhCn, pair), pair.0);
        assert_eq!(tr_pair(UiLocale::EnUs, pair), pair.1);
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let text = tr_pair(locale, pair);
            assert!(!text.is_empty(), "empty copy for {locale:?}");
            assert_eq!(
                text.trim(),
                text,
                "untrimmed static copy for {locale:?}: {text:?}"
            );
            assert!(
                !text
                    .chars()
                    .any(|c| c.is_control() || CANONICAL_17_BIDI.contains(&c)),
                "control/bidi char in static copy for {locale:?}: {text:?}"
            );
            assert_eq!(
                validate_single_language_copy(locale, text),
                Ok(()),
                "Polkit static copy violation for {locale:?}: {text:?}"
            );
        }
    }
}

#[test]
fn sanitize_polkit_text_strips_all_17_canonical_bidi_chars_and_preserves_neighbors() {
    for ch in CANONICAL_17_BIDI {
        let wrapped = format!("left{ch}right");
        assert_eq!(
            sanitize_polkit_text(&wrapped, 64),
            "leftright",
            "Bidi char U+{:04X} must be stripped",
            ch as u32
        );
        let leading = format!("{ch}token");
        assert_eq!(sanitize_polkit_text(&leading, 64), "token");
        let trailing = format!("token{ch}");
        assert_eq!(sanitize_polkit_text(&trailing, 64), "token");
        assert_eq!(sanitize_polkit_text(&ch.to_string(), 64), "");
    }

    let mut combined = String::from("safe");
    combined.extend(CANONICAL_17_BIDI);
    combined.push_str("text");
    assert_eq!(sanitize_polkit_text(&combined, 64), "safetext");

    // Non-Bidi neighbors and punctuation remain untouched.
    assert_eq!(
        sanitize_polkit_text("a\u{061B}\u{061D}\u{2010}\u{2061}\u{2065}\u{206A}\u{FEFE}中…b", 64),
        "a\u{061B}\u{061D}\u{2010}\u{2061}\u{2065}\u{206A}\u{FEFE}中…b"
    );
}

#[test]
fn sanitize_polkit_text_exhaustively_handles_all_65_c0_del_c1_controls() {
    // NOTE: `sanitize_polkit_text` delegates to `niridesk_sys::text_sanitize::sanitize_single_line`,
    // which intentionally checks `char::is_whitespace()` before `char::is_control()`, so
    // TAB/LF/VT/FF/CR/NEL act as word separators instead of fusing adjacent words.
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        let wrapped = format!("a{ch}b");
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_polkit_text(&wrapped, 16),
            expected,
            "control U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_polkit_text(&ch.to_string(), 16),
            "",
            "solo control U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(count, 65);
}

#[test]
fn sanitize_polkit_text_exhaustively_collapses_all_25_unicode_whitespace_chars() {
    for ch in UNICODE_25_WHITESPACE {
        let wrapped = format!("{ch}alpha{ch}{ch}beta{ch}");
        assert_eq!(
            sanitize_polkit_text(&wrapped, 32),
            "alpha beta",
            "whitespace U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_polkit_text(&ch.to_string(), 32),
            "",
            "solo whitespace U+{:04X}",
            ch as u32
        );
    }

    let mut all_ws = String::from("x");
    all_ws.extend(UNICODE_25_WHITESPACE);
    all_ws.push('y');
    assert_eq!(sanitize_polkit_text(&all_ws, 32), "x y");

    // Whitespace, control, and Bidi-only payload collapses to empty.
    let mut only_noise = String::new();
    only_noise.extend(UNICODE_25_WHITESPACE);
    only_noise.extend('\u{0000}'..='\u{001F}');
    only_noise.push('\u{007F}');
    only_noise.extend('\u{0080}'..='\u{009F}');
    only_noise.extend(CANONICAL_17_BIDI);
    assert_eq!(sanitize_polkit_text(&only_noise, 64), "");
}

#[test]
fn sanitize_polkit_text_truncation_boundaries_zero_one_exact_and_over() {
    // max_chars == 0 always returns empty.
    for input in ["", "a", "你好", "🦀", "   ", "\u{202E}\x07\u{0085}"] {
        assert_eq!(sanitize_polkit_text(input, 0), "");
    }

    // max_chars == 1: empty/noise stays empty, single visible scalar fits, multi-scalar becomes '…'.
    assert_eq!(sanitize_polkit_text("", 1), "");
    assert_eq!(sanitize_polkit_text("   ", 1), "");
    assert_eq!(sanitize_polkit_text("\u{202E}\x07\u{0085}", 1), "");
    assert_eq!(sanitize_polkit_text("a", 1), "a");
    assert_eq!(sanitize_polkit_text(" a ", 1), "a");
    assert_eq!(sanitize_polkit_text("\u{202E}a\u{2069}", 1), "a");
    assert_eq!(sanitize_polkit_text("ab", 1), "…");
    assert_eq!(sanitize_polkit_text("a b", 1), "…");
    assert_eq!(sanitize_polkit_text("中", 1), "中");
    assert_eq!(sanitize_polkit_text("中文", 1), "…");
    assert_eq!(sanitize_polkit_text("🦀", 1), "🦀");
    assert_eq!(sanitize_polkit_text("🦀a", 1), "…");

    // Exact fit vs over-by-1 across ASCII, CJK, 4-byte emoji, combining marks, and stripped chars.
    assert_eq!(sanitize_polkit_text("abcde", 5), "abcde");
    assert_eq!(sanitize_polkit_text("  abcde  ", 5), "abcde");
    assert_eq!(sanitize_polkit_text("abcdef", 5), "abcd…");
    assert_eq!(sanitize_polkit_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_polkit_text("你好世界", 3), "你好…");
    assert_eq!(sanitize_polkit_text("🦀é你", 3), "🦀é你");
    assert_eq!(sanitize_polkit_text("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_polkit_text("abc d", 4), "abc…");
    assert_eq!(sanitize_polkit_text("abc de", 5), "abc…");
    assert_eq!(sanitize_polkit_text("ab c", 3), "ab…");
    assert_eq!(sanitize_polkit_text("a\u{0085}b", 2), "a…");
    assert_eq!(sanitize_polkit_text("a\u{0085}b", 3), "a b");
    assert_eq!(sanitize_polkit_text("a\u{202E}b\x07c\u{0085}d", 5), "abc d");

    // Exact fit vs over-by-1 for all 4 production Polkit length constants.
    for (limit, fill) in LIMIT_CASES {
        let exact: String = std::iter::repeat_n(fill, limit).collect();
        assert_eq!(sanitize_polkit_text(&exact, limit), exact);

        let over: String = std::iter::repeat_n(fill, limit + 1).collect();
        let truncated = sanitize_polkit_text(&over, limit);
        assert_eq!(truncated.chars().count(), limit);
        assert!(truncated.ends_with('…'));
    }

    // `usize::MAX` cap must not overflow allocation math or panic.
    assert_eq!(sanitize_polkit_text("ok", usize::MAX), "ok");
}

#[test]
fn sanitize_polkit_text_utf8_malformed_style_and_idempotence_matrix() {
    let samples = [
        "",
        "   ",
        "\u{FFFD}bad\u{FFFD}",
        "e\u{0301}clair\u{200B}🦀\u{202E}test",
        "org.freedesktop.policykit.exec\r\n\t/usr/bin/env\x1b[31m",
        "密码\u{3000}验证\u{0085}\u{202E}Spoof\u{2069}",
        "a\u{00A0}b\u{2003}c\u{2028}d\u{2029}e",
        "  \x00\x01\x07\x08\x0b\x0c\x1b\x1f\x7f\u{0080}\u{009b}\u{009f}  ",
    ];
    for max_chars in [0, 1, 2, 5, 12, 64] {
        for raw in samples {
            let once = sanitize_polkit_text(raw, max_chars);
            let twice = sanitize_polkit_text(&once, max_chars);
            assert_eq!(once, twice, "not idempotent for max={max_chars} raw={raw:?}");
            assert!(once.chars().count() <= max_chars);
            assert!(
                !once
                    .chars()
                    .any(|c| c.is_control() || CANONICAL_17_BIDI.contains(&c)),
                "residual control/bidi for max={max_chars} raw={raw:?} -> {once:?}"
            );
            assert_eq!(once.trim(), once);
        }
    }
}

#[test]
fn sanitize_polkit_text_handles_18_non_control_unicode_ws_and_ansi_spoofing() {
    /// The 18 non-ASCII, non-control Unicode White_Space scalar values.
    const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    for ch in NON_CONTROL_UNICODE_WS_18 {
        let s = format!("{ch}auth{ch}{ch}prompt{ch}");
        let clean = sanitize_polkit_text(&s, 32);
        assert_eq!(clean, "auth prompt", "non-control WS U+{:04X}", ch as u32);
        assert!(!clean.contains(ch), "raw WS leaked U+{:04X}", ch as u32);
    }

    // ANSI CSI / OSC escape sequences lose control bytes (ESC, BEL, C1 CSI).
    assert_eq!(sanitize_polkit_text("\x1B[31mroot\x1B[0m", 64), "[31mroot[0m");
    assert_eq!(sanitize_polkit_text("\x1B]0;title\x07ok", 64), "]0;titleok");
    assert_eq!(sanitize_polkit_text("\u{009B}1;32madmin", 64), "1;32madmin");

    // RLO filename/action spoofing and nested Bidi isolates collapse cleanly.
    assert_eq!(
        sanitize_polkit_text("document\u{202E}txt.exe", 64),
        "documenttxt.exe"
    );
    assert_eq!(
        sanitize_polkit_text("\u{2066}\u{2067}\u{2068}org.free\u{200B}desktop\u{2069}\u{2069}\u{2069}", 64),
        "org.freedesktop"
    );

    // Stripped Bidi/control chars do not consume truncation budget.
    let mut padded = String::new();
    for _ in 0..120 {
        padded.push('\u{202E}');
        padded.push('\x07');
    }
    padded.push_str(&"u".repeat(MAX_POLKIT_USERNAME_CHARS));
    assert_eq!(
        sanitize_polkit_text(&padded, MAX_POLKIT_USERNAME_CHARS),
        "u".repeat(MAX_POLKIT_USERNAME_CHARS)
    );

    // Multi-line spoofed escalation lines collapse into a single space-delimited line.
    let multiline = "Verify\r\npassword\u{2028}for\u{2029}system\u{0085}update";
    assert_eq!(
        sanitize_polkit_text(multiline, MAX_POLKIT_MESSAGE_CHARS),
        "Verify password for system update"
    );
}

#[test]
fn sanitize_polkit_text_handles_large_inputs_and_extreme_caps_without_panic() {
    // Huge noise-only payload collapses to empty.
    let noise: String = "\u{202E}\u{0000}\u{0085}\u{3000}".repeat(2_500);
    assert_eq!(sanitize_polkit_text(&noise, MAX_POLKIT_MESSAGE_CHARS), "");

    // Huge multibyte payload truncates strictly to `max_chars` with trailing ellipsis.
    for (limit, unit) in [
        (MAX_POLKIT_MESSAGE_CHARS, "中"),
        (MAX_POLKIT_ACTION_ID_CHARS, "é"),
        (MAX_POLKIT_USERNAME_CHARS, "🦀"),
        (MAX_POLKIT_ERROR_CHARS, "Ж"),
    ] {
        let huge = unit.repeat(limit * 4);
        let out = sanitize_polkit_text(&huge, limit);
        assert_eq!(out.chars().count(), limit);
        assert!(out.ends_with('…'));
        assert_eq!(sanitize_polkit_text(&out, limit), out);
    }

    // Extreme cap values never overflow.
    for cap in [usize::MAX - 1, usize::MAX] {
        assert_eq!(sanitize_polkit_text("safe", cap), "safe");
        assert_eq!(sanitize_polkit_text("  a\u{202E}b  ", cap), "ab");
    }

    // Word boundary right before ellipsis trims trailing space without exceeding `max_chars`.
    assert_eq!(sanitize_polkit_text("abc def", 4), "abc…");
    assert_eq!(sanitize_polkit_text("abc def", 5), "abc…");
    assert_eq!(sanitize_polkit_text("abc def", 6), "abc d…");
    assert_eq!(sanitize_polkit_text("abc def", 7), "abc def");
}

#[test]
fn polkit_static_copy_pairs_are_distinct_bounded_and_sanitize_idempotently() {
    for &pair in ALL_STATIC_COPY_PAIRS {
        let (zh, en): CopyPair = pair;
        assert_ne!(zh, en, "static copy pair must differ across locales: {zh:?}");
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let text = tr_pair(locale, pair);
            assert!(
                text.chars().count() < MAX_POLKIT_ERROR_CHARS,
                "static copy unexpectedly long: {text:?}"
            );
            assert!(
                !text.contains("  "),
                "double ASCII space in static copy: {text:?}"
            );
            assert!(
                !text.chars().any(|c| c.is_whitespace() && c != ' '),
                "non-space whitespace in static copy: {text:?}"
            );
            assert_eq!(
                sanitize_polkit_text(text, MAX_POLKIT_MESSAGE_CHARS),
                text,
                "static copy mutated by sanitizer: {text:?}"
            );
        }
    }

    assert!(tr_pair(UiLocale::ZhCn, super::COPY_CANCEL_LABEL).contains("Esc"));
    assert!(tr_pair(UiLocale::EnUs, super::COPY_CANCEL_LABEL).contains("Esc"));
    assert!(tr_pair(UiLocale::ZhCn, super::COPY_SUBMIT_LABEL).contains("Enter"));
    assert!(tr_pair(UiLocale::EnUs, super::COPY_SUBMIT_LABEL).contains("Enter"));
}

#[test]
fn canonical_17_bidi_and_18_non_control_ws_match_full_unicode_scan() {
    use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

    let scanned_bidi: Vec<char> = ('\u{0000}'..=char::MAX)
        .filter(|&c| is_bidi_or_invisible_format(c))
        .collect();
    assert_eq!(
        scanned_bidi.as_slice(),
        &CANONICAL_17_BIDI,
        "CANONICAL_17_BIDI drifted from is_bidi_or_invisible_format"
    );

    let scanned_ws: Vec<char> = ('\u{0000}'..=char::MAX)
        .filter(|c| c.is_whitespace())
        .collect();
    assert_eq!(
        scanned_ws.as_slice(),
        &UNICODE_25_WHITESPACE,
        "UNICODE_25_WHITESPACE drifted from Unicode White_Space"
    );

    let non_ctrl_non_ascii_ws: Vec<char> = scanned_ws
        .into_iter()
        .filter(|c| !c.is_control() && !c.is_ascii())
        .collect();
    assert_eq!(non_ctrl_non_ascii_ws.len(), 18);
    for ch in non_ctrl_non_ascii_ws {
        assert_eq!(
            sanitize_polkit_text(&format!("{ch}\u{202E}\x07x{ch}y\u{0085}{ch}"), 8),
            "x y",
            "combined non-control WS U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn sanitize_polkit_text_all_65_controls_edge_positions_and_tight_caps() {
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);

    for ch in controls {
        let is_ws = matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        );
        // Leading/trailing controls never emit stray spaces or consume budget.
        assert_eq!(sanitize_polkit_text(&format!("{ch}x{ch}"), 1), "x", "U+{:04X}", ch as u32);
        assert_eq!(sanitize_polkit_text(&format!("a {ch} b"), 4), "a b", "ws U+{:04X}", ch as u32);
        assert_eq!(sanitize_polkit_text(&format!("a{ch}b"), 0), "", "cap0 U+{:04X}", ch as u32);
        assert_eq!(sanitize_polkit_text(&format!("a{ch}b"), 1), "…", "cap1 U+{:04X}", ch as u32);
        // Separator controls expand to a space at cap=2 and trigger ellipsis trimming ("a…").
        assert_eq!(
            sanitize_polkit_text(&format!("a{ch}b"), 2),
            if is_ws { "a…" } else { "ab" },
            "cap2 U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn sanitize_polkit_text_bidi_between_spaces_and_rtl_preservation() {
    for ch in CANONICAL_17_BIDI {
        // Stripping an invisible Bidi char between spaces must not double-space or break trim.
        assert_eq!(sanitize_polkit_text(&format!("a {ch} b"), 16), "a b", "U+{:04X}", ch as u32);
        assert_eq!(sanitize_polkit_text(&format!("a {ch}"), 16), "a", "trail U+{:04X}", ch as u32);
        assert_eq!(sanitize_polkit_text(&format!("{ch} a"), 16), "a", "lead U+{:04X}", ch as u32);
    }
    // Plain RTL text (Arabic/Hebrew) without Bidi override marks is preserved verbatim.
    assert_eq!(sanitize_polkit_text("مرحبا\u{3000}\tبالعالم", 32), "مرحبا بالعالم");
    assert_eq!(sanitize_polkit_text("שלום\u{202E} עולם", 32), "שלום עולם");
    // ZWJ (U+200D) is stripped while surrounding base emoji scalars remain.
    assert_eq!(sanitize_polkit_text("👨\u{200D}👩\u{200D}👧", 8), "👨👩👧");
    assert_eq!(sanitize_polkit_text("👨\u{200D}👩\u{200D}👧", 2), "👨…");
}

#[test]
fn sanitize_polkit_text_adversarial_cap_sweep_and_word_boundary_truncation() {
    // Interleaved 17 Bidi + 65 controls + 18 non-control WS + ASCII/CJK/emoji.
    let mut raw = String::from("  \u{202E}\x00\u{00A0}Auth");
    raw.extend(CANONICAL_17_BIDI);
    raw.push('\u{2028}');
    raw.push_str("验证");
    raw.extend('\u{0000}'..='\u{001F}');
    raw.push('\u{007F}');
    raw.extend('\u{0080}'..='\u{009F}');
    raw.push_str("🦀ok  ");

    for cap in 0..=24 {
        let out = sanitize_polkit_text(&raw, cap);
        assert!(out.chars().count() <= cap, "cap {cap}: {out:?}");
        assert_eq!(out.trim(), out, "cap {cap}: {out:?}");
        assert!(!out.contains("  "), "cap {cap}: {out:?}");
        assert!(
            !out.chars()
                .any(|c| c.is_control() || CANONICAL_17_BIDI.contains(&c)),
            "cap {cap}: {out:?}"
        );
        assert_eq!(sanitize_polkit_text(&out, cap), out, "idempotent cap {cap}");
    }

    // All 4 production limits at `limit - 1`, `limit`, and `limit + 1`.
    for (limit, fill) in LIMIT_CASES {
        let under: String = std::iter::repeat_n(fill, limit - 1).collect();
        let exact: String = std::iter::repeat_n(fill, limit).collect();
        let over: String = std::iter::repeat_n(fill, limit + 1).collect();
        assert_eq!(sanitize_polkit_text(&under, limit), under);
        assert_eq!(sanitize_polkit_text(&exact, limit), exact);
        assert_eq!(sanitize_polkit_text(&over, limit).chars().count(), limit);
        assert!(sanitize_polkit_text(&over, limit).ends_with('…'));
    }

    // NOTE (prod observation, sanitize_single_line / polkit/state_sync.rs):
    // 1. `sanitize_single_line` strips ESC/BEL/C1 CSI but retains printable ANSI CSI/OSC payload
    //    bytes (`[31m`, `]0;title`), which is safe for GTK labels (no terminal emulation) though
    //    unusual polkitd error strings may show raw brackets.
    // 2. When `populate_prompt` renders a prompt whose `message` or `action_id` sanitizes to empty,
    //    it falls back cleanly to `COPY_PROMPT_EMPTY_MESSAGE` / `COPY_DEFAULT_ACTION`.
}

#[test]
fn polkit_static_copy_table_has_no_duplicate_entries_and_passes_locale_divergence() {
    use std::collections::HashSet;

    let mut seen_zh = HashSet::new();
    let mut seen_en = HashSet::new();
    for &(zh, en) in ALL_STATIC_COPY_PAIRS {
        assert!(seen_zh.insert(zh), "duplicate zh_CN static copy: {zh:?}");
        assert!(seen_en.insert(en), "duplicate en_US static copy: {en:?}");
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, en), Ok(()));
        // Ellipsis (if used) must be typographic U+2026, never three ASCII dots.
        assert!(!zh.contains("..."), "ASCII ellipsis in zh_CN copy: {zh:?}");
        assert!(!en.contains("..."), "ASCII ellipsis in en_US copy: {en:?}");
    }
    assert_eq!(seen_zh.len(), ALL_STATIC_COPY_PAIRS.len());
    assert_eq!(seen_en.len(), ALL_STATIC_COPY_PAIRS.len());
}
