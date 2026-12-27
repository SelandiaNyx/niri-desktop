//! Pure-Rust offline cipher, phonetic & tactile encoding tools: 8-dot Unicode Braille Patterns
//! (`braille`), American Soundex phonetic code (`soundex`), and 5x5 Polybius square cipher
//! (`polybius`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_braille` (`braille mask <0x00..0xFF>` | `braille dots <1..8>` | `braille dec <braille>`):
//!     Unicode Braille Patterns (`U+2800..=U+28FF`) bitmask encoder/decoder. `mask` accepts a
//!     `0x`/`0X`-prefixed 1..=2 digit hex byte (`0x00..=0xFF`); `dots` accepts 1..=8 unique dot
//!     digits in `1..=8` (any order, canonicalized ascending in output); both emit a single Braille
//!     character with subtitle `Braille · 0x<XX> · dots <list|none>`. `dec` inspects 1..=8 Braille
//!     pattern chars and rejects any non-Braille character.
//!   - `eval_soundex` (`soundex <word>`): Official Knuth / NARA American Soundex over `1..=64`
//!     ASCII alphabetic characters (`B/F/P/V->1`, `C/G/J/K/Q/S/X/Z->2`, `D/T->3`, `L->4`,
//!     `M/N->5`, `R->6`; `H/W` transparent between matching codes; `A/E/I/O/U/Y` separate matching
//!     codes). Emits `X###` with subtitle `Soundex · <N> letters -> 4 chars` (no raw word echo).
//!   - `eval_polybius` (`polybius enc <text>` | `polybius dec <digits>`): 5x5 Polybius square with
//!     `I`/`J` merged at `24`. `enc` handles `1..=32` ASCII letters (ignoring ASCII `' '`,
//!     rejecting digits/symbols/controls/Bidi) and emits space-separated 2-digit row-col pairs.
//!     `dec` accepts space-separated or even-length digit chunks strictly in `1..=5` (`1..=32`
//!     pairs) and outputs uppercase ASCII letters (`24 -> I`). Subtitles never echo raw text.
//! - **Explicitly does NOT own**: NATO/ICAO phonetic (`addr_phonetic_tools.rs`), ROT13
//!   (`text_metrics.rs`), Morse code (`web_text_tools.rs`), network calls, or UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero `.chunks_exact()`, zero panics.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Strictly ASCII-safe `·` subtitles with zero raw-text echo; callers enforce `<cmd> <arg>`.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const BRAILLE_BASE: u32 = 0x2800;
const MAX_BRAILLE_DEC_CELLS: usize = 8;

const MAX_SOUNDEX_LEN: usize = 64;

const MAX_POLYBIUS_CHARS: usize = 32;
const POLYBIUS_CHARS: &[u8; 25] = b"ABCDEFGHIKLMNOPQRSTUVWXYZ";

fn has_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn split_first_ws(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let (head, tail) = (&input[..idx], &input[idx + ch.len_utf8()..]);
    (!head.is_empty() && !tail.is_empty()).then_some((head, tail))
}

fn single_token(rest: &str) -> Option<&str> {
    let tok = rest.trim();
    (!tok.is_empty() && !tok.chars().any(char::is_whitespace)).then_some(tok)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_braille_mask_hex(tok: &str) -> Option<u8> {
    let body = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X"))?;
    let raw = body.as_bytes();
    match raw.len() {
        1 => hex_nibble(raw[0]),
        2 => Some((hex_nibble(raw[0])? << 4) | hex_nibble(raw[1])?),
        _ => None,
    }
}

fn parse_braille_dots(tok: &str) -> Option<u8> {
    let raw = tok.as_bytes();
    if raw.is_empty() || raw.len() > 8 {
        return None;
    }
    let mut mask = 0u8;
    for &b in raw {
        if !(b'1'..=b'8').contains(&b) {
            return None;
        }
        let bit = 1u8 << (b - b'1');
        // Reject duplicate dot digits so input stays unambiguous.
        if (mask & bit) != 0 {
            return None;
        }
        mask |= bit;
    }
    Some(mask)
}

/// Format an 8-dot Braille bitmask as ascending dot numbers (`125`), or `"none"` for `0x00`.
pub(super) fn format_braille_dots(mask: u8) -> String {
    if mask == 0 {
        return "none".to_string();
    }
    let mut out = String::with_capacity(8);
    for dot in 1u8..=8u8 {
        if (mask & (1u8 << (dot - 1))) != 0 {
            out.push(char::from(b'0' + dot));
        }
    }
    out
}

/// Convert an 8-dot bitmask (`0x00..=0xFF`) into its Unicode Braille Pattern char.
pub(super) fn braille_char_from_mask(mask: u8) -> Option<char> {
    char::from_u32(BRAILLE_BASE | u32::from(mask))
}

/// Decode `1..=8` Unicode Braille Pattern chars (`U+2800..=U+28FF`) into their 8-bit masks.
pub(super) fn decode_braille_cells(input: &str) -> Option<Vec<u8>> {
    let mut masks = Vec::with_capacity(MAX_BRAILLE_DEC_CELLS);
    for ch in input.chars() {
        let code = u32::from(ch);
        if !(BRAILLE_BASE..=BRAILLE_BASE + 0xFF).contains(&code) {
            return None;
        }
        if masks.len() >= MAX_BRAILLE_DEC_CELLS {
            return None;
        }
        masks.push((code - BRAILLE_BASE) as u8);
    }
    (!masks.is_empty()).then_some(masks)
}

/// Evaluate `braille mask <0x00..0xFF>`, `braille dots <1..8>`, or `braille dec <braille>`.
pub(in crate::apps_and_store::omniray_dev) fn eval_braille(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    let tok = single_token(rest)?;
    if subcmd.eq_ignore_ascii_case("mask") {
        let mask = parse_braille_mask_hex(tok)?;
        let ch = braille_char_from_mask(mask)?;
        let dots = format_braille_dots(mask);
        Some(OmniEvalResult {
            primary_output: ch.to_string(),
            subtitle: format!("Braille · 0x{mask:02X} · dots {dots}"),
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dots") {
        let mask = parse_braille_dots(tok)?;
        let ch = braille_char_from_mask(mask)?;
        let dots = format_braille_dots(mask);
        Some(OmniEvalResult {
            primary_output: ch.to_string(),
            subtitle: format!("Braille · 0x{mask:02X} · dots {dots}"),
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let masks = decode_braille_cells(tok)?;
        let mut parts = Vec::with_capacity(masks.len());
        for &mask in &masks {
            parts.push(format!("0x{mask:02X} (dots {})", format_braille_dots(mask)));
        }
        let unit = if masks.len() == 1 { "cell" } else { "cells" };
        Some(OmniEvalResult {
            primary_output: parts.join(", "),
            subtitle: format!("Braille · dec · {} {unit}", masks.len()),
            color: None,
        })
    } else {
        None
    }
}

fn soundex_digit(upper_ascii: u8) -> Option<u8> {
    match upper_ascii {
        b'B' | b'F' | b'P' | b'V' => Some(b'1'),
        b'C' | b'G' | b'J' | b'K' | b'Q' | b'S' | b'X' | b'Z' => Some(b'2'),
        b'D' | b'T' => Some(b'3'),
        b'L' => Some(b'4'),
        b'M' | b'N' => Some(b'5'),
        b'R' => Some(b'6'),
        _ => None,
    }
}

/// Compute official Knuth/NARA American Soundex for `1..=64` ASCII alphabetic bytes.
pub(super) fn compute_soundex(word: &str) -> Option<String> {
    let raw = word.as_bytes();
    if raw.is_empty() || raw.len() > MAX_SOUNDEX_LEN {
        return None;
    }
    if !raw.iter().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let first = raw[0].to_ascii_uppercase();
    let mut last_code = soundex_digit(first);
    let mut out = [first, b'0', b'0', b'0'];
    let mut out_len = 1usize;

    for &b in &raw[1..] {
        let up = b.to_ascii_uppercase();
        // Per NARA/Knuth rules, H and W are transparent between identical consonant codes.
        if up == b'H' || up == b'W' {
            continue;
        }
        if let Some(code) = soundex_digit(up) {
            if last_code != Some(code) && out_len < 4 {
                out[out_len] = code;
                out_len += 1;
            }
            last_code = Some(code);
        } else {
            // A/E/I/O/U/Y separate adjacent consonants sharing the same Soundex digit.
            last_code = None;
        }
    }

    String::from_utf8(out.to_vec()).ok()
}

/// Evaluate `soundex <word>` with zero raw-word echo in the subtitle.
pub(in crate::apps_and_store::omniray_dev) fn eval_soundex(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let code = compute_soundex(arg)?;
    Some(OmniEvalResult {
        primary_output: code,
        subtitle: format!(
            "Soundex · {} {} -> 4 chars",
            arg.len(),
            if arg.len() == 1 { "letter" } else { "letters" }
        ),
        color: None,
    })
}

/// Encode `1..=32` ASCII letters (ignoring ASCII spaces) into 5x5 Polybius pairs (`I`/`J` -> `24`).
pub(super) fn polybius_encode(text: &str) -> Option<Vec<String>> {
    if text.is_empty() || text.len() > MAX_POLYBIUS_CHARS || has_control_or_bidi(text) {
        return None;
    }
    let mut pairs = Vec::with_capacity(text.len());
    for ch in text.chars() {
        if ch == ' ' {
            continue;
        }
        if !ch.is_ascii_alphabetic() {
            return None;
        }
        let up = ch.to_ascii_uppercase() as u8;
        let idx = if up >= b'J' { up - b'A' - 1 } else { up - b'A' };
        let row = idx / 5 + 1;
        let col = idx % 5 + 1;
        pairs.push(format!("{row}{col}"));
    }
    (!pairs.is_empty()).then_some(pairs)
}

/// Decode space-separated or even-length Polybius digit pairs strictly in `1..=5` (`24` -> `I`).
pub(super) fn polybius_decode(input: &str) -> Option<String> {
    if input.is_empty() || has_control_or_bidi(input) {
        return None;
    }
    let mut out = String::new();
    for chunk in input.split(' ') {
        if chunk.is_empty() {
            continue;
        }
        let raw = chunk.as_bytes();
        if !raw.len().is_multiple_of(2) {
            return None;
        }
        let mut i = 0usize;
        while i < raw.len() {
            let r = raw[i];
            let c = raw[i + 1];
            if !(b'1'..=b'5').contains(&r) || !(b'1'..=b'5').contains(&c) {
                return None;
            }
            if out.len() >= MAX_POLYBIUS_CHARS {
                return None;
            }
            let idx = usize::from((r - b'1') * 5 + (c - b'1'));
            out.push(char::from(POLYBIUS_CHARS[idx]));
            i += 2;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Evaluate `polybius enc <text>` or `polybius dec <digits>` with zero raw-text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_polybius(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let text = rest.trim();
        let pairs = polybius_encode(text)?;
        Some(OmniEvalResult {
            subtitle: format!(
                "Polybius · enc · {} {}",
                pairs.len(),
                if pairs.len() == 1 { "char" } else { "chars" }
            ),
            primary_output: pairs.join(" "),
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let digits = rest.trim();
        let decoded = polybius_decode(digits)?;
        Some(OmniEvalResult {
            subtitle: format!(
                "Polybius · dec · {} {}",
                decoded.len(),
                if decoded.len() == 1 { "pair" } else { "pairs" }
            ),
            primary_output: decoded,
            color: None,
        })
    } else {
        None
    }
}
