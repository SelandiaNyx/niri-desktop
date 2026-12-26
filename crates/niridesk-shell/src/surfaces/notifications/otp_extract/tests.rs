//! Focused unit tests for `otp_extract` submodules (window bounds, UTF-8 boundaries,
//! distance cutoff, word-boundary cue matching, and edge-case false-positive guards).
//!
//! Complements the broader bilingual integration tests in `notifications::tests`.

use super::scoring::{MAX_OTP_SCAN_BYTES, OTP_HEAD_WINDOW_BYTES, OTP_TAIL_WINDOW_BYTES};
use super::{ceil_char_boundary, extract_otp_code, floor_char_boundary};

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
fn bounded_scan_handles_multibyte_boundaries_without_panicking() {
    // '中' is 3 bytes in UTF-8; pick paddings so cut offsets land inside multi-byte chars.
    let s = "中".repeat(900);
    let floor = floor_char_boundary(&s, OTP_HEAD_WINDOW_BYTES + 1);
    let ceil = ceil_char_boundary(&s, OTP_HEAD_WINDOW_BYTES + 1);
    assert!(s.is_char_boundary(floor));
    assert!(s.is_char_boundary(ceil));
    assert!(floor <= OTP_HEAD_WINDOW_BYTES + 1 && ceil > OTP_HEAD_WINDOW_BYTES);
    assert!(ceil - floor == 3);

    let payload = format!("a{}{}", "中".repeat(800), " 验证码 654321");
    assert!(payload.len() > MAX_OTP_SCAN_BYTES);
    assert_eq!(extract_otp_code("", &payload), Some("654321".to_string()));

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
fn rejects_tokens_too_far_from_cue_and_substring_cues() {
    let far = format!("OTP {} 778899", "filler ".repeat(30));
    assert_eq!(extract_otp_code("", &far), None);

    // Substrings must not satisfy English word boundaries.
    assert_eq!(extract_otp_code("", "myotp value 482913"), None);
    assert_eq!(extract_otp_code("", "opcode returned 482913"), None);
    assert_eq!(extract_otp_code("", "spin dial 482913"), None);
}

#[test]
fn rejects_edge_case_neighbors_and_lowercase_or_unit_alphanumerics() {
    assert_eq!(extract_otp_code("Alert", "OTP price 19.9999"), None);
    assert_eq!(extract_otp_code("Schedule", "Verify at 14:3000"), None);
    assert_eq!(extract_otp_code("Sale", "OTP discount 8888折"), None);
    assert_eq!(extract_otp_code("Link", "Verify www.example.com/482913"), None);
    assert_eq!(extract_otp_code("Size", "OTP payload 1234MB"), None);
    assert_eq!(extract_otp_code("Order", "OTP ref ab1234"), None);
    assert_eq!(extract_otp_code("Short", "OTP ref A123"), None);
    assert_eq!(extract_otp_code("Phone", "OTP +123-456"), None);
    assert_eq!(extract_otp_code("Phone", "OTP 123-456-7890"), None);
    // Lowercase Google prefix is still accepted and stripped cleanly.
    assert_eq!(
        extract_otp_code("Google", "g-314159 is your verification code"),
        Some("314159".to_string())
    );
}

#[test]
fn summary_takes_priority_and_falls_back_to_body_and_prefers_six_digit_code() {
    assert_eq!(
        extract_otp_code("OTP 112233", "Your OTP is 445566"),
        Some("112233".to_string())
    );
    assert_eq!(
        extract_otp_code("Security Alert", "Your OTP is 445566"),
        Some("445566".to_string())
    );
    // 6-digit numeric beats 4-digit numeric at similar cue proximity.
    assert_eq!(
        extract_otp_code("Auth", "OTP 9042 backup 618429"),
        Some("618429".to_string())
    );
}
