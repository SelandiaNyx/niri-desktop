//! Pure-Rust offline wire-text & index codec tools: RFC 2045 Quoted-Printable (`qp`),
//! DJB Netstring (`netstr`), and A=1..Z=26 letter-index cipher (`a1z26`).
//!
//! - **Owns**: `MAX_V41_TEXT_CHARS` (`512`), `eval_qp`, `eval_netstr`, `eval_a1z26` (plus crate-
//!   internal helpers `qp_encode`, `qp_decode`, `netstr_encode`, `netstr_decode`, `a1z26_encode`,
//!   `a1z26_decode` for unit verification).
//!   - `qp [enc|encode|dec|decode] <text>`: single-line UTF-8 RFC 2045 Quoted-Printable (no 76-col
//!     wrapping). `enc` keeps `0x21..=0x7E` except `b'='` literal and keeps `b' '` literal except
//!     the final byte (`=20`); all other bytes encode as uppercase `={:02X}`. `dec` trims outer
//!     ASCII `' '` only, requires `<= 512` chars in `0x20..=0x7E`, decodes case-insensitive `=XX`,
//!     validates UTF-8, and rejects empty output or forbidden chars. Subtitle:
//!     `QP · {enc|dec} · {in_bytes}B -> {out_bytes}B`.
//!   - `netstr [enc|encode|dec|decode] <text>`: DJB Netstring `<byte_len>:<payload>,`. `enc` emits
//!     exact UTF-8 byte length; `dec` trims outer ASCII `' '` only, requires 1..=4 ASCII digits
//!     with no leading `'0'`, `declared_len >= 1`, trailing `','`, and exact UTF-8 byte length.
//!     Subtitle: `Netstring · {enc|dec} · {n}B`.
//!   - `a1z26 [enc|encode|dec|decode] <text>`: A=1..Z=26 letter-index cipher. `enc` splits on
//!     ASCII `' '` (skipping empty / 0-letter segments), extracts ASCII `A..=Z`/`a..=z`, joins
//!     within word by `'-'` and words by `' '`. `dec` trims outer ASCII `' '` only, splits on
//!     ASCII `' '` and `'-'`, requires strict 1..=2 digit ints in `1..=26` with no leading `'0'`
//!     and no empty segments, emits uppercase words. Subtitle:
//!     `A1Z26 · {enc|dec} · {total_letters} {letter|letters}`.
//! - **Does NOT own**: `grid_cipher_tools.rs`, `encoding_tools.rs`, network I/O, or GTK UI.
//! - **Safety**: Zero `unsafe`/`.unwrap()`/`.expect()`/panics. Checks controls, `\u{00A0}`, and
//!   the canonical 17 Bidi/invisible format chars BEFORE trimming (and again on `qp dec` output).
//!   Zero raw payload echo in subtitles. Callers enforce `<cmd> <non-empty arg>` so bare words
//!   never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Shared maximum character length accepted by v41 wire-text commands (`qp`, `netstr`, `a1z26`).
pub const MAX_V41_TEXT_CHARS: usize = 512;

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
const MAX_NETSTR_DIGITS: usize = 4;

#[derive(Clone, Copy)]
enum WireTextMode {
    Enc,
    Dec,
}

impl WireTextMode {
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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse optional leading mode token (`enc`/`encode`/`dec`/`decode`, case-insensitive).
///
/// The mode token is consumed only when followed by whitespace and a non-empty payload (after
/// stripping ASCII `' '` separator spaces). Bare mode words like `"enc"` or `"dec"` default to
/// `Enc` on the literal word; a mode followed solely by whitespace (e.g. `"enc   "`) returns
/// `None` so an incomplete command does not flash encoded mode text.
fn parse_mode_and_text(arg: &str) -> Option<(WireTextMode, &str)> {
    if arg.is_empty() || has_forbidden_char(arg) || arg.trim().is_empty() {
        return None;
    }
    let trimmed_start = arg.trim_start_matches(' ');
    if let Some((first, rest)) = split_first_ws(trimmed_start)
        && let Some(explicit) = WireTextMode::parse(first)
    {
        let payload = rest.trim_start_matches(' ');
        if payload.is_empty() {
            return None;
        }
        return Some((explicit, payload));
    }
    Some((WireTextMode::Enc, trimmed_start))
}

/// Encode UTF-8 text as single-line RFC 2045 Quoted-Printable (no 76-column soft line breaks).
/// Returns `(encoded, in_bytes, out_bytes)`.
pub(super) fn qp_encode(text: &str) -> Option<(String, usize, usize)> {
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_V41_TEXT_CHARS {
        return None;
    }
    let bytes = text.as_bytes();
    let in_bytes = bytes.len();
    let mut out = String::with_capacity(in_bytes);
    for (i, &b) in bytes.iter().enumerate() {
        if (0x21..=0x7E).contains(&b) && b != b'=' {
            out.push(char::from(b));
        } else if b == b' ' && i + 1 < in_bytes {
            out.push(' ');
        } else {
            out.push('=');
            out.push(char::from(*HEX_UPPER.get(usize::from(b >> 4))?));
            out.push(char::from(*HEX_UPPER.get(usize::from(b & 0x0F))?));
        }
    }
    let out_bytes = out.len();
    Some((out, in_bytes, out_bytes))
}

/// Decode single-line RFC 2045 Quoted-Printable into non-empty sanitized UTF-8 text.
/// Returns `(decoded, in_bytes, out_bytes)`.
pub(super) fn qp_decode(text: &str) -> Option<(String, usize, usize)> {
    if text.is_empty() || has_forbidden_char(text) {
        return None;
    }
    let trimmed = text.trim_matches(' ');
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_V41_TEXT_CHARS
        || !trimmed.bytes().all(|b| (0x20..=0x7E).contains(&b))
    {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let in_bytes = bytes.len();
    let mut raw = Vec::with_capacity(in_bytes);
    let mut i = 0usize;
    while i < in_bytes {
        let b = *bytes.get(i)?;
        if b == b'=' {
            let hi = hex_nibble(*bytes.get(i.checked_add(1)?)?)?;
            let lo = hex_nibble(*bytes.get(i.checked_add(2)?)?)?;
            raw.push((hi << 4) | lo);
            i = i.checked_add(3)?;
        } else {
            raw.push(b);
            i = i.checked_add(1)?;
        }
    }
    let decoded = String::from_utf8(raw).ok()?;
    if decoded.is_empty() || has_forbidden_char(&decoded) {
        return None;
    }
    let out_bytes = decoded.len();
    Some((decoded, in_bytes, out_bytes))
}

/// Evaluate `qp [enc|encode|dec|decode] <text>` with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_qp(arg: &str) -> Option<OmniEvalResult> {
    let (mode, text) = parse_mode_and_text(arg)?;
    let (output, in_bytes, out_bytes) = match mode {
        WireTextMode::Enc => qp_encode(text)?,
        WireTextMode::Dec => qp_decode(text)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!("QP · {} · {in_bytes}B -> {out_bytes}B", mode.label()),
        color: None,
    })
}

/// Encode UTF-8 text as a DJB Netstring `<byte_len>:<payload>,`.
/// Returns `(netstring, byte_len)`.
pub(super) fn netstr_encode(text: &str) -> Option<(String, usize)> {
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_V41_TEXT_CHARS {
        return None;
    }
    let byte_len = text.len();
    Some((format!("{byte_len}:{text},"), byte_len))
}

/// Decode a DJB Netstring `<byte_len>:<payload>,` with strict length validation.
/// Returns `(payload, declared_len)`.
pub(super) fn netstr_decode(text: &str) -> Option<(String, usize)> {
    if text.is_empty() || has_forbidden_char(text) {
        return None;
    }
    let trimmed = text.trim_matches(' ');
    if trimmed.is_empty() || trimmed.chars().count() > MAX_V41_TEXT_CHARS {
        return None;
    }
    let (len_str, rest) = trimmed.split_once(':')?;
    // Strict positive decimal prefix: 1..=4 ASCII digits, no leading '0' (rejects "0", "05").
    if !(1..=MAX_NETSTR_DIGITS).contains(&len_str.len())
        || len_str.starts_with('0')
        || !len_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let declared_len = len_str.parse::<usize>().ok()?;
    if declared_len == 0 {
        return None;
    }
    let payload = rest.strip_suffix(',')?;
    if payload.len() != declared_len {
        return None;
    }
    Some((payload.to_owned(), declared_len))
}

/// Evaluate `netstr [enc|encode|dec|decode] <text>` with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_netstr(arg: &str) -> Option<OmniEvalResult> {
    let (mode, text) = parse_mode_and_text(arg)?;
    let (output, byte_len) = match mode {
        WireTextMode::Enc => netstr_encode(text)?,
        WireTextMode::Dec => netstr_decode(text)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!("Netstring · {} · {byte_len}B", mode.label()),
        color: None,
    })
}

/// Encode ASCII letters as `A=1..Z=26` indices joined by `'-'` per word and `' '` between words.
/// Returns `(encoded, total_letters)`.
pub(super) fn a1z26_encode(text: &str) -> Option<(String, usize)> {
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_V41_TEXT_CHARS {
        return None;
    }
    let mut words = Vec::new();
    let mut total_letters = 0usize;
    for raw_word in text.split(' ') {
        if raw_word.is_empty() {
            continue;
        }
        let mut word_out = String::new();
        for ch in raw_word.chars() {
            if !ch.is_ascii_alphabetic() {
                continue;
            }
            let byte = u8::try_from(u32::from(ch)).ok()?.to_ascii_uppercase();
            let idx = byte.checked_sub(b'A')?.checked_add(1)?;
            if !word_out.is_empty() {
                word_out.push('-');
            }
            if idx >= 10 {
                word_out.push(char::from(b'0' + (idx / 10)));
            }
            word_out.push(char::from(b'0' + (idx % 10)));
            total_letters = total_letters.checked_add(1)?;
        }
        if !word_out.is_empty() {
            words.push(word_out);
        }
    }
    (total_letters > 0).then(|| (words.join(" "), total_letters))
}

/// Decode `A=1..Z=26` letter-index words into uppercase ASCII text.
/// Returns `(decoded, total_letters)`.
pub(super) fn a1z26_decode(text: &str) -> Option<(String, usize)> {
    if text.is_empty() || has_forbidden_char(text) {
        return None;
    }
    let trimmed = text.trim_matches(' ');
    if trimmed.is_empty() || trimmed.chars().count() > MAX_V41_TEXT_CHARS {
        return None;
    }
    let mut words = Vec::new();
    let mut total_letters = 0usize;
    for raw_word in trimmed.split(' ') {
        if raw_word.is_empty() {
            continue;
        }
        let mut decoded_word = String::new();
        for seg in raw_word.split('-') {
            // Strict 1..=2 ASCII digits, no leading '0', value 1..=26, no empty segments.
            if !(1..=2).contains(&seg.len())
                || seg.starts_with('0')
                || !seg.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let num = seg.parse::<u8>().ok()?;
            if !(1..=26).contains(&num) {
                return None;
            }
            let letter = b'A'.checked_add(num.checked_sub(1)?)?;
            decoded_word.push(char::from(letter));
            total_letters = total_letters.checked_add(1)?;
        }
        if !decoded_word.is_empty() {
            words.push(decoded_word);
        }
    }
    (total_letters > 0).then(|| (words.join(" "), total_letters))
}

/// Evaluate `a1z26 [enc|encode|dec|decode] <text>` with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_a1z26(arg: &str) -> Option<OmniEvalResult> {
    let (mode, text) = parse_mode_and_text(arg)?;
    let (output, total_letters) = match mode {
        WireTextMode::Enc => a1z26_encode(text)?,
        WireTextMode::Dec => a1z26_decode(text)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "A1Z26 · {} · {total_letters} {}",
            mode.label(),
            pluralize(total_letters, "letter", "letters")
        ),
        color: None,
    })
}
