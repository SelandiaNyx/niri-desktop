//! Pure-Rust offline polyalphabetic & 3D fractionating classical cipher tools: numeric-key
//! Gronsfeld cipher (`gronsfeld`), reciprocal 13-tableau Porta cipher (`porta`), and 27-symbol
//! 3x3x3 cube Trifid cipher (`trifid`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `MAX_V38_TEXT_CHARS` (`512`): shared character ceiling across all three ciphers.
//!   - `eval_gronsfeld` (`gronsfeld [enc|encode|dec|decode] <digits> <text>`): Numeric-shift
//!     Vigenere variant keyed by ASCII digits `'0'..='9'` (`1..=64` digits). Preserves ASCII
//!     letter case and copies non-ASCII/non-letter characters verbatim without advancing the
//!     keystream. Subtitle reports `Gronsfeld · enc|dec · key=<klen> · <n> letter(s)` with zero
//!     raw key or text echo.
//!   - `eval_porta` (`porta [enc|encode|dec|decode] <key> <text>`): Reciprocal 13-tableau Porta
//!     cipher keyed by ASCII letters (`1..=64` letters). Self-inverse (`enc` == `dec`), preserves
//!     ASCII letter case, and copies non-ASCII/non-letter characters verbatim without advancing
//!     the keystream. Subtitle reports `Porta · enc|dec · key=<klen> · <n> letter(s)` with zero
//!     raw key or text echo.
//!   - `eval_trifid` (`trifid [enc|encode|dec|decode] <key[:period]> <text>`): 27-symbol 3x3x3
//!     cube Trifid cipher over `A..=Z` plus `'+'`. Key is `1..=64` characters of ASCII letters
//!     or `'+'` (deduplicated uppercase, followed by remaining alphabet symbols). Optional strict
//!     unsigned `:period` is in `1..=64` (defaulting to the extracted symbol count even if
//!     `> 64`). Emits uppercase/symbol-only output skipping all other characters and requires at
//!     least one symbol. Subtitle reports `Trifid · enc|dec · period=<p> · <n> symbol(s)` with
//!     zero raw key or text echo.
//! - **Explicitly does NOT own**: Scytale/Bifid/Autokey (`polygraphic_cipher_tools.rs`),
//!   ROT47/Affine/Beaufort (`mono_poly_cipher_tools.rs`), Playfair/RailFence/TapCode
//!   (`transposition_cipher_tools.rs`), network calls, or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero panics, zero external crates.
//!   - Checks forbidden chars (control, `\u{00A0}`, canonical 17 Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`) before trimming outer whitespace so
//!     trailing forbidden characters are never silently stripped.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare keywords (`gronsfeld`, `porta`, `trifid`)
//!     never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Shared maximum character length accepted by v38 cipher commands (`gronsfeld`, `porta`, `trifid`).
pub const MAX_V38_TEXT_CHARS: usize = 512;

const MAX_KEY_LEN: usize = 64;
const MIN_TRIFID_PERIOD: usize = 1;
const MAX_TRIFID_PERIOD: usize = 64;
const TRIFID_SIZE: usize = 27;
const TRIFID_ALPHABET: &[u8; TRIFID_SIZE] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ+";

#[derive(Clone, Copy)]
enum CipherMode {
    Enc,
    Dec,
}

impl CipherMode {
    fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("enc") || token.eq_ignore_ascii_case("encode") {
            Some(Self::Enc)
        } else if token.eq_ignore_ascii_case("dec") || token.eq_ignore_ascii_case("decode") {
            Some(Self::Dec)
        } else {
            None
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Enc => "enc",
            Self::Dec => "dec",
        }
    }
}

fn has_forbidden_char(s: &str) -> bool {
    s.chars()
        .any(|c| c == '\u{00A0}' || c.is_control() || is_bidi_or_invisible_format(c))
}

fn split_first_ws(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let (head, tail) = (&input[..idx], &input[idx + ch.len_utf8()..]);
    (!head.is_empty() && !tail.is_empty()).then_some((head, tail))
}

fn pluralize(count: usize, singular: &'static str, plural: &'static str) -> &'static str {
    if count == 1 { singular } else { plural }
}

fn parse_unsigned_range(token: &str, min: usize, max: usize) -> Option<usize> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = token.parse::<usize>().ok()?;
    (min..=max).contains(&val).then_some(val)
}

fn is_valid_digit_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && !has_forbidden_char(key)
        && key.bytes().all(|b| b.is_ascii_digit())
}

fn is_valid_alpha_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && !has_forbidden_char(key)
        && key.bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_trifid_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'+'
}

fn is_valid_trifid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && !has_forbidden_char(key)
        && key.bytes().all(is_trifid_byte)
}

fn parse_mode_param_text(arg: &str) -> Option<(CipherMode, &str, &str)> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let (first, rest) = split_first_ws(arg.trim_start())?;
    if let Some(explicit) = CipherMode::parse(first) {
        let (param, text) = split_first_ws(rest.trim_start())?;
        Some((explicit, param, text))
    } else {
        Some((CipherMode::Enc, first, rest))
    }
}

/// Apply numeric-shift Gronsfeld cipher mod 26, preserving ASCII letter case and non-letters.
pub(super) fn gronsfeld_transform(
    digits: &str,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if !is_valid_digit_key(digits)
        || text.is_empty()
        || has_forbidden_char(text)
        || text.chars().count() > MAX_V38_TEXT_CHARS
    {
        return None;
    }
    let key = digits.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut letters = 0usize;

    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            let byte = u8::try_from(u32::from(ch)).ok()?;
            let base = if byte.is_ascii_uppercase() { b'A' } else { b'a' };
            let p = byte - base;
            let d = key.get(letters % key.len())? - b'0';
            // Adding 26 before subtracting d (d <= 9) avoids unsigned underflow.
            let mapped = if decrypt {
                (p + 26 - d) % 26
            } else {
                (p + d) % 26
            };
            out.push(char::from(base + mapped));
            letters += 1;
        } else {
            out.push(ch);
        }
    }

    (letters > 0).then_some((out, letters))
}

/// Evaluate `gronsfeld [enc|encode|dec|decode] <digits> <text>` with zero raw key or text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_gronsfeld(arg: &str) -> Option<OmniEvalResult> {
    let (mode, digits, raw_text) = parse_mode_param_text(arg)?;
    let text = raw_text.trim();
    let (output, letters) = gronsfeld_transform(digits, text, matches!(mode, CipherMode::Dec))?;
    let klen = digits.len();
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Gronsfeld · {} · key={klen} · {letters} {}",
            mode.label(),
            pluralize(letters, "letter", "letters")
        ),
        color: None,
    })
}

/// Apply reciprocal 13-tableau Porta cipher (self-inverse), preserving case and non-letters.
pub(super) fn porta_transform(key: &str, text: &str) -> Option<(String, usize)> {
    if !is_valid_alpha_key(key)
        || text.is_empty()
        || has_forbidden_char(text)
        || text.chars().count() > MAX_V38_TEXT_CHARS
    {
        return None;
    }
    let key_bytes = key.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut letters = 0usize;

    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            let byte = u8::try_from(u32::from(ch)).ok()?;
            let base = if byte.is_ascii_uppercase() { b'A' } else { b'a' };
            let p = byte - base;
            let k = key_bytes.get(letters % key_bytes.len())?.to_ascii_uppercase() - b'A';
            let shift = k / 2;
            // Reciprocal pairing between A..M (0..12) and N..Z (13..25):
            // shift in 0..=12 ensures (p - 13) + 13 - shift never underflows for p >= 13.
            let mapped = if p < 13 {
                13 + (p + shift) % 13
            } else {
                (p - 13 + 13 - shift) % 13
            };
            out.push(char::from(base + mapped));
            letters += 1;
        } else {
            out.push(ch);
        }
    }

    (letters > 0).then_some((out, letters))
}

/// Evaluate `porta [enc|encode|dec|decode] <key> <text>` with zero raw key or text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_porta(arg: &str) -> Option<OmniEvalResult> {
    let (mode, key, raw_text) = parse_mode_param_text(arg)?;
    let text = raw_text.trim();
    let (output, letters) = porta_transform(key, text)?;
    let klen = key.len();
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Porta · {} · key={klen} · {letters} {}",
            mode.label(),
            pluralize(letters, "letter", "letters")
        ),
        color: None,
    })
}

fn trifid_symbol_index(b: u8) -> Option<usize> {
    let up = b.to_ascii_uppercase();
    if up.is_ascii_uppercase() {
        Some(usize::from(up - b'A'))
    } else if up == b'+' {
        Some(26)
    } else {
        None
    }
}

struct TrifidCube {
    grid: [u8; TRIFID_SIZE],
    pos: [(usize, usize, usize); TRIFID_SIZE],
}

fn build_trifid_cube(key: &str) -> Option<TrifidCube> {
    if !is_valid_trifid_key(key) {
        return None;
    }
    let mut seen = [false; TRIFID_SIZE];
    let mut grid = [0u8; TRIFID_SIZE];
    let mut pos = [(0usize, 0usize, 0usize); TRIFID_SIZE];
    let mut len = 0usize;

    for &b in key.as_bytes() {
        let up = b.to_ascii_uppercase();
        let idx = trifid_symbol_index(up)?;
        if !seen[idx] && len < TRIFID_SIZE {
            seen[idx] = true;
            pos[idx] = (len / 9, (len / 3) % 3, len % 3);
            grid[len] = up;
            len += 1;
        }
    }
    for &b in TRIFID_ALPHABET {
        let idx = trifid_symbol_index(b)?;
        if !seen[idx] && len < TRIFID_SIZE {
            seen[idx] = true;
            pos[idx] = (len / 9, (len / 3) % 3, len % 3);
            grid[len] = b;
            len += 1;
        }
    }
    (len == TRIFID_SIZE).then_some(TrifidCube { grid, pos })
}

fn parse_trifid_key_period(token: &str) -> Option<(&str, Option<usize>)> {
    if let Some((key, period_str)) = token.split_once(':') {
        if !is_valid_trifid_key(key) {
            return None;
        }
        let period = parse_unsigned_range(period_str, MIN_TRIFID_PERIOD, MAX_TRIFID_PERIOD)?;
        Some((key, Some(period)))
    } else {
        is_valid_trifid_key(token).then_some((token, None))
    }
}

fn extract_trifid_symbols(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_V38_TEXT_CHARS {
        return None;
    }
    let mut syms = Vec::with_capacity(text.len().min(MAX_V38_TEXT_CHARS));
    for ch in text.chars() {
        if let Ok(byte) = u8::try_from(u32::from(ch))
            && is_trifid_byte(byte)
        {
            syms.push(byte.to_ascii_uppercase());
        }
    }
    (!syms.is_empty()).then_some(syms)
}

/// Apply 27-symbol 3x3x3 cube Trifid cipher (`A..=Z` + `'+'`), returning
/// `(uppercase_symbol_output, effective_period, symbol_count)`.
pub(super) fn trifid_transform(
    key: &str,
    period: Option<usize>,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize, usize)> {
    if let Some(p) = period
        && !(MIN_TRIFID_PERIOD..=MAX_TRIFID_PERIOD).contains(&p)
    {
        return None;
    }
    let cube = build_trifid_cube(key)?;
    let syms = extract_trifid_symbols(text)?;
    let total = syms.len();
    let effective_p = period.unwrap_or(total).max(1);
    let mut out = String::with_capacity(total);

    for chunk in syms.chunks(effective_p) {
        let k = chunk.len();
        let mut stream = Vec::with_capacity(k * 3);
        if decrypt {
            for &ch in chunk {
                let (l, r, c) = *cube.pos.get(trifid_symbol_index(ch)?)?;
                stream.push(l);
                stream.push(r);
                stream.push(c);
            }
            let layers = stream.get(0..k)?;
            let rows = stream.get(k..2 * k)?;
            let cols = stream.get(2 * k..3 * k)?;
            for i in 0..k {
                let l = *layers.get(i)?;
                let r = *rows.get(i)?;
                let c = *cols.get(i)?;
                out.push(char::from(*cube.grid.get(l * 9 + r * 3 + c)?));
            }
        } else {
            let mut rows = Vec::with_capacity(k);
            let mut cols = Vec::with_capacity(k);
            for &ch in chunk {
                let (l, r, c) = *cube.pos.get(trifid_symbol_index(ch)?)?;
                stream.push(l);
                rows.push(r);
                cols.push(c);
            }
            stream.extend_from_slice(&rows);
            stream.extend_from_slice(&cols);
            for &[l, r, c] in stream.as_chunks::<3>().0 {
                out.push(char::from(*cube.grid.get(l * 9 + r * 3 + c)?));
            }
        }
    }

    Some((out, effective_p, total))
}

/// Evaluate `trifid [enc|encode|dec|decode] <key[:period]> <text>` with zero raw key/text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_trifid(arg: &str) -> Option<OmniEvalResult> {
    let (mode, key_spec, raw_text) = parse_mode_param_text(arg)?;
    let (key, period) = parse_trifid_key_period(key_spec)?;
    let text = raw_text.trim();
    let (output, effective_p, symbols) =
        trifid_transform(key, period, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Trifid · {} · period={effective_p} · {symbols} {}",
            mode.label(),
            pluralize(symbols, "symbol", "symbols")
        ),
        color: None,
    })
}
