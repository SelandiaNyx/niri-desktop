//! Pure-Rust offline monoalphabetic & polyalphabetic classical cipher tools: ASCII ROT47
//! (`rot47`), Affine mod-26 cipher (`affine`), and reciprocal Beaufort cipher (`beaufort`) for
//! Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_rot47` (`rot47 <text>`): Involutive ASCII `33..=126` (`!`..`~`) rotation by `+47`
//!     mod `94`, preserving ASCII space (`0x20`). Rejects empty, whitespace-only, non-ASCII,
//!     control (C0/DEL/C1), non-breaking space (`\u{00A0}`), and canonical 17 Bidi/invisible
//!     format chars; caps length at `512` chars. Subtitle reports `ROT47 · <n> char(s)` with
//!     zero raw-input echo.
//!   - `eval_affine` (`affine [enc|encode|dec|decode] <a:b> <text>`): Classical Affine cipher
//!     over ASCII letters (`E=(a*x+b) mod 26`, `D=a_inv*(y-b) mod 26`), where `a` is strictly an
//!     unsigned decimal integer (no leading `'+'`) coprime to `26`
//!     (`{1,3,5,7,9,11,15,17,19,21,23,25}`) and `b` is strictly an unsigned decimal integer in
//!     `0..=25`. Preserves case, spaces, and non-alpha characters while requiring at least one
//!     ASCII letter. Caps text at `512` chars and rejects control/`\u{00A0}`/Bidi chars. Subtitle
//!     reports `Affine · enc|dec · a=<a> b=<b> · <n> letter(s)` with zero raw text echo.
//!   - `eval_beaufort` (`beaufort <key> <text>`): Reciprocal Beaufort cipher `C=(K-P) mod 26`
//!     preserving case, spaces, and non-alpha characters; the key index advances strictly on ASCII
//!     letters. Requires an ASCII-alphabetic key of `1..=64` chars and at least one ASCII letter
//!     in text. Caps text at `512` chars and rejects control/`\u{00A0}`/Bidi chars. Subtitle
//!     reports `Beaufort · <n> letter(s) · key <k> letter(s)` with zero raw key or text echo.
//! - **Explicitly does NOT own**: ROT13 (`text_metrics.rs`), Atbash/Vigenere/Bacon
//!   (`classical_cipher_tools.rs`), Playfair/RailFence/TapCode (`transposition_cipher_tools.rs`),
//!   Polybius/Braille/Soundex (`cipher_phonetic_tools.rs`), network calls, or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero panics, zero external crates.
//!   - Checks forbidden chars (control, `\u{00A0}`, canonical 17 Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`) before trimming outer whitespace so
//!     trailing forbidden characters are never silently stripped.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare keywords (`rot47`, `affine`, `beaufort`)
//!     never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_INPUT_CHARS: usize = 512;
const MAX_BEAUFORT_KEY_LEN: usize = 64;
const ROT47_MIN: u8 = 33;
const ROT47_MAX: u8 = 126;
const ROT47_SPAN: u8 = 94;
const ROT47_SHIFT: u8 = 47;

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

const fn mod_inv_26(a: u8) -> Option<u8> {
    match a {
        1 => Some(1),
        3 => Some(9),
        5 => Some(21),
        7 => Some(15),
        9 => Some(3),
        11 => Some(19),
        15 => Some(7),
        17 => Some(23),
        19 => Some(11),
        21 => Some(5),
        23 => Some(17),
        25 => Some(25),
        _ => None,
    }
}

fn parse_unsigned_u8(token: &str) -> Option<u8> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse::<u8>().ok()
}

fn parse_affine_key(token: &str) -> Option<(u8, u8)> {
    let (a_str, b_str) = token.split_once(':')?;
    let a = parse_unsigned_u8(a_str)?;
    let b = parse_unsigned_u8(b_str)?;
    let _ = mod_inv_26(a)?;
    if b > 25 {
        return None;
    }
    Some((a, b))
}

/// Apply involutive ASCII ROT47 over printable ASCII `33..=126`, preserving ASCII space (`0x20`).
pub(super) fn rot47_transform(text: &str) -> Option<(String, usize)> {
    if text.is_empty() || text.trim().is_empty() || has_forbidden_char(text) {
        return None;
    }
    if text.chars().count() > MAX_INPUT_CHARS {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        if b == b' ' {
            out.push(' ');
        } else if (ROT47_MIN..=ROT47_MAX).contains(&b) {
            let rotated = ROT47_MIN + ((b - ROT47_MIN + ROT47_SHIFT) % ROT47_SPAN);
            out.push(char::from(rotated));
        } else {
            return None;
        }
    }
    let count = out.len();
    (count > 0).then_some((out, count))
}

/// Evaluate `rot47 <text>` with zero raw-input echo in the subtitle.
pub(in crate::apps_and_store::omniray_dev) fn eval_rot47(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let (output, count) = rot47_transform(arg.trim())?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!("ROT47 · {count} {}", pluralize(count, "char", "chars")),
        color: None,
    })
}

/// Apply Affine mod-26 cipher to ASCII letters, preserving case, spaces, and non-alpha chars.
pub(super) fn affine_transform(
    a: u8,
    b: u8,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    let a_inv = mod_inv_26(a)?;
    if b > 25 || text.is_empty() || has_forbidden_char(text) {
        return None;
    }
    if text.chars().count() > MAX_INPUT_CHARS {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut letters = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            let Ok(byte) = u8::try_from(u32::from(ch)) else {
                return None;
            };
            let base = if byte.is_ascii_uppercase() { b'A' } else { b'a' };
            let x = u16::from(byte - base);
            // Adding 26 before subtracting b (b <= 25) avoids signed underflow.
            let mapped = if decrypt {
                (u16::from(a_inv) * (x + 26 - u16::from(b))) % 26
            } else {
                (u16::from(a) * x + u16::from(b)) % 26
            };
            let Ok(offset) = u8::try_from(mapped) else {
                return None;
            };
            out.push(char::from(base + offset));
            letters += 1;
        } else {
            out.push(ch);
        }
    }
    (letters > 0).then_some((out, letters))
}

/// Evaluate `affine [enc|encode|dec|decode] <a:b> <text>` with zero raw text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_affine(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let (first, rest) = split_first_ws(arg.trim_start())?;
    let (mode, key_tok, raw_text) = if let Some(explicit) = CipherMode::parse(first) {
        let (k, t) = split_first_ws(rest.trim_start())?;
        (explicit, k, t)
    } else {
        (CipherMode::Enc, first, rest)
    };
    let (a, b) = parse_affine_key(key_tok)?;
    let text = raw_text.trim();
    let (output, letters) = affine_transform(a, b, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Affine · {} · a={a} b={b} · {letters} {}",
            mode.label(),
            pluralize(letters, "letter", "letters")
        ),
        color: None,
    })
}

/// Apply reciprocal Beaufort cipher `C=(K-P) mod 26` with ASCII-alpha key (`1..=64` chars).
pub(super) fn beaufort_transform(key: &str, text: &str) -> Option<(String, usize)> {
    if key.is_empty()
        || key.len() > MAX_BEAUFORT_KEY_LEN
        || has_forbidden_char(key)
        || !key.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_INPUT_CHARS {
        return None;
    }
    let key_bytes = key.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut letters = 0usize;
    let mut key_idx = 0usize;

    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            let Ok(byte) = u8::try_from(u32::from(ch)) else {
                return None;
            };
            let k_byte = *key_bytes.get(key_idx)?;
            let k = k_byte.to_ascii_uppercase() - b'A';
            let base = if byte.is_ascii_uppercase() { b'A' } else { b'a' };
            let p = byte - base;
            // Adding 26 before subtracting p (p <= 25) keeps the difference non-negative.
            let c = (k + 26 - p) % 26;
            out.push(char::from(base + c));
            letters += 1;
            key_idx = (key_idx + 1) % key_bytes.len();
        } else {
            out.push(ch);
        }
    }
    (letters > 0).then_some((out, letters))
}

/// Evaluate `beaufort <key> <text>` with zero raw key or text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_beaufort(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let (key, raw_text) = split_first_ws(arg.trim_start())?;
    let text = raw_text.trim();
    let (output, letters) = beaufort_transform(key, text)?;
    let key_len = key.len();
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Beaufort · {letters} {} · key {key_len} {}",
            pluralize(letters, "letter", "letters"),
            pluralize(key_len, "letter", "letters")
        ),
        color: None,
    })
}
