//! Pure-Rust offline address checksum & phonetic alphabet tools: BIP-173/350 Bech32/Bech32m
//! (`bech32`), Bitcoin Base58Check (`b58c`), and NATO/ICAO phonetic alphabet (`nato`) for
//! Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_bech32` (`bech32 <addr>`): BIP-173 Bech32 (const `1`) and BIP-350 Bech32m (const
//!     `0x2BC830A3`) checksum verifier/inspector. Enforces length `<= 90` chars, strictly
//!     single-case ASCII `33..=126`, last `'1'` separator with `hrp >= 1` byte and `data >= 6`
//!     chars from `qpzry9x8gf2tvdw0s3jn54khce6mua7l`. Outputs `valid (Bech32)`, `valid (Bech32m)`,
//!     or `invalid checksum` without echoing the payload in the subtitle.
//!   - `eval_b58c` (`b58c enc <0xHEX>` | `b58c dec <base58>`): Base58Check codec reusing
//!     workspace `ring::digest::SHA256` (double SHA-256 4-byte checksum) and
//!     `math_crypto_tools::{b58_encode, b58_decode}`. Bounded to `1..=256` raw payload bytes and
//!     `<= 360` encoded Base58 characters. Preserves leading `0x00` bytes as `'1'`.
//!   - `eval_nato` (`nato <text>`): NATO/ICAO phonetic encoder over ASCII alphanumeric characters,
//!     spaces, hyphens (`Dash`), and dots (`Dot`), bounded to `<= 32` characters. Emits
//!     space-separated words (`Alpha..Zulu`, `Zero..Nine`, `Dash`, `Dot`) with zero raw-text echo.
//! - **Explicitly does NOT own**: Plain Base58 (`math_crypto_tools.rs`), SHA-256 digest command
//!   (`core_tools.rs`), RFC 4648/9285 codecs (`rfc_codec_tools.rs`), network calls, or UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero `.chunks_exact()`, zero panics.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Strictly ASCII-safe `·` subtitles with zero raw-text echo; callers enforce `<cmd> <arg>`.

use ring::digest::{SHA256, digest};

use super::math_crypto_tools::{b58_decode, b58_encode};
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_BECH32_LEN: usize = 90;
const MIN_BECH32_DATA_LEN: usize = 6;
const BECH32_CONST: u32 = 1;
const BECH32M_CONST: u32 = 0x2BC8_30A3;
// BIP-173 BCH generator coefficients over GF(32).
const BECH32_GEN: [u32; 5] = [0x3B6A_57B2, 0x2650_8E6D, 0x1EA1_19FA, 0x3D42_33DD, 0x2A14_62B3];
const BECH32_CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

const MAX_B58C_RAW_BYTES: usize = 256;
// 256 raw bytes + 4-byte checksum = 260 bytes; worst-case Base58 length is 355 <= 360 chars.
const MAX_B58C_ENC_CHARS: usize = 360;
const B58C_CHECKSUM_LEN: usize = 4;

const MAX_NATO_CHARS: usize = 32;
const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

/// Verification outcome for a syntactically valid BIP-173 / BIP-350 Bech32 string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bech32Status {
    Bech32,
    Bech32m,
    InvalidChecksum,
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn split_first_ws(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let (head, tail) = (&input[..idx], &input[idx + ch.len_utf8()..]);
    (!head.is_empty() && !tail.is_empty()).then_some((head, tail))
}

fn single_dec_token(rest: &str) -> Option<&str> {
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

fn parse_even_hex_bytes(hex: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let raw = hex.as_bytes();
    if raw.is_empty() || !raw.len().is_multiple_of(2) || raw.len() / 2 > max_bytes {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    let mut i = 0usize;
    while i < raw.len() {
        out.push((hex_nibble(raw[i])? << 4) | hex_nibble(raw[i + 1])?);
        i += 2;
    }
    Some(out)
}

fn encode_hex_upper(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(char::from(HEX_UPPER[usize::from(b >> 4)]));
        out.push(char::from(HEX_UPPER[usize::from(b & 0x0F)]));
    }
    out
}

fn bech32_polymod_step(chk: u32, val: u8) -> u32 {
    let top = chk >> 25;
    let mut next = ((chk & 0x01FF_FFFF) << 5) ^ u32::from(val);
    for (i, &coeff) in BECH32_GEN.iter().enumerate() {
        if ((top >> i) & 1) != 0 {
            next ^= coeff;
        }
    }
    next
}

fn bech32_data_value(lower_byte: u8) -> Option<u8> {
    BECH32_CHARSET.iter().position(|&c| c == lower_byte).map(|idx| idx as u8)
}

/// Validate structure and verify BIP-173 (Bech32) / BIP-350 (Bech32m) checksum.
/// Returns `Some((status, hrp_len, data_len))` for syntactically valid inputs (`<= 90` chars,
/// single-case ASCII `33..=126`, last `'1'` separator, `hrp >= 1`, `data >= 6` valid chars).
pub(super) fn inspect_bech32(input: &str) -> Option<(Bech32Status, usize, usize)> {
    let raw = input.as_bytes();
    if raw.is_empty() || raw.len() > MAX_BECH32_LEN {
        return None;
    }
    let (mut has_lower, mut has_upper) = (false, false);
    for &b in raw {
        if !(33..=126).contains(&b) {
            return None;
        }
        has_lower |= b.is_ascii_lowercase();
        has_upper |= b.is_ascii_uppercase();
    }
    // BIP-173 strictly forbids mixed-case strings.
    if has_lower && has_upper {
        return None;
    }
    let sep = raw.iter().rposition(|&b| b == b'1')?;
    if sep == 0 {
        return None;
    }
    let hrp = &raw[..sep];
    let data = &raw[sep + 1..];
    if data.len() < MIN_BECH32_DATA_LEN {
        return None;
    }

    // Stream `hrp_expand(hrp) || data` directly into polymod without intermediate allocation.
    let mut chk = 1u32;
    for &b in hrp {
        chk = bech32_polymod_step(chk, b.to_ascii_lowercase() >> 5);
    }
    chk = bech32_polymod_step(chk, 0);
    for &b in hrp {
        chk = bech32_polymod_step(chk, b.to_ascii_lowercase() & 0x1F);
    }
    for &b in data {
        chk = bech32_polymod_step(chk, bech32_data_value(b.to_ascii_lowercase())?);
    }

    let status = match chk {
        BECH32_CONST => Bech32Status::Bech32,
        BECH32M_CONST => Bech32Status::Bech32m,
        _ => Bech32Status::InvalidChecksum,
    };
    Some((status, hrp.len(), data.len()))
}

/// Evaluate `bech32 <addr>` returning `valid (Bech32)`, `valid (Bech32m)`, or `invalid checksum`.
pub(in crate::apps_and_store::omniray_dev) fn eval_bech32(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (status, hrp_len, data_len) = inspect_bech32(arg)?;
    let primary_output = match status {
        Bech32Status::Bech32 => "valid (Bech32)",
        Bech32Status::Bech32m => "valid (Bech32m)",
        Bech32Status::InvalidChecksum => "invalid checksum",
    };
    Some(OmniEvalResult {
        primary_output: primary_output.to_string(),
        subtitle: format!("Bech32 · hrp={hrp_len}B · {data_len} chars"),
        color: None,
    })
}

fn sha256d_checksum(payload: &[u8]) -> [u8; B58C_CHECKSUM_LEN] {
    let first = digest(&SHA256, payload);
    let second = digest(&SHA256, first.as_ref());
    let mut sum = [0u8; B58C_CHECKSUM_LEN];
    let src = second.as_ref();
    sum[0] = src[0];
    sum[1] = src[1];
    sum[2] = src[2];
    sum[3] = src[3];
    sum
}

/// Encode `1..=256` payload bytes with Base58Check (appending first 4 bytes of SHA256(SHA256)).
pub(super) fn b58c_encode(payload: &[u8]) -> Option<String> {
    if payload.is_empty() || payload.len() > MAX_B58C_RAW_BYTES {
        return None;
    }
    let checksum = sha256d_checksum(payload);
    let mut combined = Vec::with_capacity(payload.len().checked_add(B58C_CHECKSUM_LEN)?);
    combined.extend_from_slice(payload);
    combined.extend_from_slice(&checksum);
    Some(b58_encode(&combined))
}

/// Decode and verify a Base58Check string (`<= 360` chars, `1..=256` payload bytes).
pub(super) fn b58c_decode(encoded: &str) -> Option<Vec<u8>> {
    if encoded.is_empty() || encoded.len() > MAX_B58C_ENC_CHARS {
        return None;
    }
    let raw = b58_decode(encoded)?;
    if raw.len() <= B58C_CHECKSUM_LEN || raw.len() > MAX_B58C_RAW_BYTES + B58C_CHECKSUM_LEN {
        return None;
    }
    let split_at = raw.len() - B58C_CHECKSUM_LEN;
    let payload = &raw[..split_at];
    let checksum = &raw[split_at..];
    if checksum != sha256d_checksum(payload) {
        return None;
    }
    Some(payload.to_vec())
}

/// Evaluate `b58c enc <0xHEX>` or `b58c dec <base58>`.
pub(in crate::apps_and_store::omniray_dev) fn eval_b58c(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let tok = single_dec_token(rest)?;
        let hex_body = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X"))?;
        let payload = parse_even_hex_bytes(hex_body, MAX_B58C_RAW_BYTES)?;
        let encoded = b58c_encode(&payload)?;
        Some(OmniEvalResult {
            subtitle: format!("Base58Check · enc · {} B -> {} chars", payload.len(), encoded.len()),
            primary_output: encoded,
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let tok = single_dec_token(rest)?;
        let payload = b58c_decode(tok)?;
        Some(OmniEvalResult {
            primary_output: format!("0x{}", encode_hex_upper(&payload)),
            subtitle: format!("Base58Check · dec · {} chars -> {} B", tok.len(), payload.len()),
            color: None,
        })
    } else {
        None
    }
}

fn nato_word(ch: char) -> Option<&'static str> {
    match ch.to_ascii_uppercase() {
        'A' => Some("Alpha"),
        'B' => Some("Bravo"),
        'C' => Some("Charlie"),
        'D' => Some("Delta"),
        'E' => Some("Echo"),
        'F' => Some("Foxtrot"),
        'G' => Some("Golf"),
        'H' => Some("Hotel"),
        'I' => Some("India"),
        'J' => Some("Juliet"),
        'K' => Some("Kilo"),
        'L' => Some("Lima"),
        'M' => Some("Mike"),
        'N' => Some("November"),
        'O' => Some("Oscar"),
        'P' => Some("Papa"),
        'Q' => Some("Quebec"),
        'R' => Some("Romeo"),
        'S' => Some("Sierra"),
        'T' => Some("Tango"),
        'U' => Some("Uniform"),
        'V' => Some("Victor"),
        'W' => Some("Whiskey"),
        'X' => Some("X-ray"),
        'Y' => Some("Yankee"),
        'Z' => Some("Zulu"),
        '0' => Some("Zero"),
        '1' => Some("One"),
        '2' => Some("Two"),
        '3' => Some("Three"),
        '4' => Some("Four"),
        '5' => Some("Five"),
        '6' => Some("Six"),
        '7' => Some("Seven"),
        '8' => Some("Eight"),
        '9' => Some("Nine"),
        '-' => Some("Dash"),
        '.' => Some("Dot"),
        _ => None,
    }
}

/// Evaluate `nato <text>` converting ASCII alphanumeric, `-`, `.`, and spaces (`<= 32` chars)
/// into space-separated NATO/ICAO phonetic words with zero raw-text echo in the subtitle.
pub(in crate::apps_and_store::omniray_dev) fn eval_nato(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_NATO_CHARS || has_control_or_bidi(arg) {
        return None;
    }
    let mut words = Vec::with_capacity(arg.len());
    for ch in arg.chars() {
        if ch == ' ' {
            continue;
        }
        words.push(nato_word(ch)?);
    }
    if words.is_empty() {
        return None;
    }
    Some(OmniEvalResult {
        primary_output: words.join(" "),
        subtitle: format!("NATO · {} chars -> {} words", arg.len(), words.len()),
        color: None,
    })
}
