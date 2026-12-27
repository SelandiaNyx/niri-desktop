//! Pure-Rust offline wire-frame & integrity codec tools: ASCII Run-Length Encoding (`rle`),
//! BitTorrent Bencode scalar/string framing (`bencode`), and Longitudinal Redundancy Check (`lrc`).
//!
//! - **Owns**: `MAX_V42_TEXT_CHARS` (`512`), `eval_rle`, `eval_bencode`, `eval_lrc` (plus crate-
//!   internal helpers `rle_encode`, `rle_decode`, `bencode_encode`, `bencode_decode`, `lrc_bytes`
//!   for unit verification).
//!   - `rle [enc|encode|dec|decode] <text>`: strict ASCII-letter Run-Length Encoding. `enc`
//!     requires non-empty `<= 512` ASCII letters `A..=Z`/`a..=z` and emits `"{count}{ch}"` (even
//!     for `1`). `dec` trims outer ASCII `' '` only, parses `<count><ascii_letter>` repeats with
//!     1..=3 ASCII digits, no leading `'0'`, value `1..=512`, and total expanded length `<= 512`.
//!     Subtitle: `RLE · {enc|dec} · {runs} {run|runs} · {in_chars} -> {out_chars}`.
//!   - `bencode [enc|encode|dec|decode] <arg>`: BitTorrent Bencode integer/byte-string codec.
//!     `enc` encodes strict canonical signed `i64` as `"i{n}e"` (`Bencode · enc · int`), else
//!     non-empty `<= 512` chars as `"{arg.len()}:{arg}"` (`Bencode · enc · {n}B str`). `dec` trims
//!     outer ASCII `' '` only and accepts `i<canonical_i64>e` or `<len>:<payload>` (1..=4 ASCII
//!     digits, no leading `'0'`, `len >= 1`, exact UTF-8 byte length).
//!   - `lrc [text|hex] <payload>`: two's-complement 8-bit Longitudinal Redundancy Check (default
//!     `text`) with parallel XOR BCC. Output: `0x{lrc:02X}`. Subtitle:
//!     `LRC · {n}B · dec={lrc} · XOR=0x{bcc:02X}`.
//! - **Does NOT own**: `wire_text_tools.rs`, `grid_cipher_tools.rs`, network I/O, or GTK UI.
//! - **Safety**: Zero `unsafe`/`.unwrap()`/`.expect()`/panics. Checks controls, `\u{00A0}`, and
//!   the canonical 17 Bidi/invisible format chars BEFORE trimming. Zero raw payload echo in
//!   subtitles. Callers enforce `<cmd> <non-empty arg>` so bare words never hijack desktop search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Shared maximum character length accepted by v42 wire-frame commands (`rle`, `bencode`, `lrc`).
pub const MAX_V42_TEXT_CHARS: usize = 512;

const MAX_RLE_COUNT_DIGITS: usize = 3;
const MAX_BENCODE_LEN_DIGITS: usize = 4;
const MAX_LRC_HEX_DIGITS: usize = MAX_V42_TEXT_CHARS * 2;

#[derive(Clone, Copy)]
enum WireFrameMode {
    Enc,
    Dec,
}

impl WireFrameMode {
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

#[derive(Clone, Copy)]
enum LrcMode {
    Text,
    Hex,
}

impl LrcMode {
    fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("text") {
            Some(Self::Text)
        } else if token.eq_ignore_ascii_case("hex") {
            Some(Self::Hex)
        } else {
            None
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
/// stripping ASCII `' '` separator spaces). Bare mode words default to `Enc` on the literal word;
/// a mode followed solely by whitespace returns `None`.
fn parse_mode_and_text(arg: &str) -> Option<(WireFrameMode, &str)> {
    if arg.is_empty() || has_forbidden_char(arg) || arg.trim().is_empty() {
        return None;
    }
    let trimmed_start = arg.trim_start_matches(' ');
    if let Some((first, rest)) = split_first_ws(trimmed_start)
        && let Some(explicit) = WireFrameMode::parse(first)
    {
        let payload = rest.trim_start_matches(' ');
        if payload.is_empty() {
            return None;
        }
        return Some((explicit, payload));
    }
    Some((WireFrameMode::Enc, trimmed_start))
}

/// Parse optional leading `text`/`hex` mode token for `lrc`, defaulting to `Text`.
fn parse_lrc_mode_and_payload(arg: &str) -> Option<(LrcMode, &str)> {
    if arg.is_empty() || has_forbidden_char(arg) || arg.trim().is_empty() {
        return None;
    }
    let trimmed_start = arg.trim_start_matches(' ');
    if let Some((first, rest)) = split_first_ws(trimmed_start)
        && let Some(explicit) = LrcMode::parse(first)
    {
        let payload = rest.trim_start_matches(' ');
        if payload.is_empty() {
            return None;
        }
        return Some((explicit, payload));
    }
    Some((LrcMode::Text, trimmed_start))
}

/// Parse a strict canonical signed `i64`: no leading `'0'` (except `"0"`), no `"-0"`, no `"+"`.
fn parse_canonical_i64(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    if s == "0" {
        return Some(0);
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i64>().ok()
}

/// Encode strict ASCII letters (`A..=Z`/`a..=z`) using Run-Length Encoding (`{count}{ch}`).
/// Returns `(encoded, runs, in_chars, out_chars)`.
pub(super) fn rle_encode(text: &str) -> Option<(String, usize, usize, usize)> {
    if text.is_empty() || has_forbidden_char(text) {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() > MAX_V42_TEXT_CHARS || !bytes.iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    let mut runs = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = *bytes.get(i)?;
        let mut count = 1usize;
        while let Some(&next) = bytes.get(i.checked_add(count)?) {
            if next == ch {
                count = count.checked_add(1)?;
            } else {
                break;
            }
        }
        out.push_str(&count.to_string());
        out.push(char::from(ch));
        runs = runs.checked_add(1)?;
        i = i.checked_add(count)?;
    }
    let out_chars = out.len();
    Some((out, runs, bytes.len(), out_chars))
}

/// Decode `<count><ascii_letter>` RLE runs with strict count bounds (`1..=512`, no leading `'0'`).
/// Returns `(decoded, runs, in_chars, out_chars)`.
pub(super) fn rle_decode(text: &str) -> Option<(String, usize, usize, usize)> {
    if text.is_empty() || has_forbidden_char(text) {
        return None;
    }
    let trimmed = text.trim_matches(' ');
    if trimmed.is_empty() || trimmed.len() > MAX_V42_TEXT_CHARS {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut out = String::new();
    let mut runs = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let mut digit_end = i;
        while let Some(&b) = bytes.get(digit_end) {
            if b.is_ascii_digit() {
                digit_end = digit_end.checked_add(1)?;
            } else {
                break;
            }
        }
        let digit_len = digit_end.checked_sub(i)?;
        if !(1..=MAX_RLE_COUNT_DIGITS).contains(&digit_len) {
            return None;
        }
        let count_bytes = bytes.get(i..digit_end)?;
        if count_bytes.first() == Some(&b'0') {
            return None;
        }
        let count_str = std::str::from_utf8(count_bytes).ok()?;
        let count = count_str.parse::<usize>().ok()?;
        if !(1..=MAX_V42_TEXT_CHARS).contains(&count) {
            return None;
        }
        let letter = *bytes.get(digit_end)?;
        if !letter.is_ascii_alphabetic() {
            return None;
        }
        if out.len().checked_add(count)? > MAX_V42_TEXT_CHARS {
            return None;
        }
        for _ in 0..count {
            out.push(char::from(letter));
        }
        runs = runs.checked_add(1)?;
        i = digit_end.checked_add(1)?;
    }
    let out_chars = out.len();
    (runs > 0).then_some((out, runs, bytes.len(), out_chars))
}

/// Evaluate `rle [enc|encode|dec|decode] <text>` with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_rle(arg: &str) -> Option<OmniEvalResult> {
    let (mode, text) = parse_mode_and_text(arg)?;
    let (output, runs, in_chars, out_chars) = match mode {
        WireFrameMode::Enc => rle_encode(text)?,
        WireFrameMode::Dec => rle_decode(text)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "RLE · {} · {runs} {} · {in_chars} -> {out_chars}",
            mode.label(),
            pluralize(runs, "run", "runs")
        ),
        color: None,
    })
}

/// Encode a canonical signed `i64` as `i{n}e` or a non-empty UTF-8 string as `{byte_len}:{arg}`.
/// Returns `(encoded, subtitle)`.
pub(super) fn bencode_encode(arg: &str) -> Option<(String, String)> {
    if arg.is_empty() || has_forbidden_char(arg) || arg.chars().count() > MAX_V42_TEXT_CHARS {
        return None;
    }
    if let Some(n) = parse_canonical_i64(arg) {
        return Some((format!("i{n}e"), "Bencode · enc · int".to_owned()));
    }
    let byte_len = arg.len();
    Some((
        format!("{byte_len}:{arg}"),
        format!("Bencode · enc · {byte_len}B str"),
    ))
}

/// Decode a Bencode integer (`i<canonical_i64>e`) or UTF-8 byte string (`<len>:<payload>`).
/// Returns `(decoded, subtitle)`.
pub(super) fn bencode_decode(arg: &str) -> Option<(String, String)> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let trimmed = arg.trim_matches(' ');
    if trimmed.is_empty() || trimmed.chars().count() > MAX_V42_TEXT_CHARS {
        return None;
    }
    if let Some(inner) = trimmed.strip_prefix('i').and_then(|s| s.strip_suffix('e')) {
        let n = parse_canonical_i64(inner)?;
        return Some((n.to_string(), "Bencode · dec · int".to_owned()));
    }
    let (len_str, payload) = trimmed.split_once(':')?;
    // Strict positive decimal prefix: 1..=4 ASCII digits, no leading '0' (rejects "0", "05").
    if !(1..=MAX_BENCODE_LEN_DIGITS).contains(&len_str.len())
        || len_str.starts_with('0')
        || !len_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let declared_len = len_str.parse::<usize>().ok()?;
    if declared_len == 0 || payload.len() != declared_len {
        return None;
    }
    Some((
        payload.to_owned(),
        format!("Bencode · dec · {declared_len}B str"),
    ))
}

/// Evaluate `bencode [enc|encode|dec|decode] <arg>` with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_bencode(arg: &str) -> Option<OmniEvalResult> {
    let (mode, text) = parse_mode_and_text(arg)?;
    let (output, subtitle) = match mode {
        WireFrameMode::Enc => bencode_encode(text)?,
        WireFrameMode::Dec => bencode_decode(text)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle,
        color: None,
    })
}

/// Compute two's-complement 8-bit LRC and parallel XOR BCC over `bytes`.
/// Returns `(lrc, bcc)`.
pub(super) fn lrc_bytes(bytes: &[u8]) -> (u8, u8) {
    let lrc = bytes
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b))
        .wrapping_neg();
    let bcc = bytes.iter().fold(0u8, |acc, &b| acc ^ b);
    (lrc, bcc)
}

fn decode_lrc_hex(raw: &str) -> Option<Vec<u8>> {
    if raw.is_empty() || has_forbidden_char(raw) {
        return None;
    }
    let trimmed = raw.trim_matches(' ');
    if trimmed.is_empty() {
        return None;
    }
    let mut digits = Vec::with_capacity(trimmed.len());
    for b in trimmed.bytes() {
        if b == b' ' || b == b':' {
            continue;
        }
        digits.push(hex_nibble(b)?);
    }
    if digits.is_empty() || !digits.len().is_multiple_of(2) || digits.len() > MAX_LRC_HEX_DIGITS {
        return None;
    }
    let mut out = Vec::with_capacity(digits.len() / 2);
    let mut i = 0usize;
    while i < digits.len() {
        let hi = *digits.get(i)?;
        let lo = *digits.get(i.checked_add(1)?)?;
        out.push((hi << 4) | lo);
        i = i.checked_add(2)?;
    }
    Some(out)
}

/// Evaluate `lrc [text|hex] <payload>` (default `text`) with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_lrc(arg: &str) -> Option<OmniEvalResult> {
    let (mode, payload) = parse_lrc_mode_and_payload(arg)?;
    let owned_bytes;
    let bytes = match mode {
        LrcMode::Text => {
            if payload.is_empty()
                || has_forbidden_char(payload)
                || payload.chars().count() > MAX_V42_TEXT_CHARS
            {
                return None;
            }
            payload.as_bytes()
        }
        LrcMode::Hex => {
            owned_bytes = decode_lrc_hex(payload)?;
            owned_bytes.as_slice()
        }
    };
    let (lrc, bcc) = lrc_bytes(bytes);
    Some(OmniEvalResult {
        primary_output: format!("0x{lrc:02X}"),
        subtitle: format!("LRC · {}B · dec={lrc} · XOR=0x{bcc:02X}", bytes.len()),
        color: None,
    })
}
