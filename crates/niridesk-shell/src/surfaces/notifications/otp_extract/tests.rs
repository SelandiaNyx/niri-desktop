//! Focused unit tests for `otp_extract` submodules (window bounds, UTF-8 boundaries,
//! distance cutoff, word-boundary cue matching, Bidi/control/Unicode whitespace behavior,
//! token normalization, and edge-case false-positive guards).
//!
//! Pure Rust, zero GTK display requirement, zero hardcoded host paths, zero `env::set_var`.
//! Complements the broader bilingual integration tests in `notifications::tests`.

use super::cues::{
    CURRENCY_SUFFIXES, EN_STRONG_CUES, NON_OTP_ID_MARKERS, ZH_STRONG_CUES,
    collect_cue_positions, has_any_strong_cue, has_valid_generic_code_cue, is_bidi_or_invisible,
};
use super::filters::is_rejected_by_neighbors;
use super::scoring::{MAX_OTP_SCAN_BYTES, OTP_HEAD_WINDOW_BYTES, OTP_TAIL_WINDOW_BYTES};
use super::tokenize::{normalize_token, tokenize_candidates};
use super::{ceil_char_boundary, extract_otp_code, floor_char_boundary};

type TokenSpan<'a> = (usize, usize, &'a str);
type NormalizedToken = (String, bool);
type OtpCase = (&'static str, &'static str, Option<&'static str>);
type BoundaryCase = (&'static str, usize, usize, usize);

/// Exact canonical 17 Unicode Bidi / invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', // ARABIC LETTER MARK
    '\u{200B}', // ZERO WIDTH SPACE
    '\u{200C}', // ZERO WIDTH NON-JOINER
    '\u{200D}', // ZERO WIDTH JOINER
    '\u{200E}', // LEFT-TO-RIGHT MARK
    '\u{200F}', // RIGHT-TO-LEFT MARK
    '\u{202A}', // LEFT-TO-RIGHT EMBEDDING
    '\u{202B}', // RIGHT-TO-LEFT EMBEDDING
    '\u{202C}', // POP DIRECTIONAL FORMATTING
    '\u{202D}', // LEFT-TO-RIGHT OVERRIDE
    '\u{202E}', // RIGHT-TO-LEFT OVERRIDE
    '\u{2060}', // WORD JOINER
    '\u{2066}', // LEFT-TO-RIGHT ISOLATE
    '\u{2067}', // RIGHT-TO-LEFT ISOLATE
    '\u{2068}', // FIRST STRONG ISOLATE
    '\u{2069}', // POP DIRECTIONAL ISOLATE
    '\u{FEFF}', // ZERO WIDTH NO-BREAK SPACE / BOM
];

const UNICODE_WHITESPACE_SAMPLES: [char; 13] = [
    '\r', '\n', '\t', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const CONTROL_CHARS: [char; 6] = ['\x00', '\x07', '\x08', '\x1B', '\x1F', '\x7F'];

const _: () = {
    assert!(OTP_HEAD_WINDOW_BYTES > 0);
    assert!(OTP_TAIL_WINDOW_BYTES > 0);
    assert!(OTP_HEAD_WINDOW_BYTES + OTP_TAIL_WINDOW_BYTES == MAX_OTP_SCAN_BYTES);
    assert!(MAX_OTP_SCAN_BYTES == 2048);
    assert!(OTP_HEAD_WINDOW_BYTES == 1536);
    assert!(OTP_TAIL_WINDOW_BYTES == 512);
    assert!(!ZH_STRONG_CUES.is_empty());
    assert!(!EN_STRONG_CUES.is_empty());
    assert!(!NON_OTP_ID_MARKERS.is_empty());
    assert!(!CURRENCY_SUFFIXES.is_empty());
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(UNICODE_WHITESPACE_SAMPLES.len() == 13);
};

#[test]
fn bounded_scan_checks_head_and_tail_windows_and_skips_middle_gap() {
    let head_prefix = "Your OTP is 482913. ";
    let body_head = format!("{head_prefix}{}", "x".repeat(MAX_OTP_SCAN_BYTES + 200));
    assert_eq!(extract_otp_code("", &body_head), Some("482913".to_string()));

    let tail_suffix = " Your OTP is 918273.";
    let body_tail = format!("{}{tail_suffix}", "x".repeat(MAX_OTP_SCAN_BYTES + 200));
    assert_eq!(extract_otp_code("", &body_tail), Some("918273".to_string()));

    // Place the OTP strictly beyond head (1536) and before tail (len - 512).
    let left_pad = "x".repeat(OTP_HEAD_WINDOW_BYTES + 64);
    let right_pad = "x".repeat(OTP_TAIL_WINDOW_BYTES + 64);
    let body_mid = format!("{left_pad} Your OTP is 556677. {right_pad}");
    assert_eq!(extract_otp_code("", &body_mid), None);
}

#[test]
fn bounded_scan_exact_2048_boundary_and_straddling_tokens() {
    // At exact MAX_OTP_SCAN_BYTES (2048), the entire buffer is scanned with no gap.
    let needle = " OTP 314159 ";
    let left_len = OTP_HEAD_WINDOW_BYTES - 2;
    let right_len = MAX_OTP_SCAN_BYTES - left_len - needle.len();
    let exact_2048 = format!("{}{needle}{}", "x".repeat(left_len), "x".repeat(right_len));
    assert_eq!(exact_2048.len(), MAX_OTP_SCAN_BYTES);
    assert_eq!(extract_otp_code("", &exact_2048), Some("314159".to_string()));

    // Adding 1 byte switches to head+tail slicing; a token straddling OTP_HEAD_WINDOW_BYTES
    // must not be extracted as a truncated partial code or complete code.
    let head_straddle = format!(
        "{} OTP 123456 {}",
        "x".repeat(OTP_HEAD_WINDOW_BYTES - 8),
        "x".repeat(OTP_TAIL_WINDOW_BYTES + 32)
    );
    assert!(head_straddle.len() > MAX_OTP_SCAN_BYTES);
    assert_eq!(extract_otp_code("", &head_straddle), None);

    // Summary is also bounded by MAX_OTP_SCAN_BYTES; a code hidden in summary's gap falls back
    // to body cleanly.
    let mid_summary = format!(
        "{} OTP 111222 {}",
        "x".repeat(OTP_HEAD_WINDOW_BYTES + 32),
        "x".repeat(OTP_TAIL_WINDOW_BYTES + 32)
    );
    assert_eq!(
        extract_otp_code(&mid_summary, "Your OTP is 654321"),
        Some("654321".to_string())
    );
}

#[test]
fn char_boundary_helpers_handle_empty_multibyte_and_oversized_indices() {
    let cases: &[BoundaryCase] = &[
        ("", 0, 0, 0),
        ("", 10, 0, 0),
        ("", usize::MAX, 0, 0),
        ("abc", 0, 0, 0),
        ("abc", 2, 2, 2),
        ("abc", 3, 3, 3),
        ("abc", usize::MAX, 3, 3),
        ("éé", 1, 0, 2),
        ("éé", 2, 2, 2),
        ("éé", 3, 2, 4),
        ("中字", 1, 0, 3),
        ("中字", 2, 0, 3),
        ("中字", 3, 3, 3),
        ("中字", 4, 3, 6),
        ("🔐🔑", 1, 0, 4),
        ("🔐🔑", 2, 0, 4),
        ("🔐🔑", 3, 0, 4),
        ("🔐🔑", 4, 4, 4),
        ("🔐🔑", 5, 4, 8),
        ("🔐🔑", 99, 8, 8),
    ];
    for &(s, idx, exp_floor, exp_ceil) in cases {
        let floor = floor_char_boundary(s, idx);
        let ceil = ceil_char_boundary(s, idx);
        assert!(s.is_char_boundary(floor), "non-boundary floor for {s:?}@{idx}");
        assert!(s.is_char_boundary(ceil), "non-boundary ceil for {s:?}@{idx}");
        assert_eq!((floor, ceil), (exp_floor, exp_ceil), "failed for {s:?}@{idx}");
    }
}

#[test]
fn bounded_scan_handles_multibyte_boundaries_without_panicking() {
    // '中' is 3 bytes in UTF-8; pick paddings so cut offsets land inside multi-byte chars.
    let s = "中".repeat(900);
    let floor = floor_char_boundary(&s, OTP_HEAD_WINDOW_BYTES + 1);
    let ceil = ceil_char_boundary(&s, OTP_HEAD_WINDOW_BYTES + 1);
    assert!(s.is_char_boundary(floor));
    assert!(s.is_char_boundary(ceil));
    assert!(floor <= OTP_HEAD_WINDOW_BYTES + 1 && ceil > OTP_HEAD_WINDOW_BYTES);
    assert_eq!(ceil - floor, 3);

    let payload = format!("a{}{}", "中".repeat(800), " 验证码 654321");
    assert!(payload.len() > MAX_OTP_SCAN_BYTES);
    assert_eq!(extract_otp_code("", &payload), Some("654321".to_string()));

    // 4-byte emoji padding around head/tail cuts.
    let emoji_payload = format!("a{}{}", "🔐".repeat(600), " OTP 847291");
    assert!(emoji_payload.len() > MAX_OTP_SCAN_BYTES);
    assert_eq!(
        extract_otp_code("", &emoji_payload),
        Some("847291".to_string())
    );

    // Multibyte whitespace (`\u{3000}`) and multibyte URL segments around ±128-byte lookbacks.
    let mb_url = format!(
        "{}\u{3000}www.482913.例.com\u{3000}验证码",
        "中".repeat(50)
    );
    assert_eq!(extract_otp_code("", &mb_url), None);
    let mb_ok = format!(
        "{}\u{3000}验证码\u{3000}654321\u{3000}{}",
        "中".repeat(50),
        "字".repeat(50)
    );
    assert_eq!(extract_otp_code("", &mb_ok), Some("654321".to_string()));
}

#[test]
fn handles_all_17_canonical_bidi_chars_around_and_inside_tokens() {
    let all_bidi: String = ALL_17_BIDI_CHARS.iter().copied().collect();
    // Invisible-only inputs never produce a code.
    assert_eq!(extract_otp_code(&all_bidi, &all_bidi), None);

    for ch in ALL_17_BIDI_CHARS {
        let en = format!("{ch}OTP{ch}482913{ch}");
        assert_eq!(
            extract_otp_code("", &en),
            Some("482913".to_string()),
            "EN surrounding bidi {ch:?}"
        );

        let zh = format!("{ch}验证码{ch}918273{ch}");
        assert_eq!(
            extract_otp_code("", &zh),
            Some("918273".to_string()),
            "ZH surrounding bidi {ch:?}"
        );

        // Splitting inside a code via any Bidi char never fuses the halves into "482913".
        let split_3_3 = format!("OTP 482{ch}913");
        assert_eq!(
            extract_otp_code("", &split_3_3),
            None,
            "3+3 split with {ch:?} must not extract partial digits"
        );
        let split_2_4 = format!("OTP 48{ch}2913");
        assert_ne!(
            extract_otp_code("", &split_2_4).as_deref(),
            Some("482913"),
            "2+4 split with {ch:?} must not fuse"
        );
    }

    // All 17 Bidi chars embedded alongside a valid OTP message do not panic or corrupt extraction.
    let noisy = format!("{all_bidi} Your verification code is {all_bidi}739154{all_bidi}");
    assert_eq!(extract_otp_code("", &noisy), Some("739154".to_string()));
}

#[test]
fn handles_unicode_whitespace_control_chars_and_empty_or_non_ascii_digits() {
    // Empty and whitespace-only fields.
    assert_eq!(extract_otp_code("", ""), None);
    assert_eq!(extract_otp_code("   \t\r\n", "\u{3000}\u{00A0}\u{0085}"), None);

    for ws in UNICODE_WHITESPACE_SAMPLES {
        let en = format!("OTP{ws}482913{ws}");
        assert_eq!(
            extract_otp_code("", &en),
            Some("482913".to_string()),
            "EN whitespace {ws:?}"
        );
        let zh = format!("动态码{ws}654321{ws}");
        assert_eq!(
            extract_otp_code("", &zh),
            Some("654321".to_string()),
            "ZH whitespace {ws:?}"
        );
    }

    for ctrl in CONTROL_CHARS {
        let msg = format!("OTP{ctrl}527391{ctrl}");
        assert_eq!(
            extract_otp_code("", &msg),
            Some("527391".to_string()),
            "control delimiter {ctrl:?}"
        );
        let split = format!("OTP 527{ctrl}391");
        assert_eq!(
            extract_otp_code("", &split),
            None,
            "control inside code {ctrl:?}"
        );
    }

    // Non-ASCII digits (fullwidth / Arabic-Indic) are ignored by ASCII digit fast-path.
    assert_eq!(extract_otp_code("安全", "验证码 ４８２９１３"), None);
    assert_eq!(extract_otp_code("Auth", "OTP ١٢٣٤٥٦"), None);
    // Single ASCII digit cannot match any OTP format.
    assert_eq!(extract_otp_code("Auth", "OTP 7"), None);
    assert_eq!(extract_otp_code("Auth", "OTP A7B"), None);
}

#[test]
fn cue_tables_word_boundaries_and_generic_code_reject_prefixes() {
    for &cue in ZH_STRONG_CUES {
        let text = format!("通知：{cue} 482913");
        let lower = text.to_ascii_lowercase();
        assert!(has_any_strong_cue(&lower), "missing ZH cue {cue:?}");
        assert!(
            !collect_cue_positions(&lower).is_empty(),
            "no cue offset for {cue:?}"
        );
        assert_eq!(extract_otp_code("", &text), Some("482913".to_string()));
    }

    for &cue in EN_STRONG_CUES {
        let lower = format!("your {cue} is 482913");
        assert!(has_any_strong_cue(&lower), "missing EN cue {cue:?}");
        assert!(
            !collect_cue_positions(&lower).is_empty(),
            "no cue offset for {cue:?}"
        );
        let upper = lower.to_ascii_uppercase();
        assert_eq!(extract_otp_code("", &upper), Some("482913".to_string()));
    }

    // Substrings must not satisfy English word boundaries.
    for fake in [
        "myotp value 482913",
        "otp2 value 482913",
        "x2fax value 482913",
        "opcode returned 482913",
        "spin dial 482913",
        "pinner tool 482913",
        "unverify link 482913",
        "codebase ref 482913",
        "encode value 482913",
        "decode value 482913",
        "coder badge 482913",
    ] {
        assert_eq!(extract_otp_code("", fake), None, "substring leak: {fake:?}");
    }

    // Rejected generic `"code"` qualifier prefixes.
    for prefix in [
        "error", "exit", "status", "http", "return", "source", "zip", "postal", "area", "country",
        "promo", "coupon", "discount", "referral", "invite", "qr", "bar", "color", "colour", "hex",
        "swift", "iban", "mcc", "icd", "err",
    ] {
        let sample = format!("{prefix} code 482913");
        assert!(
            !has_valid_generic_code_cue(&sample),
            "generic code prefix leaked: {prefix:?}"
        );
        assert_eq!(extract_otp_code("", &sample), None, "extracted for {prefix:?}");
    }

    assert!(has_valid_generic_code_cue("your code is 482913"));
    assert!(has_valid_generic_code_cue("code 482913"));
    assert!(has_valid_generic_code_cue("error code 10 and code 482913"));
}

#[test]
fn tokenizer_spans_and_token_normalization_cover_valid_and_rejected_shapes() {
    let sample = "中 G-482913 -9988- 123-456 123-456-7890 AB12CD";
    let spans: Vec<TokenSpan<'_>> = tokenize_candidates(sample);
    for &(start, end, tok) in &spans {
        assert_eq!(&sample[start..end], tok);
    }
    let toks: Vec<&str> = spans.into_iter().map(|(_, _, t)| t).collect();
    assert_eq!(toks, vec!["G-482913", "9988", "123-456", "123-456-7890", "AB12CD"]);

    let norm = |raw: &str| -> Option<NormalizedToken> { normalize_token(raw, 0, raw.len(), raw) };

    // Google 2FA format (case-insensitive prefix, exact 6 digits).
    assert_eq!(norm("G-482913"), Some(("482913".into(), true)));
    assert_eq!(norm("g-004829"), Some(("004829".into(), true)));
    assert_eq!(norm("G-48291"), None);
    assert_eq!(norm("G-4829134"), None);
    assert_eq!(norm("G-48A913"), None);
    assert_eq!(norm("H-482913"), None);

    // Grouped numeric formats.
    assert_eq!(norm("123-456"), Some(("123456".into(), true)));
    assert_eq!(norm("000-000"), Some(("000000".into(), true)));
    assert_eq!(norm("1234-5678"), Some(("12345678".into(), true)));
    assert_eq!(norm("12-3456"), None);
    assert_eq!(norm("1234-56"), None);
    assert_eq!(norm("123-456-789"), None);
    assert_eq!(norm("2026-04"), None);

    // Attached `+` before or `-` after grouped numeric tokens disqualifies them.
    let plus_grouped = "+123-456";
    assert_eq!(normalize_token(plus_grouped, 1, plus_grouped.len(), "123-456"), None);
    let trail_hyphen = "123-456-";
    assert_eq!(normalize_token(trail_hyphen, 0, 7, "123-456"), None);

    // Length bounds and exact calendar year boundaries (1900..=2099 rejected).
    assert_eq!(norm("123"), None);
    assert_eq!(norm("0001"), Some(("0001".into(), true)));
    assert_eq!(norm("1899"), Some(("1899".into(), true)));
    assert_eq!(norm("1900"), None);
    assert_eq!(norm("1999"), None);
    assert_eq!(norm("2026"), None);
    assert_eq!(norm("2099"), None);
    assert_eq!(norm("2100"), Some(("2100".into(), true)));
    assert_eq!(norm("12345"), Some(("12345".into(), true)));
    assert_eq!(norm("123456"), Some(("123456".into(), true)));
    assert_eq!(norm("1234567"), Some(("1234567".into(), true)));
    assert_eq!(norm("12345678"), Some(("12345678".into(), true)));
    assert_eq!(norm("123456789"), None);

    // Alphanumeric: uppercase 6-8 chars with at least 1 digit (scoring requires >=2 digits).
    assert_eq!(norm("A123"), None);
    assert_eq!(norm("A1234"), None);
    assert_eq!(norm("ABCDEF"), None);
    assert_eq!(norm("ab1234"), None);
    assert_eq!(norm("Ab1234"), None);
    assert_eq!(norm("A1B2C3"), Some(("A1B2C3".into(), false)));
    assert_eq!(norm("AB123456"), Some(("AB123456".into(), false)));
    assert_eq!(norm("AB1234567"), None);

    // Unit/currency/quarter/framerate suffixes rejected regardless of digits.
    for suf in [
        "PX", "REM", "EM", "KB", "MB", "GB", "TB", "HZ", "MS", "FPS", "Q1", "Q2", "Q3", "Q4",
        "USD", "CNY", "RMB", "EUR", "GBP",
    ] {
        let tok = format!("1234{suf}");
        assert_eq!(norm(&tok), None, "unit suffix leaked: {tok}");
    }
    assert_eq!(norm("120FPS"), None);
    assert_eq!(norm("2026Q1"), None);
    assert_eq!(norm("2026Q4"), None);

    // Calendar YYYY-MMDD grouped dates rejected; non-date 4-4 groups preserved.
    for date in ["2026-0412", "2024-0229", "2025-1231", "1900-0101", "2099-1231"] {
        assert_eq!(norm(date), None, "date leaked: {date}");
        assert_eq!(extract_otp_code("", &format!("OTP {date}")), None);
    }
    for valid in [
        ("1234-5678", "12345678"),
        ("1899-0412", "18990412"),
        ("2100-0412", "21000412"),
        ("2026-1301", "20261301"),
        ("2026-0400", "20260400"),
        ("2026-0431", "20260431"),
        ("2026-0230", "20260230"),
    ] {
        assert_eq!(norm(valid.0), Some((valid.1.into(), true)));
    }
}

#[test]
fn rejects_false_positive_traps_years_prices_phones_urls_hashes_and_durations() {
    let cases: &[OtpCase] = &[
        // Years.
        ("Year", "OTP 1900", None),
        ("Year", "OTP 2026", None),
        ("Year", "OTP 2099", None),
        ("Not Year", "OTP 1899", Some("1899")),
        ("Not Year", "OTP 2100", Some("2100")),
        // Prices & currency symbols/suffixes.
        ("Price", "OTP $4829", None),
        ("Price", "OTP $ 4829", None),
        ("Price", "OTP ¥2990", None),
        ("Price", "OTP ￥5999", None),
        ("Price", "OTP €1234", None),
        ("Price", "OTP £9999", None),
        ("Price", "OTP price 19.9999", None),
        ("Price", "OTP total 4829.99", None),
        ("Price", "OTP 4829元", None),
        ("Price", "OTP 4829 块", None),
        ("Price", "OTP 4829美元", None),
        ("Price", "OTP 4829欧元", None),
        ("Price", "OTP 4829英镑", None),
        ("Price", "OTP 4829 USD", None),
        ("Price", "OTP 4829 CNY", None),
        ("Price", "OTP 4829 RMB", None),
        ("Price", "OTP 4829 EUR", None),
        ("Price", "OTP 4829 GBP", None),
        ("Sale", "OTP discount 8888折", None),
        ("Rate", "OTP 5000%", None),
        ("Rate", "OTP 5000 %", None),
        // Times, ports, hex literals, URLs, emails, paths, query strings, hashes.
        ("Schedule", "Verify at 14:3000", None),
        ("Port", "OTP localhost:8080", None),
        ("Colon", "OTP 8080:443", None),
        ("Hex", "OTP 0x482913", None),
        ("Hex", "OTP 0XDEADBEEF", None),
        ("Hash", "OTP sha256 d41d8cd98f00b204e9800998ecf8427e", None),
        ("Hash", "OTP commit a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6", None),
        ("UUID", "OTP 550e8400-e29b-41d4-a716-446655440000", None),
        ("Link", "Verify https://example.com/482913", None),
        ("Link", "Verify www.example.com/482913", None),
        ("Link", "Verify http://example.com?otp=482913", None),
        ("Email", "OTP user@482913.com", None),
        ("Email", "OTP 482913@example.com", None),
        ("Path", "OTP /tmp/482913", None),
        ("Path", "OTP 482913/file", None),
        ("Query", "OTP key=482913", None),
        ("Ident", "OTP id_482913", None),
        ("Ident", "OTP 482913_id", None),
        ("Tag", "OTP #482913", None),
        // Phones.
        ("Phone", "OTP +123-456", None),
        ("Phone", "OTP +861380013", None),
        ("Phone", "OTP 123-456-7890", None),
        ("Phone", "OTP 400-820-8820", None),
        ("Phone", "Verify by calling +86 138 0013 8000", None),
        // Duration suffixes.
        ("TTL", "OTP 1200min", None),
        ("TTL", "OTP 3600 sec", None),
        ("TTL", "验证码 1200分钟", None),
        ("TTL", "验证码 3600秒", None),
        // Alphanumeric & generic `"code"` constraints.
        ("Size", "OTP payload 1234MB", None),
        ("Order", "OTP ref ab1234", None),
        ("Short", "OTP ref A123", None),
        ("OneDigit", "OTP ABCDE1", None),
        ("GenericAlpha", "Your code is A1B2C3", None),
        ("StrongAlpha", "OTP AB12CD", Some("AB12CD")),
        // Lowercase Google prefix is accepted and stripped cleanly.
        ("Google", "g-314159 is your verification code", Some("314159")),
        // Local non-OTP marker overridden by closer OTP cue.
        ("Order", "订单已发出，登录验证码 482913", Some("482913")),
        ("Order", "验证码通知，订单号 8839201", None),
    ];
    for &(summary, body, expected) in cases {
        assert_eq!(
            extract_otp_code(summary, body).as_deref(),
            expected,
            "case failed: ({summary:?}, {body:?})"
        );
    }

    // Direct neighbor check for space-separated phone middle segment (`0013`).
    let phone = "OTP 138 0013 8000";
    let lower = phone.to_ascii_lowercase();
    assert!(is_rejected_by_neighbors(phone, &lower, 8, 12, "0013", true));
}

#[test]
fn distance_cutoff_scoring_and_adversarial_no_whitespace_payloads() {
    // Reject tokens strictly farther than 140 bytes from any cue.
    let far = format!("OTP {} 778899", "filler ".repeat(30));
    assert_eq!(extract_otp_code("", &far), None);

    // Exact 140-byte gap is accepted; 141-byte gap is rejected.
    let exact_140 = format!("OTP{}778899", " ".repeat(137));
    assert_eq!(exact_140.find("778899").unwrap(), 140);
    assert_eq!(extract_otp_code("", &exact_140), Some("778899".to_string()));
    let gap_141 = format!("OTP{}778899", " ".repeat(138));
    assert_eq!(gap_141.find("778899").unwrap(), 141);
    assert_eq!(extract_otp_code("", &gap_141), None);

    // Summary priority & fallback.
    assert_eq!(
        extract_otp_code("OTP 112233", "Your OTP is 445566"),
        Some("112233".to_string())
    );
    assert_eq!(
        extract_otp_code("Security Alert", "Your OTP is 445566"),
        Some("445566".to_string())
    );
    // Summary has cue but only a year -> falls back to body.
    assert_eq!(
        extract_otp_code("Your OTP update for 2026", "Your OTP is 445566"),
        Some("445566".to_string())
    );
    // 6-digit numeric beats 4-digit, 5-digit, and alphanumeric at similar proximity.
    assert_eq!(
        extract_otp_code("Auth", "OTP 9042 backup 618429"),
        Some("618429".to_string())
    );
    assert_eq!(
        extract_otp_code("Auth", "OTP A1B2C3 backup 618429"),
        Some("618429".to_string())
    );

    // Adversarial oversized no-whitespace payload with embedded URL returns None without hanging.
    let huge_url = format!("https://example.com/{}/OTP482913", "a".repeat(20_000));
    assert_eq!(extract_otp_code("", &huge_url), None);
}

#[test]
fn wave42_fixes_generic_code_separators_phones_boundaries_colons_and_bidi_guards() {
    // Sync check: helper covers the exact canonical 17 Bidi/invisible code points.
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible(ch), "missing Bidi char {ch:?}");
        assert_eq!(extract_otp_code("", &format!("OTP ${ch}1999")), None);
        assert_eq!(extract_otp_code("", &format!("OTP 4829{ch}元")), None);
        assert_eq!(extract_otp_code("", &format!("OTP 4829{ch}%")), None);
    }

    // Bug 1: separators / Bidi chars before "code" still trigger EN_REJECT_CODE_PREFIXES.
    for rejected in [
        "promo-code 558899",
        "error-code 4829",
        "error: code 4829",
        "error:code 4829",
        "error_code 4829",
        "error：code 4829",
        "error\u{200B}code 4829",
        "promo\u{200B}-\u{FEFF}code 558899",
    ] {
        assert!(!has_valid_generic_code_cue(rejected), "cue leaked: {rejected:?}");
        assert_eq!(extract_otp_code("", rejected), None, "extracted: {rejected:?}");
    }
    assert_eq!(
        extract_otp_code("", "No error. Code 482913"),
        Some("482913".to_string())
    );

    // Bug 2: multi-group space-separated phone numbers reject trailing groups too.
    for phone in [
        "OTP 138 0013 8000",
        "OTP 123 456 7890",
        "OTP 1234 5678 90",
        "OTP 138\u{200B} 0013\u{00A0}8000",
    ] {
        assert_eq!(extract_otp_code("", phone), None, "phone leaked: {phone:?}");
    }
    let phone = "OTP 138 0013 8000";
    let phone_lower = phone.to_ascii_lowercase();
    assert!(is_rejected_by_neighbors(phone, &phone_lower, 13, 17, "8000", true));
    assert_eq!(
        extract_otp_code("", "OTP 482913. Call 138 0013 8000"),
        Some("482913".to_string())
    );
    assert_eq!(extract_otp_code("", "OTP 123 4567"), Some("4567".to_string()));

    // Bug 3: word boundaries for NON_OTP_ID_MARKERS and EN_STRONG_CUES in prefix_window.
    let boundary_cases: &[OtpCase] = &[
        ("", "OTP hotel room 4829", Some("4829")),
        ("", "OTP intel alert 482913", Some("482913")),
        ("", "OTP border check 482913", Some("482913")),
        ("", "OTP recall notice 482913", Some("482913")),
        ("", "OTP tel 482913", None),
        ("", "OTP order 123 spin 482913", None),
        ("", "OTP order 123 myotp 482913", None),
        ("", "OTP order 123 pin 482913", Some("482913")),
    ];
    for &(s, b, exp) in boundary_cases {
        assert_eq!(extract_otp_code(s, b).as_deref(), exp, "boundary: {b:?}");
    }
    // Truncated 28-byte prefix landing inside "hotel" (window starts at "tel ") must not spoof "tel".
    let trunc_hotel = "hotel ....................... 482913";
    let trunc_lower = trunc_hotel.to_ascii_lowercase();
    let tok_start = trunc_hotel.find("482913").unwrap();
    assert!(trunc_lower[tok_start - 28..tok_start].starts_with("tel "));
    assert!(!is_rejected_by_neighbors(
        trunc_hotel,
        &trunc_lower,
        tok_start,
        tok_start + 6,
        "482913",
        true
    ));

    // Bug 4: no-space CUE:<otp> accepted while URL/port/time/rejected-code colons stay blocked.
    let colon_cases: &[OtpCase] = &[
        ("", "OTP:482913", Some("482913")),
        ("", "code:482913", Some("482913")),
        ("", "PIN:8420", Some("8420")),
        ("", "2FA:482913", Some("482913")),
        ("", "MFA:B4X9T2", Some("B4X9T2")),
        ("", "passcode:123456", Some("123456")),
        ("", "verification code:482913", Some("482913")),
        ("", "OTP\u{200B}:\u{200B}482913", Some("482913")),
        ("", "OTP:1234-5678", Some("12345678")),
        ("", "验证码:482913", Some("482913")),
        ("", "OTP http:482913", None),
        ("", "OTP localhost:8080", None),
        ("", "OTP localhost:\u{200B}8080", None),
        ("", "OTP auth.otp:8080", None),
        ("", "OTP myotp:482913", None),
        ("", "OTP error-code:4829", None),
        ("", "OTP 12:3456", None),
        ("", "Verify at 14:3000", None),
    ];
    for &(s, b, exp) in colon_cases {
        assert_eq!(extract_otp_code(s, b).as_deref(), exp, "colon: {b:?}");
    }

    // Bug 5: Bidi/invisible separators between currency/discount/percent/prefix chars and digits.
    for msg in [
        "OTP $\u{200B}1999",
        "OTP ¥\u{FEFF}2990",
        "OTP €\u{200E}1234",
        "OTP 4829\u{200B}元",
        "OTP 4829\u{200D}USD",
        "OTP 4829\u{200C}折",
        "OTP 4829\u{2060}%",
        "OTP 4829.\u{200B}99",
        "OTP 0x\u{200B}482913",
        "OTP +\u{200B}861380013",
        "OTP #\u{200B}482913",
    ] {
        assert_eq!(extract_otp_code("", msg), None, "bidi guard leaked: {msg:?}");
    }
}
