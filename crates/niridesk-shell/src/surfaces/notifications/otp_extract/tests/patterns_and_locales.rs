//! Locale, cue-table, tokenization, and false-positive trap tests for `otp_extract`.
//!
//! Covers Unicode whitespace/control delimiters, non-ASCII digit rejection, bilingual cue word
//! boundaries, generic `"code"` qualifier prefix rejections, token normalization shapes, and
//! false-positive traps (years, prices, phones, URLs, hashes, durations).

use super::super::cues::{
    EN_STRONG_CUES, ZH_STRONG_CUES, collect_cue_positions, has_any_strong_cue,
    has_valid_generic_code_cue,
};
use super::super::extract_otp_code;
use super::super::filters::is_rejected_by_neighbors;
use super::super::tokenize::{normalize_token, tokenize_candidates};
use super::{CONTROL_CHARS, OtpCase, UNICODE_WHITESPACE_SAMPLES};

type TokenSpan<'a> = (usize, usize, &'a str);
type NormalizedToken = (String, bool);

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
