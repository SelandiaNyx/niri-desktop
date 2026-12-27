//! Pure-Rust offline polygraphic & autokey classical cipher tools: ragged-column bijective Scytale
//! cylinder transposition (`scytale`), 5x5 Polybius Bifid fractionating cipher (`bifid`), and
//! tabula-recta Vigenere Autokey cipher (`autokey`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `MAX_V37_TEXT_CHARS` (`512`): shared character ceiling across all three ciphers.
//!   - `eval_scytale` (`scytale [enc|encode|dec|decode] <cols> <text>`): Bijective ragged-column
//!     cylinder transposition over UTF-8 scalar values (`Vec<char>`) with `cols` in `2..=64`.
//!     Encryption writes row-major (`rows = len.div_ceil(cols)`) and reads column-major; columns
//!     `c < rem` (or all columns when `rem == 0`, where `rem = len % cols`) have length `rows`,
//!     while remaining columns have length `rows - 1`. Decryption inverts column fills strictly
//!     for every `len >= 1`. Subtitle reports `Scytale · enc|dec · cols=<cols> · <n> char(s)` with
//!     zero raw text echo.
//!   - `eval_bifid` (`bifid [enc|encode|dec|decode] <key[:period]> <text>`): Classical 5x5 Polybius
//!     square (`I=J` merged) seeded by a deduplicated ASCII-alphabetic key (`1..=64` letters)
//!     followed by remaining `A..=Z` without `J`. Optional `:period` is a strict unsigned decimal
//!     integer in `1..=64` (defaulting to the extracted letter count). Filters input text to ASCII
//!     letters (`J->I`, uppercase), requires at least one letter, and emits uppercase letters-only
//!     output. Subtitle reports `Bifid · enc|dec · period=<p> · <n> letter(s)` with zero raw key
//!     or text echo.
//!   - `eval_autokey` (`autokey [enc|encode|dec|decode] <key> <text>`): Standard Vigenere Autokey
//!     cipher mod 26 with ASCII-alphabetic key (`1..=64` letters). Preserves ASCII letter case and
//!     copies non-ASCII/non-letter characters verbatim without advancing the keystream. Encryption
//!     appends plaintext letters to the keystream; decryption appends recovered plaintext letters.
//!     Subtitle reports `Autokey · enc|dec · key=<klen> · <n> letter(s)` with zero raw key or text
//!     echo.
//! - **Explicitly does NOT own**: ROT47/Affine/Beaufort (`mono_poly_cipher_tools.rs`),
//!   Playfair/RailFence/TapCode (`transposition_cipher_tools.rs`), Atbash/Vigenere/Bacon
//!   (`classical_cipher_tools.rs`), network calls, or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero panics, zero external crates.
//!   - Checks forbidden chars (control, `\u{00A0}`, canonical 17 Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`) before trimming outer whitespace so
//!     trailing forbidden characters are never silently stripped.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare keywords (`scytale`, `bifid`, `autokey`)
//!     never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Shared maximum character length accepted by v37 cipher commands (`scytale`, `bifid`, `autokey`).
pub const MAX_V37_TEXT_CHARS: usize = 512;

const MIN_SCYTALE_COLS: usize = 2;
const MAX_SCYTALE_COLS: usize = 64;
const MAX_KEY_LEN: usize = 64;
const MIN_BIFID_PERIOD: usize = 1;
const MAX_BIFID_PERIOD: usize = 64;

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

fn is_valid_alpha_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && !has_forbidden_char(key)
        && key.bytes().all(|b| b.is_ascii_alphabetic())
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

/// Apply bijective ragged-column Scytale cylinder transposition over UTF-8 scalar values.
pub(super) fn scytale_transform(
    cols: usize,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if !(MIN_SCYTALE_COLS..=MAX_SCYTALE_COLS).contains(&cols)
        || text.is_empty()
        || text.trim().is_empty()
        || has_forbidden_char(text)
    {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    if len == 0 || len > MAX_V37_TEXT_CHARS {
        return None;
    }

    let rows = len.div_ceil(cols);
    let rem = len % cols;
    let mut out = String::with_capacity(text.len());

    if decrypt {
        // Fill row-major slots in exact column-major order using ragged column lengths.
        let mut grid = vec!['\0'; len];
        let mut idx = 0usize;
        for c in 0..cols {
            let col_len = if rem == 0 || c < rem { rows } else { rows - 1 };
            for r in 0..col_len {
                let target = r.checked_mul(cols)?.checked_add(c)?;
                let ch = *chars.get(idx)?;
                let slot = grid.get_mut(target)?;
                *slot = ch;
                idx += 1;
            }
        }
        out.extend(grid);
    } else {
        for c in 0..cols {
            for r in 0..rows {
                let pos = r.checked_mul(cols)?.checked_add(c)?;
                if pos < len {
                    out.push(*chars.get(pos)?);
                }
            }
        }
    }

    Some((out, len))
}

/// Evaluate `scytale [enc|encode|dec|decode] <cols> <text>` with zero raw text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_scytale(arg: &str) -> Option<OmniEvalResult> {
    let (mode, cols_tok, raw_text) = parse_mode_param_text(arg)?;
    let cols = parse_unsigned_range(cols_tok, MIN_SCYTALE_COLS, MAX_SCYTALE_COLS)?;
    // Preserve trailing spaces that encryption may place at the end of a ciphertext string.
    let text = raw_text.trim_start();
    let (output, count) = scytale_transform(cols, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Scytale · {} · cols={cols} · {count} {}",
            mode.label(),
            pluralize(count, "char", "chars")
        ),
        color: None,
    })
}

struct PolybiusSquare {
    grid: [u8; 25],
    pos: [(usize, usize); 26],
}

fn build_polybius_square(key: &str) -> Option<PolybiusSquare> {
    if !is_valid_alpha_key(key) {
        return None;
    }
    let mut seen = [false; 26];
    let mut grid = [0u8; 25];
    let mut pos = [(0usize, 0usize); 26];
    let mut len = 0usize;

    for &b in key.as_bytes() {
        let up = if b.eq_ignore_ascii_case(&b'J') {
            b'I'
        } else {
            b.to_ascii_uppercase()
        };
        let idx = usize::from(up - b'A');
        if !seen[idx] && len < 25 {
            seen[idx] = true;
            pos[idx] = (len / 5, len % 5);
            grid[len] = up;
            len += 1;
        }
    }
    for b in b'A'..=b'Z' {
        let idx = usize::from(b - b'A');
        if b != b'J' && !seen[idx] && len < 25 {
            seen[idx] = true;
            pos[idx] = (len / 5, len % 5);
            grid[len] = b;
            len += 1;
        }
    }
    if len != 25 {
        return None;
    }
    // Mirror J onto I so coordinate lookups stay valid even without pre-normalization.
    pos[usize::from(b'J' - b'A')] = pos[usize::from(b'I' - b'A')];
    Some(PolybiusSquare { grid, pos })
}

fn parse_bifid_key_period(token: &str) -> Option<(&str, Option<usize>)> {
    if let Some((key, period_str)) = token.split_once(':') {
        if !is_valid_alpha_key(key) {
            return None;
        }
        let period = parse_unsigned_range(period_str, MIN_BIFID_PERIOD, MAX_BIFID_PERIOD)?;
        Some((key, Some(period)))
    } else {
        is_valid_alpha_key(token).then_some((token, None))
    }
}

fn extract_bifid_letters(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_V37_TEXT_CHARS {
        return None;
    }
    let mut letters = Vec::with_capacity(text.len().min(MAX_V37_TEXT_CHARS));
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            let byte = u8::try_from(u32::from(ch)).ok()?;
            let up = byte.to_ascii_uppercase();
            letters.push(if up == b'J' { b'I' } else { up });
        }
    }
    (!letters.is_empty()).then_some(letters)
}

/// Apply 5x5 Polybius Bifid cipher (`I=J`), returning `(uppercase_output, effective_period, letter_count)`.
pub(super) fn bifid_transform(
    key: &str,
    period: Option<usize>,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize, usize)> {
    if let Some(p) = period
        && !(MIN_BIFID_PERIOD..=MAX_BIFID_PERIOD).contains(&p)
    {
        return None;
    }
    let sq = build_polybius_square(key)?;
    let letters = extract_bifid_letters(text)?;
    let total = letters.len();
    let effective_p = period.unwrap_or(total).max(1);
    let mut out = String::with_capacity(total);

    for chunk in letters.chunks(effective_p) {
        let k = chunk.len();
        let mut stream = Vec::with_capacity(k * 2);
        if decrypt {
            for &ch in chunk {
                let (r, c) = *sq.pos.get(usize::from(ch.checked_sub(b'A')?))?;
                stream.push(r);
                stream.push(c);
            }
            let (rows, cols) = stream.split_at(k);
            for (&r, &c) in rows.iter().zip(cols.iter()) {
                out.push(char::from(*sq.grid.get(r * 5 + c)?));
            }
        } else {
            let mut cols = Vec::with_capacity(k);
            for &ch in chunk {
                let (r, c) = *sq.pos.get(usize::from(ch.checked_sub(b'A')?))?;
                stream.push(r);
                cols.push(c);
            }
            stream.extend_from_slice(&cols);
            for &[r, c] in stream.as_chunks::<2>().0 {
                out.push(char::from(*sq.grid.get(r * 5 + c)?));
            }
        }
    }

    Some((out, effective_p, total))
}

/// Evaluate `bifid [enc|encode|dec|decode] <key[:period]> <text>` with zero raw key/text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_bifid(arg: &str) -> Option<OmniEvalResult> {
    let (mode, key_spec, raw_text) = parse_mode_param_text(arg)?;
    let (key, period) = parse_bifid_key_period(key_spec)?;
    let text = raw_text.trim();
    let (output, effective_p, letters) =
        bifid_transform(key, period, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Bifid · {} · period={effective_p} · {letters} {}",
            mode.label(),
            pluralize(letters, "letter", "letters")
        ),
        color: None,
    })
}

/// Apply standard Vigenere Autokey cipher mod 26, preserving case and non-letter chars verbatim.
pub(super) fn autokey_transform(
    key: &str,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if !is_valid_alpha_key(key)
        || text.is_empty()
        || has_forbidden_char(text)
        || text.chars().count() > MAX_V37_TEXT_CHARS
    {
        return None;
    }

    let mut keystream = Vec::with_capacity(key.len() + text.len().min(MAX_V37_TEXT_CHARS));
    for &b in key.as_bytes() {
        keystream.push(b.to_ascii_uppercase() - b'A');
    }

    let mut out = String::with_capacity(text.len());
    let mut letters = 0usize;
    let mut ks_idx = 0usize;

    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            let byte = u8::try_from(u32::from(ch)).ok()?;
            let base = if byte.is_ascii_uppercase() { b'A' } else { b'a' };
            let x = byte - base;
            let k = *keystream.get(ks_idx)?;
            ks_idx += 1;
            let mapped = if decrypt {
                // Adding 26 before subtracting k (k <= 25) avoids unsigned underflow.
                let plain = (x + 26 - k) % 26;
                keystream.push(plain);
                plain
            } else {
                keystream.push(x);
                (x + k) % 26
            };
            out.push(char::from(base + mapped));
            letters += 1;
        } else {
            out.push(ch);
        }
    }

    (letters > 0).then_some((out, letters))
}

/// Evaluate `autokey [enc|encode|dec|decode] <key> <text>` with zero raw key or text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_autokey(arg: &str) -> Option<OmniEvalResult> {
    let (mode, key, raw_text) = parse_mode_param_text(arg)?;
    let text = raw_text.trim();
    let (output, letters) = autokey_transform(key, text, matches!(mode, CipherMode::Dec))?;
    let klen = key.len();
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Autokey · {} · key={klen} · {letters} {}",
            mode.label(),
            pluralize(letters, "letter", "letters")
        ),
        color: None,
    })
}
