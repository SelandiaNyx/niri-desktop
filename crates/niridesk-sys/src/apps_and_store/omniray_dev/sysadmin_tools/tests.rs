//! Unit tests for `omniray_dev::sysadmin_tools` core offline utilities:
//! `cron`, `unicode_utf8`, `tables` (HTTP status, Linux errno, signals), `ports_and_display`,
//! dispatcher anti-hijack invariants, all 17 canonical Bidi scalars, controls/Unicode whitespace,
//! length bounds, and malformed-input rejections.

use super::cron::eval_cron_at;
use super::ports_and_display::{eval_display_aspect, eval_port_lookup};
use super::tables::{eval_http_status, eval_linux_errno, eval_linux_signal};
use super::unicode_utf8::{eval_unicode_char, eval_utf8_bytes};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};
use crate::apps_and_store::omniray_eval::days_from_civil;

type BidiLabelCase = (char, u32, &'static str);
type AspectCase = (&'static str, &'static str, &'static str);
type CronMacroCase = (&'static str, &'static str, &'static str);

/// Exact canonical 17 Unicode Bidi/BOM/ZWSP format scalars and their safe ASCII labels.
const ALL_17_BIDI_LABELS: [BidiLabelCase; 17] = [
    ('\u{061C}', 0x061C, "ALM"),
    ('\u{200B}', 0x200B, "ZWSP"),
    ('\u{200C}', 0x200C, "ZWNJ"),
    ('\u{200D}', 0x200D, "ZWJ"),
    ('\u{200E}', 0x200E, "LRM"),
    ('\u{200F}', 0x200F, "RLM"),
    ('\u{202A}', 0x202A, "LRE"),
    ('\u{202B}', 0x202B, "RLE"),
    ('\u{202C}', 0x202C, "PDF"),
    ('\u{202D}', 0x202D, "LRO"),
    ('\u{202E}', 0x202E, "RLO"),
    ('\u{2060}', 0x2060, "WJ"),
    ('\u{2066}', 0x2066, "LRI"),
    ('\u{2067}', 0x2067, "RLI"),
    ('\u{2068}', 0x2068, "FSI"),
    ('\u{2069}', 0x2069, "PDI"),
    ('\u{FEFF}', 0xFEFF, "BOM"),
];

const BARE_KEYWORDS: [&str; 12] = [
    "cron", "http", "errno", "sig", "signal", "char", "unicode", "utf8", "port", "ports",
    "aspect", "res",
];

const CONTROL_CHARS: [char; 10] = [
    '\0', '\t', '\n', '\x0B', '\x0C', '\r', '\x1B', '\x7F', '\u{0085}', '\u{009B}',
];

const TEST_MAX_CRON_BYTES: usize = 128;
const TEST_MAX_PORT_BYTES: usize = 64;
const TEST_MAX_ASPECT_BYTES: usize = 48;
const TEST_MAX_TABLE_BYTES: usize = 64;
const TEST_MAX_UTF8_BYTES: usize = 64;

const _: () = {
    assert!(ALL_17_BIDI_LABELS.len() == 17);
    assert!(BARE_KEYWORDS.len() == 12);
    assert!(CONTROL_CHARS.len() == 10);
    assert!(TEST_MAX_CRON_BYTES == 128);
    assert!(TEST_MAX_PORT_BYTES == 64);
    assert!(TEST_MAX_ASPECT_BYTES == 48);
    assert!(TEST_MAX_TABLE_BYTES == 64);
    assert!(TEST_MAX_UTF8_BYTES == 64);
    assert!(TEST_MAX_CRON_BYTES <= MAX_DEV_INPUT_BYTES);
    assert!(TEST_MAX_TABLE_BYTES <= MAX_DEV_INPUT_BYTES);
};

#[test]
fn cron_handles_century_leap_macros_tz_offsets_and_bounds() {
    // 2096-03-01 00:00 UTC -> next Feb 29 skips non-leap century year 2100 and lands on 2104-02-29.
    let mar_2096_utc = days_from_civil(2096, 3, 1) * 86_400;
    let res = eval_cron_at("0 0 29 2 *", mar_2096_utc, 0).expect("must reach 2104-02-29");
    assert!(
        res.subtitle.contains("2104-02-29 00:00"),
        "unexpected subtitle: {}",
        res.subtitle
    );

    // 2025-01-03 23:30:00 UTC (Friday); with UTC+08:00 local is 2025-01-04 07:30 (Saturday).
    let base_utc = days_from_civil(2025, 1, 3) * 86_400 + 23 * 3600 + 30 * 60;
    let tz_plus8 = eval_cron_at("0 8 * * *", base_utc, 8 * 3600).expect("tz+8 cron");
    assert!(
        tz_plus8.subtitle.contains("Next: 2025-01-04 08:00"),
        "unexpected tz+8 subtitle: {}",
        tz_plus8.subtitle
    );

    // Named months, weekdays, Sunday=7 ranges, and Vixie macro expansions.
    let macro_cases: [CronMacroCase; 7] = [
        ("@yearly", "0 0 1 1 *", "2026-01-01 00:00"),
        ("@annually", "0 0 1 1 *", "2026-01-01 00:00"),
        ("@monthly", "0 0 1 * *", "2025-02-01 00:00"),
        ("@weekly", "0 0 * * 0", "2025-01-05 00:00"),
        ("@daily", "0 0 * * *", "2025-01-04 00:00"),
        ("@midnight", "0 0 * * *", "2025-01-04 00:00"),
        ("@hourly", "0 * * * *", "2025-01-04 00:00"),
    ];
    for (macro_expr, norm, expected_next) in macro_cases {
        let out = eval_cron_at(macro_expr, base_utc, 0).expect(macro_expr);
        assert!(out.subtitle.contains(norm), "{macro_expr}: {}", out.subtitle);
        assert!(
            out.subtitle.contains(expected_next),
            "{macro_expr}: {}",
            out.subtitle
        );
    }

    let named = eval_cron_at("15 9 10 Jan Fri", base_utc, 0).expect("named month/dow");
    assert!(named.primary_output.contains("Jan"));
    assert!(named.primary_output.contains("Fri"));
    assert!(named.subtitle.contains("Next: 2025-01-10 09:15"));

    let sun_range = eval_cron_at("0 12 * * 5-7", base_utc, 0).expect("Fri-Sun range");
    assert_eq!(sun_range.primary_output, "At 12:00 on Fri-Sun");
    assert!(sun_range.subtitle.contains("Next: 2025-01-04 12:00"));

    // Mixed step/list expressions must NOT render as "Every 15,30 min" in either branch.
    let mixed_step = eval_cron_at("*/15,30 * * * *", base_utc, 0).expect("mixed step list");
    assert_eq!(mixed_step.primary_output, "min */15,30");
    let mixed_step_hr = eval_cron_at("*/15,30 9-17 * * *", base_utc, 0).expect("mixed step + hour");
    assert_eq!(mixed_step_hr.primary_output, "min */15,30, 09:00-17:59");
    let pure_step = eval_cron_at("*/15 * * * *", base_utc, 0).expect("pure step");
    assert_eq!(pure_step.primary_output, "Every 15 min");
    let pure_step_hr = eval_cron_at("*/15 9-17 * * *", base_utc, 0).expect("pure step + hour");
    assert_eq!(pure_step_hr.primary_output, "Every 15 min, 09:00-17:59");

    // Exact byte-length bound and malformed/control/Bidi rejections.
    let exact_cap = format!("* * * * *{}", " ".repeat(TEST_MAX_CRON_BYTES - 9));
    assert!(eval_cron_at(&exact_cap, base_utc, 0).is_some());
    let over_cap = "*/5 ".repeat(40);
    assert!(eval_cron_at(&over_cap, base_utc, 0).is_none());

    let too_many_items = format!("{} * * * *", (0..33).map(|i| i.to_string()).collect::<Vec<_>>().join(","));
    assert!(eval_cron_at(&too_many_items, base_utc, 0).is_none());

    for bad in [
        "",
        "   ",
        "* * * *",
        "* * * * * *",
        "60 * * * *",
        "* 24 * * *",
        "* * 0 * *",
        "* * 32 * *",
        "* * * 13 *",
        "* * * * 8",
        "*/0 * * * *",
        "*/61 * * * *",
        "10-5 * * * *",
        "0 0 31 2 *",
        "0 0 * * 1\u{202E}",
        "0 0 * * *\x07",
        "@reboot",
    ] {
        assert!(eval_cron_at(bad, base_utc, 0).is_none(), "expected None for {bad:?}");
    }
}

#[test]
fn unicode_inspector_labels_all_17_bidi_and_controls_safely() {
    for (ch, cp, want_label) in ALL_17_BIDI_LABELS {
        let want_primary = format!("U+{cp:04X} · {want_label}");
        let by_raw = eval_unicode_char(&ch.to_string()).expect("raw bidi scalar");
        assert_eq!(by_raw.primary_output, want_primary);
        assert!(!by_raw.primary_output.contains(ch), "leaked raw {cp:04X}");
        assert!(!by_raw.subtitle.contains(ch), "leaked raw {cp:04X} in subtitle");

        for prefix in ["U+", "u+", "0x", "0X"] {
            let query = format!("{prefix}{cp:04X}");
            let by_hex = eval_unicode_char(&query).expect("hex bidi scalar");
            assert_eq!(by_hex.primary_output, want_primary);
            assert!(!by_hex.primary_output.contains(ch));
        }

        // Trimmed padded hex input still resolves safely.
        let padded = format!("  \u{2003}U+{cp:04x}\t  ");
        assert_eq!(eval_unicode_char(&padded).expect("padded hex").primary_output, want_primary);
    }

    // Named invisibles, ASCII space, and controls.
    assert_eq!(eval_unicode_char("\u{00A0}").expect("NBSP").primary_output, "U+00A0 · NBSP");
    assert_eq!(eval_unicode_char("\u{00AD}").expect("SHY").primary_output, "U+00AD · SHY");
    assert_eq!(eval_unicode_char(" ").expect("SPACE").primary_output, "U+0020 · SPACE");
    assert_eq!(eval_unicode_char("\0").expect("NUL").primary_output, "U+0000 · NUL");
    assert_eq!(eval_unicode_char("\t").expect("TAB").primary_output, "U+0009 · TAB");
    assert_eq!(eval_unicode_char("\n").expect("LF").primary_output, "U+000A · LF");
    assert_eq!(eval_unicode_char("\x0B").expect("VT").primary_output, "U+000B · VT");
    assert_eq!(eval_unicode_char("\x0C").expect("FF").primary_output, "U+000C · FF");
    assert_eq!(eval_unicode_char("\r").expect("CR").primary_output, "U+000D · CR");
    assert_eq!(eval_unicode_char("\x1B").expect("ESC").primary_output, "U+001B · ESC");
    assert_eq!(eval_unicode_char("\x7F").expect("DEL").primary_output, "U+007F · DEL");
    assert_eq!(eval_unicode_char("U+0085").expect("NEL").primary_output, "U+0085 · CTRL");
    assert_eq!(eval_unicode_char("U+009B").expect("CSI").primary_output, "U+009B · CTRL");

    // Line/paragraph separators and all Unicode whitespace beyond U+00A0 must be labeled safely.
    for (ch, cp, want_label) in [
        ('\u{1680}', 0x1680, "OGHAM SPACE"),
        ('\u{2000}', 0x2000, "EN QUAD"),
        ('\u{2001}', 0x2001, "EM QUAD"),
        ('\u{2002}', 0x2002, "EN SPACE"),
        ('\u{2003}', 0x2003, "EM SPACE"),
        ('\u{2004}', 0x2004, "3/EM SPACE"),
        ('\u{2005}', 0x2005, "4/EM SPACE"),
        ('\u{2006}', 0x2006, "6/EM SPACE"),
        ('\u{2007}', 0x2007, "FIG SPACE"),
        ('\u{2008}', 0x2008, "PUNCT SPACE"),
        ('\u{2009}', 0x2009, "THIN SPACE"),
        ('\u{200A}', 0x200A, "HAIR SPACE"),
        ('\u{2028}', 0x2028, "LS"),
        ('\u{2029}', 0x2029, "PS"),
        ('\u{202F}', 0x202F, "NNBSP"),
        ('\u{205F}', 0x205F, "MMSP"),
        ('\u{3000}', 0x3000, "IDEO SPACE"),
    ] {
        let want_primary = format!("U+{cp:04X} · {want_label}");
        let by_raw = eval_unicode_char(&ch.to_string()).expect("raw unicode separator");
        assert_eq!(by_raw.primary_output, want_primary);
        assert!(!by_raw.primary_output.contains(ch), "leaked raw {cp:04X}");
        assert!(!by_raw.subtitle.contains(ch), "leaked raw {cp:04X} in subtitle");

        let by_hex = eval_unicode_char(&format!("U+{cp:04X}")).expect("hex unicode separator");
        assert_eq!(by_hex.primary_output, want_primary);
        assert!(!by_hex.primary_output.contains(ch));
    }

    // Highest valid scalar and invalid/surrogate/oversized rejections.
    let max_scalar = eval_unicode_char("U+10FFFF").expect("char::MAX");
    assert!(max_scalar.subtitle.contains("F4 8F BF BF (4 B)"));
    for bad in [
        "",
        "   ",
        "U+",
        "0x",
        "U+110000",
        "U+D800",
        "U+DFFF",
        "U+0000041",
        "U+ZZZZ",
        "ab",
    ] {
        assert!(eval_unicode_char(bad).is_none(), "expected None for {bad:?}");
    }
}

#[test]
fn utf8_bytes_encodes_multibyte_truncates_codepoint_list_and_enforces_cap() {
    let ascii = eval_utf8_bytes("A").expect("single byte");
    assert_eq!(ascii.primary_output, "41");
    assert_eq!(ascii.subtitle, "1 B · 1 chars · U+0041");

    let cjk = eval_utf8_bytes("你好").expect("cjk");
    assert_eq!(cjk.primary_output, "E4 BD A0 E5 A5 BD");
    assert_eq!(cjk.subtitle, "6 B · 2 chars · U+4F60 U+597D");

    // More than 8 chars appends ellipsis in subtitle codepoint preview while encoding all bytes.
    let ten_chars = eval_utf8_bytes("abcdefghij").expect("10 chars");
    assert!(ten_chars.subtitle.ends_with("…"));
    assert!(ten_chars.subtitle.contains("10 B · 10 chars"));

    // Bidi input is represented solely as hex bytes + `U+XXXX` without echoing the raw scalar.
    let bidi = eval_utf8_bytes("\u{202E}").expect("RLO utf8");
    assert_eq!(bidi.primary_output, "E2 80 AE");
    assert_eq!(bidi.subtitle, "3 B · 1 chars · U+202E");
    assert!(!bidi.primary_output.contains('\u{202E}'));

    assert!(eval_utf8_bytes("").is_none());
    assert!(eval_utf8_bytes(&"x".repeat(TEST_MAX_UTF8_BYTES)).is_some());
    assert!(eval_utf8_bytes(&"x".repeat(TEST_MAX_UTF8_BYTES + 1)).is_none());
}

#[test]
fn tables_cover_http_status_errno_aliases_and_signals_with_bounds() {
    // HTTP status classes 1xx..=5xx plus reverse phrase lookup.
    for (code, class_label, phrase) in [
        ("100", "1xx Informational", "Continue"),
        ("200", "2xx Success", "OK"),
        ("308", "3xx Redirection", "Permanent Redirect"),
        ("418", "4xx Client Error", "teapot"),
        ("511", "5xx Server Error", "Network Authentication Required"),
    ] {
        let out = eval_http_status(code).expect(code);
        assert!(out.primary_output.contains(phrase), "{code}: {}", out.primary_output);
        assert!(out.subtitle.contains(class_label), "{code}: {}", out.subtitle);
    }
    assert_eq!(
        eval_http_status("forbidden").expect("reverse 403").primary_output,
        "403 Forbidden"
    );
    // Single-letter queries must not trigger substring fallback; 2+ chars still match.
    assert_eq!(eval_http_status("ok").expect("2-char exact ok").primary_output, "200 OK");
    for bad in ["", "a", "e", "20", "0200", "999", "notfoundxyz", "200\u{202E}"] {
        assert!(eval_http_status(bad).is_none(), "http bad={bad:?}");
    }
    assert!(eval_http_status(&"x".repeat(TEST_MAX_TABLE_BYTES + 1)).is_none());

    // Linux errno numeric lookup, POSIX aliases, prefix omission (`ENOENT`/`NOENT`).
    assert_eq!(eval_linux_errno("EWOULDBLOCK").expect("EWOULDBLOCK").primary_output, "EAGAIN (11)");
    assert_eq!(eval_linux_errno("wouldblock").expect("wouldblock").primary_output, "EAGAIN (11)");
    assert_eq!(eval_linux_errno("ENOTSUP").expect("ENOTSUP").primary_output, "EOPNOTSUPP (95)");
    assert_eq!(eval_linux_errno("notsup").expect("notsup").primary_output, "EOPNOTSUPP (95)");
    assert_eq!(eval_linux_errno("noent").expect("noent").primary_output, "ENOENT (2)");
    assert_eq!(eval_linux_errno("110").expect("110").primary_output, "ETIMEDOUT (110)");
    // Single-letter non-numeric queries must not match via substring; valid exact tokens remain allowed.
    assert_eq!(eval_linux_errno("1").expect("exact 1").primary_output, "EPERM (1)");
    assert_eq!(eval_linux_errno("io").expect("exact EIO").primary_output, "EIO (5)");
    for bad in ["", "a", "e", "E", "0", "15", "999", "ENOEXISTSXYZ", "11\x07"] {
        assert!(eval_linux_errno(bad).is_none(), "errno bad={bad:?}");
    }
    assert!(eval_linux_errno(&"E".repeat(TEST_MAX_TABLE_BYTES + 1)).is_none());

    // Signals: exact 1..=31 coverage, case-insensitivity, with/without `SIG` prefix.
    for sig_num in 1..=31 {
        let out = eval_linux_signal(&sig_num.to_string()).expect("signal 1..=31");
        assert!(out.primary_output.starts_with("SIG"));
        assert!(out.primary_output.ends_with(&format!("({sig_num})")));
    }
    assert_eq!(eval_linux_signal("kill").expect("kill").primary_output, "SIGKILL (9)");
    assert_eq!(eval_linux_signal("sigterm").expect("sigterm").primary_output, "SIGTERM (15)");
    for bad in ["", "0", "32", "-9", "S", "SIGFAKE", "9\u{202E}"] {
        assert!(eval_linux_signal(bad).is_none(), "signal bad={bad:?}");
    }
    assert!(eval_linux_signal(&"S".repeat(TEST_MAX_TABLE_BYTES + 1)).is_none());
}

#[test]
fn port_lookup_covers_iana_bands_precedence_and_bounds() {
    let pg = eval_port_lookup("5432").expect("postgres port");
    assert_eq!(pg.primary_output, "5432/TCP · PostgreSQL");
    assert!(pg.subtitle.contains("Registered"));

    let wg = eval_port_lookup("51820").expect("wireguard port");
    assert_eq!(wg.primary_output, "51820/UDP · WireGuard");
    assert!(wg.subtitle.contains("Dynamic / Ephemeral"));

    let cups = eval_port_lookup("631").expect("cups port");
    assert_eq!(cups.primary_output, "631/TCP · CUPS IPP");
    assert!(cups.subtitle.contains("Well-Known (System)"));

    // Exact IANA band boundary ports (`1`, `1023`, `1024`, `49151`, `49152`, `65535`).
    assert!(eval_port_lookup("1").expect("1").subtitle.contains("Well-Known (System)"));
    assert!(eval_port_lookup("1023").expect("1023").subtitle.contains("Well-Known (System)"));
    assert!(eval_port_lookup("1024").expect("1024").subtitle.contains("Registered"));
    assert!(eval_port_lookup("49151").expect("49151").subtitle.contains("Registered"));
    assert!(eval_port_lookup("49152").expect("49152").subtitle.contains("Dynamic / Ephemeral"));
    assert!(eval_port_lookup("65535").expect("65535").subtitle.contains("Dynamic / Ephemeral"));

    // Reverse lookup precedence: exact name wins over prefix/description matches.
    assert_eq!(eval_port_lookup("http").expect("exact http").primary_output, "80/TCP · HTTP");
    assert_eq!(eval_port_lookup("ssh").expect("exact ssh").primary_output, "22/TCP · SSH");
    assert_eq!(eval_port_lookup("ollama").expect("ollama").primary_output, "11434/TCP · Ollama");
    assert_eq!(eval_port_lookup("0005432").expect("leading zeros").primary_output, "5432/TCP · PostgreSQL");

    for bad in ["", "0", "65536", "70000", "s", "x", "\u{202E}5432", "5432\x07"] {
        assert!(eval_port_lookup(bad).is_none(), "port bad={bad:?}");
    }
    assert!(eval_port_lookup(&"a".repeat(TEST_MAX_PORT_BYTES + 1)).is_none());
}

#[test]
fn display_aspect_computes_gcd_tiers_scaling_and_rejects_malformed() {
    let cases: [AspectCase; 5] = [
        ("3840x2160", "16:9 · 8.29 MP (4K UHD)", "1.25× 3072×1728 · 1.5× 2560×1440 · 2× 1920×1080"),
        ("3440×1440", "43:18 · 4.95 MP (UWQHD)", "3440×1440"),
        ("2560 X 1600", "16:10 · 4.10 MP (WQXGA)", "2× 1280×800"),
        ("1080x1920", "9:16 · 2.07 MP", "2× 540×960"),
        ("32768x32768", "1:1 · 1073.74 MP", "2× 16384×16384"),
    ];
    for (query, want_out, want_sub_part) in cases {
        let out = eval_display_aspect(query).expect(query);
        assert_eq!(out.primary_output, want_out, "query={query:?}");
        assert!(out.subtitle.contains(want_sub_part), "{query}: {}", out.subtitle);
    }

    for bad in [
        "",
        "0x1080",
        "1920x0",
        "32769x1080",
        "1920x32769",
        "1920x",
        "x1080",
        "1920x1080x720",
        "1920x1080px",
        "1920x1080\u{202E}",
        "-1920x1080",
    ] {
        assert!(eval_display_aspect(bad).is_none(), "aspect bad={bad:?}");
    }
    assert!(eval_display_aspect(&format!("1920{}x1080", " ".repeat(TEST_MAX_ASPECT_BYTES))).is_none());
}

#[test]
fn dispatcher_enforces_bare_word_anti_hijack_unicode_whitespace_and_control_rejection() {
    for kw in BARE_KEYWORDS {
        assert!(try_eval_dev_tool(kw).is_none(), "bare keyword hijacked: {kw:?}");
        assert!(
            try_eval_dev_tool(&kw.to_ascii_uppercase()).is_none(),
            "uppercase bare keyword hijacked: {kw:?}"
        );
    }

    // Unicode whitespace separator (`EM SPACE` U+2003, `NBSP` U+00A0) splits safely.
    assert_eq!(
        try_eval_dev_tool("port\u{2003}5432").expect("em-space split").primary_output,
        "5432/TCP · PostgreSQL"
    );
    assert_eq!(
        try_eval_dev_tool("char\u{00A0}U+202E").expect("nbsp split").primary_output,
        "U+202E · RLO"
    );
    assert_eq!(
        try_eval_dev_tool("res\u{2003}3440×1440").expect("aspect em-space").primary_output,
        "43:18 · 4.95 MP (UWQHD)"
    );

    // Control and Bidi chars appended to structured queries never trigger bogus matches.
    for ctrl in CONTROL_CHARS {
        let q_port = format!("port 5432{ctrl}x");
        assert!(try_eval_dev_tool(&q_port).is_none(), "leaked ctrl {ctrl:?}");
        let q_sig = format!("sig 9{ctrl}x");
        assert!(try_eval_dev_tool(&q_sig).is_none(), "leaked ctrl {ctrl:?}");
    }
    assert!(try_eval_dev_tool("port \u{202E}5432").is_none());
    assert!(try_eval_dev_tool(&format!("utf8 {}", "a".repeat(MAX_DEV_INPUT_BYTES + 20))).is_none());
}

#[test]
fn cron_dom_dow_or_semantics_negative_tz_and_describe_branches() {
    // 2025-01-03 23:30:00 UTC (Friday).
    let base_utc = days_from_civil(2025, 1, 3) * 86_400 + 23 * 3600 + 30 * 60;

    // Strict round-up to next minute: 2025-01-03 23:30:00 must fire at 23:31, not 23:30.
    let next_min = eval_cron_at("* * * * *", base_utc, 0).expect("every minute");
    assert_eq!(next_min.primary_output, "Every minute");
    assert!(next_min.subtitle.contains("Next: 2025-01-03 23:31"));

    // Negative timezone offset crossing backward across day and year boundary.
    let ny_base = days_from_civil(2025, 1, 1) * 86_400 + 2 * 3600; // 2024-12-31 21:00 UTC-5
    let ny_fire = eval_cron_at("30 21 31 12 *", ny_base, -5 * 3600).expect("tz-5 year wrap");
    assert!(ny_fire.subtitle.contains("Next: 2024-12-31 21:30"));

    // Vixie cron OR semantics when both DOM and DOW are restricted:
    // 2025-01-04 is Saturday (matches DOW=6), even though DOM=15 is far away.
    let or_match = eval_cron_at("0 9 15 * 6", base_utc, 0).expect("dom/dow OR");
    assert!(or_match.subtitle.contains("Next: 2025-01-04 09:00"));

    // Case-insensitive macro and Unicode whitespace padding around cron expression.
    let ci_macro = eval_cron_at("\u{2003}@DAILY\u{00A0}", base_utc, 0).expect("padded @DAILY");
    assert!(ci_macro.subtitle.contains("0 0 * * *"));

    // Describe branches: single hour, minute list + single hour, month list, single-hour minute step.
    let step_hr = eval_cron_at("*/15 9 * * *", base_utc, 0).expect("step single hour");
    assert_eq!(step_hr.primary_output, "Every 15 min, hour 9");
    let list_hr = eval_cron_at("0,30 9 1,15 1,7 *", base_utc, 0).expect("list hour/dom/month");
    assert_eq!(list_hr.primary_output, "min 0,30, hour 9, day 1,15, month 1,7");

    // Malformed step/range/list syntaxes must all reject cleanly.
    for bad in [
        "*/2/3 * * * *",
        "1-5-7 * * * *",
        "1-5/0 * * * *",
        "0 0 1 janx *",
        "0 0 * * monx",
        "0 0 * * *,",
        ",0 0 * * *",
        "0 0 * * 0-7/0",
    ] {
        assert!(eval_cron_at(bad, base_utc, 0).is_none(), "expected None for {bad:?}");
    }
}

#[test]
fn unicode_utf8_and_tables_cover_boundary_and_overflow_inputs() {
    // Multi-char padded single visible char, leading-zero hex, lowercase hex, NUL hex.
    assert_eq!(eval_unicode_char("  A  ").expect("padded A").primary_output, "U+0041 · A");
    assert_eq!(eval_unicode_char("U+0000").expect("hex NUL").primary_output, "U+0000 · NUL");
    assert_eq!(eval_unicode_char("0x1f600").expect("emoji hex").primary_output, "U+1F600 · 😀");
    assert_eq!(eval_unicode_char("U+000041").expect("6-digit hex").primary_output, "U+0041 · A");
    assert!(eval_unicode_char("\u{202E}U+0041").is_none());

    // Exact 8-char UTF-8 preview omits ellipsis; 9 chars adds ellipsis; 4-byte emoji encodes cleanly.
    let eight = eval_utf8_bytes("abcdefgh").expect("8 chars");
    assert!(!eight.subtitle.ends_with('…'));
    let nine = eval_utf8_bytes("abcdefghi").expect("9 chars");
    assert!(nine.subtitle.ends_with('…'));
    let emoji = eval_utf8_bytes("🐱").expect("cat emoji");
    assert_eq!(emoji.primary_output, "F0 9F 90 B1");
    assert_eq!(emoji.subtitle, "4 B · 1 chars · U+1F431");
    // 16 four-byte emojis == exact 64-byte cap; adding 1 ASCII byte exceeds cap.
    assert!(eval_utf8_bytes(&"🐱".repeat(16)).is_some());
    assert!(eval_utf8_bytes(&format!("{}x", "🐱".repeat(16))).is_none());

    // Tables: case-insensitive substring, leading zeros, integer overflow, and exact cap.
    assert_eq!(eval_http_status("TEAPOT").expect("teapot").primary_output, "418 I'm a teapot");
    assert!(eval_http_status(" 200").is_none());
    assert!(eval_http_status(&"z".repeat(TEST_MAX_TABLE_BYTES)).is_none());

    assert_eq!(eval_linux_errno("00011").expect("leading zero 11").primary_output, "EAGAIN (11)");
    assert_eq!(eval_linux_errno("pipe").expect("pipe substring").primary_output, "EPIPE (32)");
    assert!(eval_linux_errno("999999999999999999999").is_none());
    assert!(eval_linux_errno("-1").is_none());

    assert_eq!(eval_linux_signal("09").expect("leading zero 9").primary_output, "SIGKILL (9)");
    assert_eq!(eval_linux_signal("SiGkIlL").expect("mixed case").primary_output, "SIGKILL (9)");
    assert!(eval_linux_signal("poll").is_none());
    assert!(eval_linux_signal("999999999999999999999").is_none());
}

#[test]
fn ports_and_display_cover_unlisted_precedence_unicode_sep_and_rounding() {
    // Unlisted port returns generic IANA band output; description/prefix precedence holds.
    let unlisted = eval_port_lookup("12345").expect("unlisted registered");
    assert_eq!(unlisted.primary_output, "Port 12345");
    assert!(unlisted.subtitle.contains("IANA Registered port (unlisted in quick table)"));
    assert_eq!(eval_port_lookup("dock").expect("prefix dock").primary_output, "2375/TCP · Docker");
    assert_eq!(eval_port_lookup("valkey").expect("desc valkey").primary_output, "6379/TCP · Redis");
    assert!(eval_port_lookup("99999999").is_none());
    assert!(eval_port_lookup(" 5432").is_none());

    // Unicode whitespace around `×`, fractional-scale rounding on 1366×768, 32:9 DQHD, 8K UHD.
    let uw_sep = eval_display_aspect("1920\u{2003}×\u{00A0}1080").expect("unicode sep");
    assert_eq!(uw_sep.primary_output, "16:9 · 2.07 MP (FHD)");
    let odd = eval_display_aspect("1366x768").expect("odd rounding");
    assert!(odd.subtitle.contains("1.25× 1093×614 · 1.5× 911×512 · 2× 683×384"));
    let dqhd = eval_display_aspect("5120x1440").expect("dqhd");
    assert_eq!(dqhd.primary_output, "32:9 · 7.37 MP (DQHD)");
    let uhd8k = eval_display_aspect("7680x4320").expect("8k");
    assert_eq!(uhd8k.primary_output, "16:9 · 33.18 MP (8K UHD)");
    assert!(eval_display_aspect("9999999999x1080").is_none());
}
