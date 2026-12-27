//! Window-bound, UTF-8 boundary, Bidi/invisible spoofing, and adversarial-input tests for `otp_extract`.
//!
//! Covers bounded head/tail scanning, exact 2048-byte cutoff and straddling tokens, multibyte
//! char-boundary helpers, all 17 canonical Bidi/invisible format code points, 140-byte cue-distance
//! scoring cutoffs, oversized no-whitespace payloads, and Wave 42 security regressions.

use super::super::cues::{has_valid_generic_code_cue, is_bidi_or_invisible};
use super::super::filters::is_rejected_by_neighbors;
use super::super::scoring::{MAX_OTP_SCAN_BYTES, OTP_HEAD_WINDOW_BYTES, OTP_TAIL_WINDOW_BYTES};
use super::super::{ceil_char_boundary, extract_otp_code, floor_char_boundary};
use super::{ALL_17_BIDI_CHARS, OtpCase};

type BoundaryCase = (&'static str, usize, usize, usize);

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
