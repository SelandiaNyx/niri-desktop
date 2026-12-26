//! Pure-Rust offline text metrics, ROT13 cipher, and bidirectional duration converter for Omni-Ray
//! (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_wc` (`wc <text>`): Reports UTF-8 byte length, Unicode scalar `chars().count()`,
//!     whitespace-separated word count, ASCII vs non-ASCII scalar counts, and UTF-16 code unit
//!     count (`encode_utf16().count()`).
//!   - `eval_rot13` (`rot13 <text>`): Classic ASCII ROT13 cipher (`A-Z` / `a-z` shifted by 13;
//!     preserves non-ASCII Unicode, digits, punctuation, and spaces). Strips control characters
//!     (C0/DEL/C1) and the canonical 17 Unicode Bidi/BOM/ZWSP characters before rotating.
//!   - `eval_dur` (`dur <seconds|human>`): Bidirectional duration converter using checked `u128`
//!     millisecond math (`w`=604800s, `d`=86400s, `h`=3600s, `m`=60s, `s`=1s, `ms`=1ms):
//!     plain non-negative integer seconds convert to compact human form (`3661` -> `1h 1m 1s`),
//!     and human expressions convert to exact total seconds (`1d 2h 30m` -> `95400s`,
//!     `1500ms` -> `1.5s`), with full `s` / `ms` / `min` / `hr` breakdown in `subtitle`.
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR (`core_tools.rs`), slug/glob/IEEE-754
//!   (`dev_formats.rs`), network calls, subprocess spawns, or GTK4 launcher UI (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`, `dur` trimmed `<= 128` bytes); callers
//!     enforce `<cmd> <non-empty arg>` so bare words (`wc`, `rot13`, `dur`) never hijack desktop
//!     app search.
//!   - `dur` rejects negatives, unknown/duplicate units, trailing numbers without units, and
//!     checked `u128` multiplication/addition overflow.

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_DUR_INPUT_BYTES: usize = 128;

const MS_PER_MS: u128 = 1;
const MS_PER_SEC: u128 = 1_000;
const MS_PER_MIN: u128 = 60 * MS_PER_SEC;
const MS_PER_HOUR: u128 = 60 * MS_PER_MIN;
const MS_PER_DAY: u128 = 24 * MS_PER_HOUR;
const MS_PER_WEEK: u128 = 7 * MS_PER_DAY;

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters stripped from untrusted text.
fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Evaluate `wc <text>` returning char/byte/word counts plus ASCII, non-ASCII, and UTF-16 counts.
pub(in crate::apps_and_store::omniray_dev) fn eval_wc(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.trim().is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }

    let bytes = arg.len();
    let mut chars = 0usize;
    let mut ascii = 0usize;
    for ch in arg.chars() {
        chars += 1;
        if ch.is_ascii() {
            ascii += 1;
        }
    }
    let non_ascii = chars.saturating_sub(ascii);
    let words = arg.split_whitespace().count();
    let utf16 = arg.encode_utf16().count();

    Some(OmniEvalResult {
        primary_output: format!("{chars} chars · {bytes} B · {words} words"),
        subtitle: format!("ASCII {ascii} · non-ASCII {non_ascii} · UTF-16 {utf16}"),
        color: None,
    })
}

fn rot13_char(ch: char) -> char {
    if !ch.is_ascii_alphabetic() {
        return ch;
    }
    let Ok(b) = u8::try_from(u32::from(ch)) else {
        return ch;
    };
    let base = if b.is_ascii_uppercase() { b'A' } else { b'a' };
    char::from(base + (b - base + 13) % 26)
}

/// Evaluate `rot13 <text>` after stripping control and canonical 17 Bidi/BOM/ZWSP characters.
pub(in crate::apps_and_store::omniray_dev) fn eval_rot13(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }

    let mut out = String::with_capacity(arg.len());
    for ch in arg.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            continue;
        }
        out.push(rot13_char(ch));
    }

    if out.is_empty() || out.trim().is_empty() {
        return None;
    }

    let chars = out.chars().count();
    let bytes = out.len();
    Some(OmniEvalResult {
        primary_output: out,
        subtitle: format!("ROT13 · {chars} chars · {bytes} B"),
        color: None,
    })
}

fn parse_human_duration_ms(input: &str) -> Option<u128> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut total_ms = 0_u128;
    let mut seen_units = 0_u8;
    let mut parsed_any = false;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        // Safe UTF-8 boundary: `is_ascii_digit` / `is_ascii_whitespace` only advance across ASCII bytes.
        let value = input[num_start..i].parse::<u128>().ok()?;

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        if i == unit_start {
            return None;
        }
        let unit = &input[unit_start..i];
        let (bit, unit_ms) = match unit.to_ascii_lowercase().as_str() {
            "w" => (1_u8 << 0, MS_PER_WEEK),
            "d" => (1_u8 << 1, MS_PER_DAY),
            "h" => (1_u8 << 2, MS_PER_HOUR),
            "m" => (1_u8 << 3, MS_PER_MIN),
            "s" => (1_u8 << 4, MS_PER_SEC),
            "ms" => (1_u8 << 5, MS_PER_MS),
            _ => return None,
        };

        if (seen_units & bit) != 0 {
            return None;
        }
        seen_units |= bit;

        let part_ms = value.checked_mul(unit_ms)?;
        total_ms = total_ms.checked_add(part_ms)?;
        parsed_any = true;
    }

    parsed_any.then_some(total_ms)
}

fn format_human_duration(total_ms: u128) -> String {
    if total_ms == 0 {
        return "0s".to_string();
    }

    let mut rem = total_ms;
    let mut parts = Vec::with_capacity(6);
    for (label, unit_ms) in [
        ("w", MS_PER_WEEK),
        ("d", MS_PER_DAY),
        ("h", MS_PER_HOUR),
        ("m", MS_PER_MIN),
        ("s", MS_PER_SEC),
        ("ms", MS_PER_MS),
    ] {
        let count = rem / unit_ms;
        if count > 0 {
            parts.push(format!("{count}{label}"));
            rem %= unit_ms;
        }
    }
    parts.join(" ")
}

fn format_seconds_exact(total_ms: u128) -> String {
    let whole = total_ms / MS_PER_SEC;
    let frac = total_ms % MS_PER_SEC;
    if frac == 0 {
        return format!("{whole}s");
    }
    let mut frac_str = format!("{frac:03}");
    while frac_str.ends_with('0') {
        frac_str.pop();
    }
    format!("{whole}.{frac_str}s")
}

/// Format `num / den` with up to `decimals` fractional digits (half-up rounding), trimming
/// trailing zeros, using overflow-safe integer arithmetic (`den <= MS_PER_HOUR`).
fn format_div_trimmed(num: u128, den: u128, decimals: usize) -> String {
    let mut whole = num / den;
    let mut rem = num % den;
    if rem == 0 || decimals == 0 {
        return whole.to_string();
    }

    let mut digits = Vec::with_capacity(decimals);
    for _ in 0..decimals {
        let scaled = rem.saturating_mul(10);
        let q = u8::try_from(scaled / den).unwrap_or(0);
        digits.push(q);
        rem = scaled % den;
    }

    if rem.saturating_mul(2) >= den {
        let mut carry = 1_u8;
        for d in digits.iter_mut().rev() {
            let sum = *d + carry;
            if sum >= 10 {
                *d = sum - 10;
                carry = 1;
            } else {
                *d = sum;
                carry = 0;
                break;
            }
        }
        if carry > 0 {
            whole = whole.saturating_add(1);
        }
    }

    while digits.last() == Some(&0) {
        digits.pop();
    }
    if digits.is_empty() {
        return whole.to_string();
    }

    let mut out = format!("{whole}.");
    for d in digits {
        out.push(char::from(b'0' + d));
    }
    out
}

/// Evaluate `dur <seconds|human>` bidirectionally using checked `u128` millisecond arithmetic.
pub(in crate::apps_and_store::omniray_dev) fn eval_dur(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DUR_INPUT_BYTES {
        return None;
    }

    let is_plain_seconds = trimmed.bytes().all(|b| b.is_ascii_digit());
    let total_ms = if is_plain_seconds {
        let secs = trimmed.parse::<u128>().ok()?;
        secs.checked_mul(MS_PER_SEC)?
    } else {
        parse_human_duration_ms(trimmed)?
    };

    let secs_str = format_seconds_exact(total_ms);
    let primary_output = if is_plain_seconds {
        format_human_duration(total_ms)
    } else {
        secs_str.clone()
    };

    let sub_hour_decimals = if total_ms < MS_PER_HOUR { 4 } else { 2 };
    let min_str = format_div_trimmed(total_ms, MS_PER_MIN, sub_hour_decimals);
    let hr_str = format_div_trimmed(total_ms, MS_PER_HOUR, sub_hour_decimals);

    Some(OmniEvalResult {
        primary_output,
        subtitle: format!("{secs_str} · {total_ms} ms · {min_str} min · {hr_str} hr"),
        color: None,
    })
}
