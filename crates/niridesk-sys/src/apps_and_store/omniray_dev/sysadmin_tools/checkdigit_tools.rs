//! Pure-Rust offline check-digit tools: canonical Damm quasigroup validator/generator (`damm`),
//! ISBN-10 / ISBN-13 validator & bidirectional converter (`isbn`), and GS1 EAN-8 / UPC-A / EAN-13 /
//! GTIN-14 validator & check-digit calculator (`ean`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_damm` (`damm <digits>`): Canonical H. Michael Damm (2004) order-10 totally
//!     antisymmetric quasigroup check-digit validator and generator over `1..=64` ASCII digits
//!     (optional ASCII spaces/`-` stripped). Copy value is `VALID` or `INVALID`; subtitle reports
//!     status, digit count, `next` check digit (to append), and `expected` check digit (replacing
//!     the last digit) with zero raw digit-string echo.
//!   - `eval_isbn` (`isbn <isbn10|isbn13>`): ISBN-10 / ISBN-13 validator and bidirectional
//!     converter (978-prefix for `10 -> 13` and `13 -> 10`; `979`-prefix ISBN-13 validates without
//!     an ISBN-10 counterpart; non-`978`/`979` 13-digit codes are rejected). Accepts optional ASCII
//!     spaces/`-` and uppercase/lowercase `X` check digit for ISBN-10 only. Valid inputs copy the
//!     normalized counterpart (or normalized ISBN-13 for `979`); invalid inputs copy `INVALID` and
//!     report the expected check digit.
//!   - `eval_ean` (`ean <digits>`): GS1 EAN-8 / UPC-A (12) / EAN-13 / GTIN-14 validator and
//!     check-digit calculator over ASCII digits (optional ASCII spaces/`-` stripped) of length
//!     `7|8|11|12|13|14`. Complete codes (`8|12|13|14`) copy `VALID`/`INVALID` and report the
//!     expected check digit; unambiguous `n-1` prefixes (`7|11`) copy the computed check digit.
//!     Zero raw digit-string echo in every path.
//! - **Explicitly does NOT own**: ISO/IEC 7812 Luhn, SipHash, or packed BCD
//!   (`sip_bcd_luhn_tools.rs`), CRC checksums, network calls, subprocesses, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero `.chunks_exact()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Subtitles are strictly ASCII-safe with middle-dot `·` separators matching
//!     `sip_bcd_luhn_tools.rs` so both `UiLocale::ZhCn` and `UiLocale::EnUs` pass purity checks.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`damm`, `isbn`, `ean`) never hijack
//!     desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_CHECKDIGIT_INPUT_BYTES: usize = 128;
const MAX_DAMM_DIGITS: usize = 64;

// Canonical H. Michael Damm (2004) 10x10 totally antisymmetric quasigroup operation table.
// Zero diagonal (`table[i][i] == 0`) ensures appending the interim check digit yields `0`;
// the Latin-square and weak totally antisymmetric properties detect all single-digit errors
// and all adjacent transpositions.
pub(super) const DAMM_TABLE: [[u8; 10]; 10] = [
    [0, 3, 1, 7, 5, 9, 8, 6, 4, 2],
    [7, 0, 9, 2, 1, 5, 4, 8, 6, 3],
    [4, 2, 0, 6, 8, 7, 1, 3, 5, 9],
    [1, 7, 5, 0, 9, 8, 3, 4, 2, 6],
    [6, 1, 2, 3, 0, 4, 5, 9, 7, 8],
    [3, 6, 7, 4, 2, 0, 9, 5, 8, 1],
    [5, 8, 6, 9, 7, 2, 0, 1, 3, 4],
    [8, 9, 4, 5, 3, 6, 2, 0, 1, 7],
    [9, 4, 3, 8, 6, 1, 7, 2, 0, 5],
    [2, 5, 8, 1, 4, 3, 6, 7, 9, 0],
];

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn parse_ascii_digits(arg: &str, max_digits: usize) -> Option<Vec<u8>> {
    if arg.is_empty() || arg.len() > MAX_CHECKDIGIT_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    let mut digits = Vec::with_capacity(arg.len().min(max_digits));
    for b in arg.bytes() {
        match b {
            b' ' | b'-' => continue,
            b'0'..=b'9' => {
                if digits.len() >= max_digits {
                    return None;
                }
                digits.push(b - b'0');
            }
            _ => return None,
        }
    }
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

/// Compute the Damm quasigroup check digit (final interim state) for `digits` in `0..=9`.
pub(super) fn damm_check_digit(digits: &[u8]) -> u8 {
    let mut interim: u8 = 0;
    for &d in digits {
        if d > 9 {
            return 0;
        }
        interim = DAMM_TABLE[usize::from(interim)][usize::from(d)];
    }
    interim
}

/// Validate a non-empty digit slice (`0..=9`) with the canonical Damm algorithm.
pub(super) fn damm_is_valid(digits: &[u8]) -> bool {
    !digits.is_empty() && damm_check_digit(digits) == 0
}

/// Evaluate `damm <digits>` returning `VALID`/`INVALID`, length, `next`, and `expected` digits.
pub(in crate::apps_and_store::omniray_dev) fn eval_damm(arg: &str) -> Option<OmniEvalResult> {
    let digits = parse_ascii_digits(arg, MAX_DAMM_DIGITS)?;
    let valid = damm_is_valid(&digits);
    let status = if valid { "VALID" } else { "INVALID" };
    let len = digits.len();
    let next = damm_check_digit(&digits);
    let expected = damm_check_digit(&digits[..len - 1]);

    Some(OmniEvalResult {
        primary_output: status.to_string(),
        subtitle: format!("Damm · {status} · {len} digits · next {next} · expected {expected}"),
        color: None,
    })
}

/// Compute the GS1 mod-10 check digit for a GTIN/EAN/UPC/ISBN-13 payload (`0..=9`).
/// Weighting runs right-to-left starting at `3, 1, 3, 1, ...`, which is uniform across
/// EAN-8, UPC-A (GTIN-12), EAN-13, and GTIN-14.
pub(super) fn gs1_check_digit(payload: &[u8]) -> u8 {
    let mut sum: u32 = 0;
    for (idx_from_right, &d) in payload.iter().rev().enumerate() {
        let weight: u32 = if idx_from_right % 2 == 0 { 3 } else { 1 };
        sum += u32::from(d) * weight;
    }
    ((10 - (sum % 10)) % 10) as u8
}

/// Compute the ISBN-10 mod-11 check value (`0..=10`, where `10` represents `'X'`)
/// for a 9-digit ISBN-10 body.
pub(super) fn isbn10_check_value(body9: &[u8; 9]) -> u8 {
    let mut sum: u32 = 0;
    for (i, &d) in body9.iter().enumerate() {
        sum += u32::from(d) * (10 - i as u32);
    }
    ((11 - (sum % 11)) % 11) as u8
}

fn isbn10_check_char(value: u8) -> char {
    if value == 10 {
        'X'
    } else {
        char::from(b'0' + value)
    }
}

fn format_digits(digits: &[u8]) -> String {
    let mut out = String::with_capacity(digits.len());
    for &d in digits {
        out.push(char::from(b'0' + d));
    }
    out
}

/// Convert a 9-digit ISBN-10 body to a normalized 13-digit `978`-prefixed ISBN-13 string.
pub(super) fn isbn10_body_to_isbn13(body9: &[u8; 9]) -> String {
    let mut payload = [0u8; 12];
    payload[0] = 9;
    payload[1] = 7;
    payload[2] = 8;
    payload[3..12].copy_from_slice(body9);
    let check = gs1_check_digit(&payload);
    let mut out = String::with_capacity(13);
    for d in payload {
        out.push(char::from(b'0' + d));
    }
    out.push(char::from(b'0' + check));
    out
}

/// Convert a 9-digit body (digits `3..12` of a `978`-prefixed ISBN-13) to normalized ISBN-10.
pub(super) fn isbn13_body_to_isbn10(body9: &[u8; 9]) -> String {
    let check = isbn10_check_value(body9);
    let mut out = String::with_capacity(10);
    for &d in body9 {
        out.push(char::from(b'0' + d));
    }
    out.push(isbn10_check_char(check));
    out
}

fn eval_isbn10(values: &[u8]) -> Option<OmniEvalResult> {
    if values.len() != 10 {
        return None;
    }
    let mut body = [0u8; 9];
    for (dst, &v) in body.iter_mut().zip(values.iter().take(9)) {
        if v > 9 {
            return None;
        }
        *dst = v;
    }
    let given = values[9];
    if given > 10 {
        return None;
    }
    let expected = isbn10_check_value(&body);
    let expected_ch = isbn10_check_char(expected);
    if given == expected {
        let isbn13 = isbn10_body_to_isbn13(&body);
        Some(OmniEvalResult {
            primary_output: isbn13.clone(),
            subtitle: format!("ISBN-10 · VALID · ISBN-13 {isbn13} · check {expected_ch}"),
            color: None,
        })
    } else {
        Some(OmniEvalResult {
            primary_output: "INVALID".to_string(),
            subtitle: format!("ISBN-10 · INVALID · expected {expected_ch}"),
            color: None,
        })
    }
}

fn eval_isbn13(values: &[u8]) -> Option<OmniEvalResult> {
    if values.len() != 13 || values.iter().any(|&v| v > 9) {
        return None;
    }
    let prefix = &values[..3];
    let is_978 = prefix == [9, 7, 8];
    let is_979 = prefix == [9, 7, 9];
    if !is_978 && !is_979 {
        return None;
    }

    let expected = gs1_check_digit(&values[..12]);
    let given = values[12];
    if given != expected {
        return Some(OmniEvalResult {
            primary_output: "INVALID".to_string(),
            subtitle: format!("ISBN-13 · INVALID · expected {expected}"),
            color: None,
        });
    }

    if is_978 {
        let mut body = [0u8; 9];
        body.copy_from_slice(&values[3..12]);
        let isbn10 = isbn13_body_to_isbn10(&body);
        Some(OmniEvalResult {
            primary_output: isbn10.clone(),
            subtitle: format!("ISBN-13 · VALID · ISBN-10 {isbn10} · check {expected}"),
            color: None,
        })
    } else {
        let normalized = format_digits(values);
        Some(OmniEvalResult {
            primary_output: normalized,
            subtitle: format!("ISBN-13 · VALID · no ISBN-10 · check {expected}"),
            color: None,
        })
    }
}

/// Evaluate `isbn <isbn10|isbn13>` validating checksum and converting between ISBN-10 and ISBN-13.
pub(in crate::apps_and_store::omniray_dev) fn eval_isbn(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_CHECKDIGIT_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }

    let mut values = Vec::with_capacity(13);
    for b in arg.bytes() {
        match b {
            b' ' | b'-' => continue,
            b'0'..=b'9' => {
                if values.len() >= 13 {
                    return None;
                }
                values.push(b - b'0');
            }
            b'X' | b'x' => {
                if values.len() != 9 {
                    return None;
                }
                values.push(10);
            }
            _ => return None,
        }
    }

    match values.len() {
        10 => eval_isbn10(&values),
        13 => eval_isbn13(&values),
        _ => None,
    }
}

/// Evaluate `ean <digits>` for GS1 EAN-8 (`7|8`), UPC-A (`11|12`), EAN-13 (`13`), and GTIN-14
/// (`14`) with zero raw digit-string echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_ean(arg: &str) -> Option<OmniEvalResult> {
    let digits = parse_ascii_digits(arg, 14)?;
    let len = digits.len();

    let (kind, is_prefix) = match len {
        7 => ("EAN-8", true),
        8 => ("EAN-8", false),
        11 => ("UPC-A", true),
        12 => ("UPC-A", false),
        13 => ("EAN-13", false),
        14 => ("GTIN-14", false),
        _ => return None,
    };

    if is_prefix {
        let check = gs1_check_digit(&digits);
        Some(OmniEvalResult {
            primary_output: format!("{check}"),
            subtitle: format!("{kind} prefix · {len} digits · check {check}"),
            color: None,
        })
    } else {
        let expected = gs1_check_digit(&digits[..len - 1]);
        let status = if digits[len - 1] == expected {
            "VALID"
        } else {
            "INVALID"
        };
        Some(OmniEvalResult {
            primary_output: status.to_string(),
            subtitle: format!("{kind} · {status} · {len} digits · expected {expected}"),
            color: None,
        })
    }
}
