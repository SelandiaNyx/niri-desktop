//! Pure-Rust offline classical cipher tools: ASCII Atbash mirror cipher (`atbash`), classical
//! Vigenere polyalphabetic cipher (`vigenere`), and standard 26-letter 5-bit A/B Baconian cipher
//! (`bacon`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_atbash` (`atbash <text>`): Symmetric ASCII `A-Z`/`a-z` mirror cipher (`A<->Z`,
//!     `a<->z`) preserving case, ASCII spaces, and printable ASCII punctuation/digits. Accepts
//!     `1..=128` printable ASCII bytes containing at least one ASCII letter; rejects non-ASCII,
//!     control (C0/DEL/C1), and canonical 17 Bidi/invisible format characters. Subtitle reports
//!     `Atbash · <N> letter(s)` with zero raw-input echo.
//!   - `eval_vigenere` (`vigenere enc|dec <alpha-key> <text>`): Classical Vigenere cipher using an
//!     ASCII alphabetic key (`1..=32` chars, case-insensitive) over `1..=128` printable ASCII bytes
//!     containing at least one ASCII letter. Preserves case, ASCII spaces, and printable ASCII
//!     non-alpha characters; the key index advances strictly on ASCII letters. Subtitle reports
//!     `Vigenere · enc|dec · <N> letter(s) · key <K> letter(s)` with zero raw key or text echo.
//!   - `eval_bacon` (`bacon enc|dec <text>`): Standard 26-letter 5-bit binary A/B Baconian cipher
//!     with distinct codes `A=00000=AAAAA` through `Z=11001=BBAAB` (where `S=10010=BAABA`). `enc`
//!     accepts `1..=32` ASCII bytes of letters and ASCII spaces (at least one letter) and emits
//!     space-separated 5-char uppercase `A`/`B` groups. `dec` is case-insensitive, accepts
//!     space-separated or packed multiples of 5 `A`/`B` chars (`1..=32` groups), rejects 5-bit
//!     values `26..=31` (`BBABA..BBBBB`), and emits uppercase ASCII letters. Zero raw-input echo.
//! - **Explicitly does NOT own**: ROT13 (`text_metrics.rs`), 5x5 Polybius / Braille / Soundex
//!   (`cipher_phonetic_tools.rs`), Morse (`web_text_tools.rs`), network calls, or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero panics, zero external crates.
//!   - Rejects empty, oversized, non-ASCII, control, and canonical 17 Bidi/invisible format chars
//!     via `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare keywords (`atbash`, `vigenere`, `bacon`)
//!     never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_ATBASH_LEN: usize = 128;
const MAX_VIGENERE_KEY_LEN: usize = 32;
const MAX_VIGENERE_TEXT_LEN: usize = 128;
const MAX_BACON_CHARS: usize = 32;

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn is_valid_printable_ascii(s: &str) -> bool {
    !has_control_or_bidi(s)
        && s.bytes()
            .all(|b| b == b' ' || b.is_ascii_graphic())
}

fn split_first_ws(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let (head, tail) = (&input[..idx], &input[idx + ch.len_utf8()..]);
    (!head.is_empty() && !tail.is_empty()).then_some((head, tail))
}

fn letter_noun(count: usize) -> &'static str {
    if count == 1 { "letter" } else { "letters" }
}

/// Apply the symmetric ASCII Atbash mirror cipher (`A<->Z`, `a<->z`) to `1..=128` printable
/// ASCII bytes containing at least one ASCII letter, returning `(transformed, letter_count)`.
pub(super) fn atbash_transform(text: &str) -> Option<(String, usize)> {
    if text.is_empty() || text.len() > MAX_ATBASH_LEN || !is_valid_printable_ascii(text) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut letters = 0usize;
    for &b in text.as_bytes() {
        if b.is_ascii_uppercase() {
            out.push(char::from(b'Z' - (b - b'A')));
            letters += 1;
        } else if b.is_ascii_lowercase() {
            out.push(char::from(b'z' - (b - b'a')));
            letters += 1;
        } else {
            out.push(char::from(b));
        }
    }
    (letters > 0).then_some((out, letters))
}

/// Evaluate `atbash <text>` with zero raw-input echo in the subtitle.
pub(in crate::apps_and_store::omniray_dev) fn eval_atbash(arg: &str) -> Option<OmniEvalResult> {
    let (transformed, letters) = atbash_transform(arg)?;
    Some(OmniEvalResult {
        primary_output: transformed,
        subtitle: format!("Atbash · {letters} {}", letter_noun(letters)),
        color: None,
    })
}

/// Encrypt or decrypt `1..=128` printable ASCII bytes using the classical Vigenere cipher with an
/// ASCII alphabetic key (`1..=32` chars). The key advances strictly on ASCII letters.
pub(super) fn vigenere_transform(
    text: &str,
    key: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if key.is_empty()
        || key.len() > MAX_VIGENERE_KEY_LEN
        || has_control_or_bidi(key)
        || !key.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    if text.is_empty() || text.len() > MAX_VIGENERE_TEXT_LEN || !is_valid_printable_ascii(text) {
        return None;
    }

    let key_bytes = key.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut letters = 0usize;
    let mut key_idx = 0usize;

    for &b in text.as_bytes() {
        if b.is_ascii_alphabetic() {
            let shift = key_bytes[key_idx].to_ascii_uppercase() - b'A';
            let base = if b.is_ascii_uppercase() { b'A' } else { b'a' };
            let offset = b - base;
            let mapped = if decrypt {
                (offset + 26 - shift) % 26
            } else {
                (offset + shift) % 26
            };
            out.push(char::from(base + mapped));
            letters += 1;
            key_idx = (key_idx + 1) % key_bytes.len();
        } else {
            out.push(char::from(b));
        }
    }

    (letters > 0).then_some((out, letters))
}

/// Evaluate `vigenere enc|dec <alpha-key> <text>` with zero raw key or text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_vigenere(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    let (decrypt, mode_label) = if subcmd.eq_ignore_ascii_case("enc") {
        (false, "enc")
    } else if subcmd.eq_ignore_ascii_case("dec") {
        (true, "dec")
    } else {
        return None;
    };

    let (key, raw_text) = split_first_ws(rest.trim_start())?;
    let text = raw_text.trim();
    let (transformed, letters) = vigenere_transform(text, key, decrypt)?;
    let key_len = key.len();
    Some(OmniEvalResult {
        primary_output: transformed,
        subtitle: format!(
            "Vigenere · {mode_label} · {letters} {} · key {key_len} {}",
            letter_noun(letters),
            letter_noun(key_len)
        ),
        color: None,
    })
}

/// Encode `1..=32` ASCII letters (ignoring ASCII spaces) into distinct 26-letter 5-bit A/B
/// Baconian groups (`A=00000=AAAAA`, ..., `S=10010=BAABA`, ..., `Z=11001=BBAAB`).
pub(super) fn bacon_encode(text: &str) -> Option<Vec<String>> {
    if text.is_empty() || text.len() > MAX_BACON_CHARS || has_control_or_bidi(text) {
        return None;
    }
    let mut groups = Vec::with_capacity(text.len());
    for &b in text.as_bytes() {
        if b == b' ' {
            continue;
        }
        if !b.is_ascii_alphabetic() {
            return None;
        }
        let val = b.to_ascii_uppercase() - b'A';
        let mut group = String::with_capacity(5);
        for bit in (0u8..5u8).rev() {
            group.push(if ((val >> bit) & 1) == 1 { 'B' } else { 'A' });
        }
        groups.push(group);
    }
    (!groups.is_empty()).then_some(groups)
}

/// Decode space-separated or packed 5-char case-insensitive A/B Baconian groups (`1..=32` groups)
/// into uppercase ASCII letters. Values `26..=31` (`BBABA..BBBBB`) are rejected.
pub(super) fn bacon_decode(input: &str) -> Option<String> {
    if input.is_empty() || has_control_or_bidi(input) {
        return None;
    }
    let mut out = String::new();
    for chunk in input.split(' ') {
        if chunk.is_empty() {
            continue;
        }
        let raw = chunk.as_bytes();
        if !raw.len().is_multiple_of(5) {
            return None;
        }
        let mut i = 0usize;
        while i < raw.len() {
            let mut val = 0u8;
            for offset in 0usize..5usize {
                let bit = match raw[i + offset] {
                    b'A' | b'a' => 0u8,
                    b'B' | b'b' => 1u8,
                    _ => return None,
                };
                val = (val << 1) | bit;
            }
            // Only the 26 distinct codes 0..=25 (A..=Z) are valid in the 26-letter variant.
            if val >= 26 || out.len() >= MAX_BACON_CHARS {
                return None;
            }
            out.push(char::from(b'A' + val));
            i += 5;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Evaluate `bacon enc <text>` or `bacon dec <A/B groups>` with zero raw-input echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_bacon(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let text = rest.trim();
        let groups = bacon_encode(text)?;
        let count = groups.len();
        Some(OmniEvalResult {
            subtitle: format!("Bacon · enc · {count} {}", letter_noun(count)),
            primary_output: groups.join(" "),
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let code = rest.trim();
        let decoded = bacon_decode(code)?;
        let count = decoded.len();
        Some(OmniEvalResult {
            subtitle: format!(
                "Bacon · dec · {count} {}",
                if count == 1 { "group" } else { "groups" }
            ),
            primary_output: decoded,
            color: None,
        })
    } else {
        None
    }
}
