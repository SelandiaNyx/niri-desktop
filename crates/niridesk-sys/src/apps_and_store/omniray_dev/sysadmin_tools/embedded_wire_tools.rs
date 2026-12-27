//! Pure-Rust offline embedded & check-digit wire tools: Intel HEX record codec (`ihex`),
//! NMEA-0183 sentence XOR checksum codec (`nmea`), and ISO 7064 MOD-97-10 check digits (`mod97`).
//!
//! - **Owns**: `MAX_V43_TEXT_CHARS` (`512`), `eval_ihex`, `eval_nmea`, `eval_mod97` (plus crate-
//!   internal helpers `ihex_encode`, `ihex_decode`, `nmea_encode`, `nmea_decode`, `mod97_gen`,
//!   `mod97_check` for unit verification).
//!   - `ihex [enc|encode|dec|decode] <arg>`: Intel HEX record encoder/decoder. `enc` takes
//!     `<addr_hex> <data_hex>` (`addr` 1..=4 hex digits -> `u16`; `data` strips `' '`/`':'`,
//!     even 2..=510 hex digits = 1..=255 bytes) and emits a type `0x00` DATA record with two's-
//!     complement checksum. `dec` validates `:<hex>` (10..=520 even hex digits, `data.len() == ll`,
//!     `rtype <= 0x05`, wrapping byte sum `== 0`) and returns `"empty"` or uppercase hex data.
//!   - `nmea [enc|encode|dec|decode] <sentence>`: NMEA-0183 XOR checksum codec. `enc` strips
//!     optional leading `'$'`, validates `1..=120` printable ASCII `0x20..=0x7E` excluding
//!     `'$'`/`'*'`/`'!'`, starting with an ASCII letter and containing `','`, and emits
//!     `"${body}*{xor:02X}"`. `dec` validates leading `'$'`/`'!'`, single `'*'`, body rules, and
//!     2-hex-digit checksum.
//!   - `mod97 [gen|check] <digits>`: ISO 7064 MOD-97-10 streaming check-digit generator/validator
//!     (default `gen`). Strips internal `' '` and `'-'`; `gen` accepts `1..=64` ASCII digits and
//!     outputs `"{98 - rem:02}"`; `check` accepts `3..=66` ASCII digits and outputs
//!     `"VALID"` (`rem == 1`) or `"INVALID"`.
//! - **Does NOT own**: `wire_frame_tools.rs`, `iso_id_tools.rs`, network I/O, or GTK UI.
//! - **Safety**: Zero `unsafe`/`.unwrap()`/`.expect()`/panics. Checks controls, `\u{00A0}`, and
//!   the canonical 17 Bidi/invisible format chars BEFORE trimming. Zero raw payload echo in
//!   subtitles. Callers enforce `<cmd> <non-empty arg>` so bare words never hijack desktop search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Shared maximum character budget reference for v43 embedded wire tools.
pub const MAX_V43_TEXT_CHARS: usize = 512;

const MAX_IHEX_ADDR_DIGITS: usize = 4;
const MAX_IHEX_ENC_HEX_DIGITS: usize = MAX_V43_TEXT_CHARS - 2;
const MIN_IHEX_DEC_HEX_DIGITS: usize = 10;
const MAX_IHEX_DEC_HEX_DIGITS: usize = MAX_V43_TEXT_CHARS + 8;
const MAX_NMEA_BODY_BYTES: usize = 120;
const MAX_MOD97_GEN_DIGITS: usize = 64;
const MIN_MOD97_CHECK_DIGITS: usize = 3;
const MAX_MOD97_CHECK_DIGITS: usize = 66;

#[derive(Clone, Copy)]
enum CodecMode {
    Enc,
    Dec,
}

impl CodecMode {
    fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("enc") || token.eq_ignore_ascii_case("encode") {
            Some(Self::Enc)
        } else if token.eq_ignore_ascii_case("dec") || token.eq_ignore_ascii_case("decode") {
            Some(Self::Dec)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
enum Mod97Mode {
    Gen,
    Check,
}

impl Mod97Mode {
    fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("gen") {
            Some(Self::Gen)
        } else if token.eq_ignore_ascii_case("check") {
            Some(Self::Check)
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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn encode_hex_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0F)]));
    }
    out
}

fn parse_mode_and_arg(arg: &str) -> Option<(CodecMode, &str)> {
    if arg.is_empty() || has_forbidden_char(arg) || arg.trim().is_empty() {
        return None;
    }
    let trimmed_start = arg.trim_start_matches(' ');
    if let Some((first, rest)) = split_first_ws(trimmed_start)
        && let Some(explicit) = CodecMode::parse(first)
    {
        let payload = rest.trim_start_matches(' ');
        if payload.is_empty() {
            return None;
        }
        return Some((explicit, payload));
    }
    Some((CodecMode::Enc, trimmed_start))
}

fn parse_mod97_mode_and_arg(arg: &str) -> Option<(Mod97Mode, &str)> {
    if arg.is_empty() || has_forbidden_char(arg) || arg.trim().is_empty() {
        return None;
    }
    let trimmed_start = arg.trim_start_matches(' ');
    if let Some((first, rest)) = split_first_ws(trimmed_start)
        && let Some(explicit) = Mod97Mode::parse(first)
    {
        let payload = rest.trim_start_matches(' ');
        if payload.is_empty() {
            return None;
        }
        return Some((explicit, payload));
    }
    Some((Mod97Mode::Gen, trimmed_start))
}

fn ihex_record_type_name(rtype: u8) -> Option<&'static str> {
    match rtype {
        0x00 => Some("DATA"),
        0x01 => Some("EOF"),
        0x02 => Some("ESA"),
        0x03 => Some("SSA"),
        0x04 => Some("ELA"),
        0x05 => Some("SLA"),
        _ => None,
    }
}

/// Encode `<addr_hex> <data_hex>` as an Intel HEX type `0x00` DATA record.
/// Returns `(record, subtitle)`.
pub(super) fn ihex_encode(arg: &str) -> Option<(String, String)> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let trimmed = arg.trim_matches(' ');
    let space_idx = trimmed.find(' ')?;
    let addr_str = trimmed.get(..space_idx)?;
    let data_raw = trimmed.get(space_idx..)?.trim_start_matches(' ');
    if addr_str.is_empty()
        || addr_str.len() > MAX_IHEX_ADDR_DIGITS
        || !addr_str.bytes().all(|b| hex_nibble(b).is_some())
    {
        return None;
    }
    let addr = u16::from_str_radix(addr_str, 16).ok()?;
    let mut nibbles = Vec::with_capacity(data_raw.len());
    for b in data_raw.bytes() {
        if b == b' ' || b == b':' {
            continue;
        }
        nibbles.push(hex_nibble(b)?);
    }
    if nibbles.len() < 2
        || nibbles.len() > MAX_IHEX_ENC_HEX_DIGITS
        || !nibbles.len().is_multiple_of(2)
    {
        return None;
    }
    let mut data = Vec::with_capacity(nibbles.len() / 2);
    let mut i = 0usize;
    while i < nibbles.len() {
        let hi = *nibbles.get(i)?;
        let lo = *nibbles.get(i.checked_add(1)?)?;
        data.push((hi << 4) | lo);
        i = i.checked_add(2)?;
    }
    let len = u8::try_from(data.len()).ok()?;
    let addr_hi = (addr >> 8) as u8;
    let addr_lo = (addr & 0xFF) as u8;
    let data_sum = data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    let ck = len
        .wrapping_add(addr_hi)
        .wrapping_add(addr_lo)
        .wrapping_add(data_sum)
        .wrapping_neg();
    let data_upper = encode_hex_upper(&data);
    Some((
        format!(":{len:02X}{addr:04X}00{data_upper}{ck:02X}"),
        format!("IHEX · enc · 0x{addr:04X} · {len}B · ck=0x{ck:02X}"),
    ))
}

/// Decode and validate a single Intel HEX record (`:<hex>`).
/// Returns `(output, subtitle)`.
pub(super) fn ihex_decode(arg: &str) -> Option<(String, String)> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let trimmed = arg.trim_matches(' ');
    let hex = trimmed.strip_prefix(':')?;
    if !(MIN_IHEX_DEC_HEX_DIGITS..=MAX_IHEX_DEC_HEX_DIGITS).contains(&hex.len())
        || !hex.len().is_multiple_of(2)
    {
        return None;
    }
    let hex_bytes = hex.as_bytes();
    let mut bytes = Vec::with_capacity(hex_bytes.len() / 2);
    let mut i = 0usize;
    while i < hex_bytes.len() {
        let hi = hex_nibble(*hex_bytes.get(i)?)?;
        let lo = hex_nibble(*hex_bytes.get(i.checked_add(1)?)?)?;
        bytes.push((hi << 4) | lo);
        i = i.checked_add(2)?;
    }
    let ll = *bytes.first()?;
    let addr = u16::from_be_bytes([*bytes.get(1)?, *bytes.get(2)?]);
    let rtype = *bytes.get(3)?;
    let type_name = ihex_record_type_name(rtype)?;
    let data_end = bytes.len().checked_sub(1)?;
    let data = bytes.get(4..data_end)?;
    if data.len() != usize::from(ll) {
        return None;
    }
    let sum = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    if sum != 0 {
        return None;
    }
    let output = if data.is_empty() {
        "empty".to_owned()
    } else {
        encode_hex_upper(data)
    };
    Some((
        output,
        format!("IHEX · dec · {type_name} · 0x{addr:04X} · {ll}B · valid"),
    ))
}

/// Evaluate `ihex [enc|encode|dec|decode] <arg>` with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_ihex(arg: &str) -> Option<OmniEvalResult> {
    let (mode, payload) = parse_mode_and_arg(arg)?;
    let (output, subtitle) = match mode {
        CodecMode::Enc => ihex_encode(payload)?,
        CodecMode::Dec => ihex_decode(payload)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle,
        color: None,
    })
}

fn is_valid_nmea_body(body: &str) -> bool {
    let len = body.len();
    (1..=MAX_NMEA_BODY_BYTES).contains(&len)
        && body
            .bytes()
            .all(|b| (0x20..=0x7E).contains(&b) && b != b'$' && b != b'*' && b != b'!')
}

fn nmea_xor(body: &str) -> u8 {
    body.bytes().fold(0u8, |acc, b| acc ^ b)
}

/// Encode an NMEA-0183 sentence body with XOR checksum (`${body}*{xor:02X}`).
/// Returns `(sentence, subtitle)`.
pub(super) fn nmea_encode(arg: &str) -> Option<(String, String)> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let trimmed = arg.trim_matches(' ');
    let body = trimmed.strip_prefix('$').unwrap_or(trimmed);
    if !is_valid_nmea_body(body)
        || !body.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || !body.contains(',')
    {
        return None;
    }
    let xor = nmea_xor(body);
    Some((
        format!("${body}*{xor:02X}"),
        format!("NMEA · enc · {}B · XOR=0x{xor:02X}", body.len()),
    ))
}

/// Decode and verify an NMEA-0183 sentence (`$`/`!` prefix, single `*`, 2 hex checksum digits).
/// Returns `(output, subtitle)`.
pub(super) fn nmea_decode(arg: &str) -> Option<(String, String)> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let trimmed = arg.trim_matches(' ');
    let rest = trimmed
        .strip_prefix('$')
        .or_else(|| trimmed.strip_prefix('!'))?;
    let (body, ck_hex) = rest.split_once('*')?;
    if !is_valid_nmea_body(body) || ck_hex.len() != 2 {
        return None;
    }
    let ck_bytes = ck_hex.as_bytes();
    let given = (hex_nibble(*ck_bytes.first()?)? << 4) | hex_nibble(*ck_bytes.get(1)?)?;
    let calc = nmea_xor(body);
    let output = if calc == given {
        format!("VALID · 0x{calc:02X}")
    } else {
        format!("INVALID · want 0x{calc:02X}")
    };
    Some((
        output,
        format!(
            "NMEA · dec · {}B · got=0x{given:02X} · calc=0x{calc:02X}",
            body.len()
        ),
    ))
}

/// Evaluate `nmea [enc|encode|dec|decode] <sentence>` with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_nmea(arg: &str) -> Option<OmniEvalResult> {
    let (mode, payload) = parse_mode_and_arg(arg)?;
    let (output, subtitle) = match mode {
        CodecMode::Enc => nmea_encode(payload)?,
        CodecMode::Dec => nmea_decode(payload)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle,
        color: None,
    })
}

fn parse_mod97_digits(arg: &str) -> Option<Vec<u8>> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let trimmed = arg.trim_matches(' ');
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.ends_with('-') {
        return None;
    }
    let mut digits = Vec::with_capacity(trimmed.len());
    for b in trimmed.bytes() {
        if b == b' ' || b == b'-' {
            continue;
        }
        if !b.is_ascii_digit() {
            return None;
        }
        digits.push(b - b'0');
    }
    Some(digits)
}

fn mod97_stream(digits: &[u8]) -> u16 {
    digits
        .iter()
        .fold(0u16, |rem, &d| (rem * 10 + u16::from(d)) % 97)
}

/// Generate the 2-digit ISO 7064 MOD-97-10 check digits for `1..=64` ASCII digits.
/// Returns `(output, subtitle)`.
pub(super) fn mod97_gen(arg: &str) -> Option<(String, String)> {
    let digits = parse_mod97_digits(arg)?;
    let n = digits.len();
    if !(1..=MAX_MOD97_GEN_DIGITS).contains(&n) {
        return None;
    }
    let rem_base = mod97_stream(&digits);
    let rem = (rem_base * 100) % 97;
    let cd = 98u16.checked_sub(rem)?;
    let full = n.checked_add(2)?;
    Some((
        format!("{cd:02}"),
        format!("MOD97 · gen · {n} digits · full={full} digits"),
    ))
}

/// Validate `3..=66` ASCII digits using ISO 7064 MOD-97-10 (`rem == 1` -> `VALID`).
/// Returns `(output, subtitle)`.
pub(super) fn mod97_check(arg: &str) -> Option<(String, String)> {
    let digits = parse_mod97_digits(arg)?;
    let n = digits.len();
    if !(MIN_MOD97_CHECK_DIGITS..=MAX_MOD97_CHECK_DIGITS).contains(&n) {
        return None;
    }
    let rem = mod97_stream(&digits);
    let output = if rem == 1 { "VALID" } else { "INVALID" }.to_owned();
    Some((output, format!("MOD97 · check · {n} digits · rem={rem}")))
}

/// Evaluate `mod97 [gen|check] <digits>` (default `gen`) with zero raw payload echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_mod97(arg: &str) -> Option<OmniEvalResult> {
    let (mode, payload) = parse_mod97_mode_and_arg(arg)?;
    let (output, subtitle) = match mode {
        Mod97Mode::Gen => mod97_gen(payload)?,
        Mod97Mode::Check => mod97_check(payload)?,
    };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle,
        color: None,
    })
}
