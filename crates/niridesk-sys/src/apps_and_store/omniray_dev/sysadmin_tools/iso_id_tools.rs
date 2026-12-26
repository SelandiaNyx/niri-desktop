//! Pure-Rust offline ISO identifier & check-digit tools: canonical Verhoeff dihedral group D5
//! validator/generator (`verhoeff`), ISO 13616 / MOD-97-10 IBAN validator (`iban`), and ISO 3779
//! 17-character VIN check-digit validator (`vin`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_verhoeff` (`verhoeff <digits>`): Canonical J. Verhoeff (1969) dihedral group D5
//!     check-digit validator and generator over `1..=64` ASCII digits (optional ASCII `' '`/`'-'`
//!     stripped). Copy value is `VALID` or `INVALID`; subtitle reports status, digit count, `next`
//!     check digit (to append), and `expected` check digit (replacing the last digit) with zero
//!     raw digit-string echo.
//!   - `eval_iban` (`iban <iban>`): ISO 13616 / MOD-97-10 IBAN validator (optional ASCII `' '`/`'-'`
//!     stripped, length `15..=34`, `[A-Z][A-Z][0-9][0-9][A-Z0-9]+`, verified country length table
//!     for EU/EEA/UK/CH/NO/major registries, exact streaming `mod97 == 1` check). Copy value is
//!     `VALID` or `INVALID`; subtitle reports only country code, actual length (and expected length
//!     when known), status, and `mod97` remainder with zero raw account echo.
//!   - `eval_vin` (`vin <17chars>`): ISO 3779 17-character VIN check-digit validator (optional ASCII
//!     `' '`/`'-'` stripped, rejects `I`/`O`/`Q`, exact transliteration and positional weights
//!     `[8,7,6,5,4,3,2,10,0,9,8,7,6,5,4,3,2]` mod 11 with `'X'` for `10`). Copy value is `VALID` or
//!     `INVALID`; subtitle reports status, `17 chars`, actual position-9 check char, and expected
//!     check char with zero raw VIN echo.
//! - **Explicitly does NOT own**: Damm/ISBN/EAN (`checkdigit_tools.rs`), Luhn/SipHash/BCD
//!   (`sip_bcd_luhn_tools.rs`), network calls, subprocesses, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero `.chunks_exact()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Subtitles are strictly ASCII-safe with middle-dot `·` separators matching
//!     `checkdigit_tools.rs` so both `UiLocale::ZhCn` and `UiLocale::EnUs` pass purity checks.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`verhoeff`, `iban`, `vin`) never
//!     hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_ISO_ID_INPUT_BYTES: usize = 128;
const MAX_VERHOEFF_DIGITS: usize = 64;
const MIN_IBAN_LEN: usize = 15;
const MAX_IBAN_LEN: usize = 34;
const VIN_LEN: usize = 17;

// Canonical Verhoeff (1969) dihedral group D5 multiplication (Cayley) table.
// Non-abelian order-10 group: indices 0..=4 are rotations, 5..=9 are reflections.
pub(super) const VERHOEFF_D: [[u8; 10]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 2, 3, 4, 0, 6, 7, 8, 9, 5],
    [2, 3, 4, 0, 1, 7, 8, 9, 5, 6],
    [3, 4, 0, 1, 2, 8, 9, 5, 6, 7],
    [4, 0, 1, 2, 3, 9, 5, 6, 7, 8],
    [5, 9, 8, 7, 6, 0, 4, 3, 2, 1],
    [6, 5, 9, 8, 7, 1, 0, 4, 3, 2],
    [7, 6, 5, 9, 8, 2, 1, 0, 4, 3],
    [8, 7, 6, 5, 9, 3, 2, 1, 0, 4],
    [9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
];

// Positional permutation table: row `i` is `p^i` with `p = VERHOEFF_P[1]`.
// Paired with D5, this detects all single-digit substitutions and all adjacent transpositions.
pub(super) const VERHOEFF_P: [[u8; 10]; 8] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 5, 7, 6, 2, 8, 3, 0, 9, 4],
    [5, 8, 0, 3, 7, 9, 6, 1, 4, 2],
    [8, 9, 1, 6, 0, 4, 3, 5, 2, 7],
    [9, 4, 5, 3, 1, 2, 6, 8, 7, 0],
    [4, 2, 8, 6, 5, 7, 3, 9, 0, 1],
    [2, 7, 9, 3, 8, 0, 6, 4, 1, 5],
    [7, 0, 4, 6, 9, 1, 3, 2, 5, 8],
];

// Multiplicative inverse table in D5: `VERHOEFF_D[i][VERHOEFF_INV[i]] == 0`.
pub(super) const VERHOEFF_INV: [u8; 10] = [0, 4, 3, 2, 1, 5, 6, 7, 8, 9];

// Verified SWIFT ISO 13616 IBAN total lengths (sorted by ISO 3166-1 alpha-2 code).
const IBAN_COUNTRY_LENGTHS: &[(&[u8; 2], usize)] = &[
    (b"AE", 23),
    (b"AT", 20),
    (b"BE", 16),
    (b"BG", 22),
    (b"BR", 29),
    (b"CH", 21),
    (b"CY", 28),
    (b"CZ", 24),
    (b"DE", 22),
    (b"DK", 18),
    (b"EE", 20),
    (b"ES", 24),
    (b"FI", 18),
    (b"FR", 27),
    (b"GB", 22),
    (b"GR", 27),
    (b"HR", 21),
    (b"HU", 28),
    (b"IE", 22),
    (b"IL", 23),
    (b"IS", 26),
    (b"IT", 27),
    (b"LI", 21),
    (b"LT", 20),
    (b"LU", 20),
    (b"LV", 21),
    (b"MT", 31),
    (b"NL", 18),
    (b"NO", 15),
    (b"PL", 28),
    (b"PT", 25),
    (b"RO", 24),
    (b"SA", 24),
    (b"SE", 24),
    (b"SI", 19),
    (b"SK", 24),
    (b"TR", 26),
    (b"UA", 29),
];

// ISO 3779 / 49 CFR 565 positional weights for the 17-character VIN (position 9 has weight 0).
const VIN_WEIGHTS: [u32; VIN_LEN] = [8, 7, 6, 5, 4, 3, 2, 10, 0, 9, 8, 7, 6, 5, 4, 3, 2];

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn reject_bad_envelope(arg: &str) -> bool {
    arg.is_empty() || arg.len() > MAX_ISO_ID_INPUT_BYTES || has_control_or_bidi(arg)
}

fn parse_ascii_digits(arg: &str, max_digits: usize) -> Option<Vec<u8>> {
    if reject_bad_envelope(arg) {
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

/// Compute the Verhoeff check digit to append to `digits` (`0..=9`).
pub(super) fn verhoeff_check_digit(digits: &[u8]) -> u8 {
    let mut c: u8 = 0;
    for (idx, &d) in digits.iter().rev().enumerate() {
        if d > 9 {
            return 0;
        }
        let p = VERHOEFF_P[(idx + 1) % 8][usize::from(d)];
        c = VERHOEFF_D[usize::from(c)][usize::from(p)];
    }
    VERHOEFF_INV[usize::from(c)]
}

/// Validate a non-empty digit slice (`0..=9`) with the canonical Verhoeff algorithm.
pub(super) fn verhoeff_is_valid(digits: &[u8]) -> bool {
    if digits.is_empty() {
        return false;
    }
    let mut c: u8 = 0;
    for (idx, &d) in digits.iter().rev().enumerate() {
        if d > 9 {
            return false;
        }
        let p = VERHOEFF_P[idx % 8][usize::from(d)];
        c = VERHOEFF_D[usize::from(c)][usize::from(p)];
    }
    c == 0
}

/// Evaluate `verhoeff <digits>` returning `VALID`/`INVALID`, length, `next`, and `expected`
/// digits with zero raw digit-string echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_verhoeff(arg: &str) -> Option<OmniEvalResult> {
    let digits = parse_ascii_digits(arg, MAX_VERHOEFF_DIGITS)?;
    let valid = verhoeff_is_valid(&digits);
    let status = if valid { "VALID" } else { "INVALID" };
    let len = digits.len();
    let next = verhoeff_check_digit(&digits);
    let expected = verhoeff_check_digit(&digits[..len - 1]);

    Some(OmniEvalResult {
        primary_output: status.to_string(),
        subtitle: format!("Verhoeff · {status} · {len} digits · next {next} · expected {expected}"),
        color: None,
    })
}

/// Look up the registered ISO 13616 total length for a 2-letter uppercase country code.
pub(super) fn iban_country_length(country: &[u8; 2]) -> Option<usize> {
    IBAN_COUNTRY_LENGTHS
        .binary_search_by_key(&country, |(code, _)| *code)
        .ok()
        .map(|idx| IBAN_COUNTRY_LENGTHS[idx].1)
}

/// Compute the ISO 7064 MOD-97-10 remainder for a compacted, uppercase, validated IBAN buffer.
/// Processes `[4..]` followed by `[0..4]` in streaming fashion so even 34-char IBANs never overflow.
pub(super) fn iban_mod97(iban: &[u8]) -> Option<u32> {
    if iban.len() < MIN_IBAN_LEN || iban.len() > MAX_IBAN_LEN {
        return None;
    }
    let mut rem: u32 = 0;
    for &b in iban[4..].iter().chain(iban[..4].iter()) {
        match b {
            b'0'..=b'9' => {
                rem = (rem * 10 + u32::from(b - b'0')) % 97;
            }
            b'A'..=b'Z' => {
                // Letters A..=Z expand to two decimal digits 10..=35.
                let val = u32::from(b - b'A' + 10);
                rem = (rem * 100 + val) % 97;
            }
            _ => return None,
        }
    }
    Some(rem)
}

/// Evaluate `iban <iban>` validating ISO 13616 structure, country length (when known), and
/// MOD-97-10 remainder with zero raw account echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_iban(arg: &str) -> Option<OmniEvalResult> {
    if reject_bad_envelope(arg) {
        return None;
    }

    let mut compact = Vec::with_capacity(arg.len().min(MAX_IBAN_LEN));
    for b in arg.bytes() {
        match b {
            b' ' | b'-' => continue,
            b'0'..=b'9' | b'A'..=b'Z' => {
                if compact.len() >= MAX_IBAN_LEN {
                    return None;
                }
                compact.push(b);
            }
            b'a'..=b'z' => {
                if compact.len() >= MAX_IBAN_LEN {
                    return None;
                }
                compact.push(b.to_ascii_uppercase());
            }
            _ => return None,
        }
    }

    let len = compact.len();
    if len < MIN_IBAN_LEN {
        return None;
    }

    // ISO 13616 requires 2 ASCII letters (country code) followed by 2 ASCII digits (check digits).
    if !compact[0].is_ascii_uppercase()
        || !compact[1].is_ascii_uppercase()
        || !compact[2].is_ascii_digit()
        || !compact[3].is_ascii_digit()
    {
        return None;
    }

    let country = [compact[0], compact[1]];
    let country_str = std::str::from_utf8(&country).ok()?;
    let expected_len = iban_country_length(&country);
    let mod97 = iban_mod97(&compact)?;
    let len_ok = expected_len.is_none_or(|want| len == want);
    let status = if len_ok && mod97 == 1 {
        "VALID"
    } else {
        "INVALID"
    };

    let subtitle = match expected_len {
        Some(want) => {
            format!("IBAN · {country_str} · {status} · {len}/{want} chars · mod97 {mod97}")
        }
        None => format!("IBAN · {country_str} · {status} · {len} chars · mod97 {mod97}"),
    };

    Some(OmniEvalResult {
        primary_output: status.to_string(),
        subtitle,
        color: None,
    })
}

/// ISO 3779 transliteration value for an uppercase VIN character (rejects `I`, `O`, `Q`).
pub(super) fn vin_transliterate(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some(u32::from(b - b'0')),
        b'A' | b'J' => Some(1),
        b'B' | b'K' | b'S' => Some(2),
        b'C' | b'L' | b'T' => Some(3),
        b'D' | b'M' | b'U' => Some(4),
        b'E' | b'N' | b'V' => Some(5),
        b'F' | b'W' => Some(6),
        b'G' | b'P' | b'X' => Some(7),
        b'H' | b'Y' => Some(8),
        b'R' | b'Z' => Some(9),
        // `I`, `O`, and `Q` are explicitly forbidden by ISO 3779 to avoid confusion with 1/0.
        _ => None,
    }
}

/// Compute the expected ISO 3779 position-9 check character (`'0'..='9'` or `'X'`) for a
/// 17-byte uppercase VIN.
pub(super) fn vin_check_char(vin: &[u8; VIN_LEN]) -> Option<char> {
    let mut sum: u32 = 0;
    for (&b, &weight) in vin.iter().zip(VIN_WEIGHTS.iter()) {
        sum += vin_transliterate(b)? * weight;
    }
    let rem = (sum % 11) as u8;
    Some(if rem == 10 {
        'X'
    } else {
        char::from(b'0' + rem)
    })
}

/// Evaluate `vin <17chars>` validating ISO 3779 character rules and position-9 check digit with
/// zero raw VIN echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_vin(arg: &str) -> Option<OmniEvalResult> {
    if reject_bad_envelope(arg) {
        return None;
    }

    let mut vin = [0u8; VIN_LEN];
    let mut count: usize = 0;
    for b in arg.bytes() {
        match b {
            b' ' | b'-' => continue,
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => {
                let upper = b.to_ascii_uppercase();
                vin_transliterate(upper)?;
                if count >= VIN_LEN {
                    return None;
                }
                vin[count] = upper;
                count += 1;
            }
            _ => return None,
        }
    }

    if count != VIN_LEN {
        return None;
    }

    let expected = vin_check_char(&vin)?;
    let actual = char::from(vin[8]);
    let status = if actual == expected {
        "VALID"
    } else {
        "INVALID"
    };

    Some(OmniEvalResult {
        primary_output: status.to_string(),
        subtitle: format!("VIN · {status} · 17 chars · check {actual} · expected {expected}"),
        color: None,
    })
}
