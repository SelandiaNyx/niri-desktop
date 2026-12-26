//! Pure-Rust offline RFC codec & integrity tools: OpenPGP CRC-24 (`crc24`), RFC 9285 Base45
//! (`b45`), and Crockford Base32 (`b32c`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_crc24` (`crc24 <0xHEX|text>`): OpenPGP RFC 4880 §6.1 CRC-24 (`init = 0xB704CE`,
//!     `poly = 0x864CFB` / `0x1864CFB`, 24-bit MSB-first, no reflection, no final XOR) over
//!     `1..=512` bytes of UTF-8 text or `0x`-prefixed even-length hex. Outputs `0xXXXXXX`.
//!   - `eval_b45` (`b45 enc <0xHEX|text>` / `b45 dec <b45>`): RFC 9285 Base45 (QR / EU DCC) over
//!     `1..=512` raw bytes / `1..=768` encoded chars using the uppercase 45-char alphabet
//!     `0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:`. Because ASCII space `' '` (value 36) is a
//!     valid Base45 digit, `dec` slices directly after the single delimiter whitespace following
//!     `dec` without stripping internal or leading payload spaces. Rejects `len % 3 == 1`, invalid
//!     symbols (including lowercase), triplet values `> 65535`, and trailing pair values `> 255`.
//!   - `eval_b32c` (`b32c enc <0xHEX|text>` / `b32c dec <b32c>`): Unpadded Crockford Base32
//!     (`0123456789ABCDEFGHJKMNPQRSTVWXYZ`) using **RFC 4648 §6 MSB-first 5-bit byte-stream
//!     bit-packing** (left-to-right, trailing incomplete symbol zero-padded on the right, no `=`
//!     padding; distinct from fixed-width 128-bit integer ULID packing in `net_math_tools.rs`).
//!     Max `512` raw bytes / `820` encoded chars. Decode ignores ASCII hyphens `-`, folds
//!     `I`/`L` -> `1` and `O` -> `0` case-insensitively, and rejects `U`, `=`, impossible lengths
//!     (`sym_count % 8` in `{1, 3, 6}`), empty/hyphen-only input, and nonzero trailing bits.
//! - **Explicitly does NOT own**: COBS/Geohash/basE91 (`wire_geo_tools.rs`), RFC 4648 padded Base32
//!   (`encoding_tools.rs`), ULID (`net_math_tools.rs`), CRC-32/CRC-32C/CRC-64, network calls, or UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, 0 `unsafe`, 0 `.unwrap()` / `.expect()`, 0 `.chunks_exact()`, 0 panics.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Strictly ASCII-safe `·` subtitles with zero raw-text echo; callers enforce `<cmd> <arg>`.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_CRC24_BYTES: usize = 512;
const CRC24_INIT: u32 = 0x00B7_04CE;
// RFC 4880 §6.1 generator polynomial 0x1864CFB (24-bit form 0x864CFB after bit-23 overflow check).
const CRC24_POLY: u32 = 0x0186_4CFB;

const MAX_B45_RAW_BYTES: usize = 512;
// 512 / 2 * 3 = 768 chars exact worst-case encoded length for 512 raw bytes.
const MAX_B45_ENC_LEN: usize = 768;
const B45_ALPHABET: &[u8; 45] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

const MAX_B32C_RAW_BYTES: usize = 512;
// ceil(512 * 8 / 5) = 820 unpadded Base32 characters.
const MAX_B32C_ENC_CHARS: usize = 820;
const B32C_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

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

fn payload_kind(bytes: &[u8]) -> &'static str {
    if std::str::from_utf8(bytes).is_ok_and(|s| !has_control_or_bidi(s)) { "utf8" } else { "bin" }
}

fn parse_enc_payload(rest: &str, max_bytes: usize) -> Option<(Vec<u8>, &'static str)> {
    if rest.is_empty() || rest.trim().is_empty() {
        return None;
    }
    if let Some(hex_body) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        Some((parse_even_hex_bytes(hex_body, max_bytes)?, "hex"))
    } else if rest.len() <= max_bytes {
        Some((rest.as_bytes().to_vec(), "utf8"))
    } else {
        None
    }
}

/// Compute OpenPGP RFC 4880 §6.1 CRC-24 (`init = 0xB704CE`, `poly = 0x864CFB`, MSB-first, no XOR).
/// Canonical check vector: `crc24_openpgp(b"123456789") == 0x21CF02`.
pub(super) fn crc24_openpgp(bytes: &[u8]) -> u32 {
    let mut crc = CRC24_INIT;
    for &b in bytes {
        crc ^= u32::from(b) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if (crc & 0x0100_0000) != 0 {
                crc ^= CRC24_POLY;
            }
        }
    }
    crc & 0x00FF_FFFF
}

/// Evaluate `crc24 <0xHEX|text>` returning `0xXXXXXX` with byte count and input mode.
pub(in crate::apps_and_store::omniray_dev) fn eval_crc24(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (bytes, mode) = parse_enc_payload(arg, MAX_CRC24_BYTES)?;
    let sum = crc24_openpgp(&bytes);
    Some(OmniEvalResult {
        primary_output: format!("0x{sum:06X}"),
        subtitle: format!("CRC-24/OpenPGP · {} B · {mode}", bytes.len()),
        color: None,
    })
}

fn b45_value(b: u8) -> Option<u32> {
    B45_ALPHABET.iter().position(|&c| c == b).map(|idx| idx as u32)
}

/// Encode `data` using RFC 9285 Base45 (LSB-first triplets/pairs, max 512 raw bytes).
pub(super) fn b45_encode(data: &[u8]) -> Option<String> {
    if data.len() > MAX_B45_RAW_BYTES {
        return None;
    }
    let mut out = String::with_capacity((data.len() / 2) * 3 + (data.len() % 2) * 2);
    let mut i = 0usize;
    while i + 1 < data.len() {
        let x = (u32::from(data[i]) << 8) | u32::from(data[i + 1]);
        out.push(char::from(B45_ALPHABET[(x % 45) as usize]));
        out.push(char::from(B45_ALPHABET[((x / 45) % 45) as usize]));
        out.push(char::from(B45_ALPHABET[(x / 2025) as usize]));
        i += 2;
    }
    if i < data.len() {
        let x = u32::from(data[i]);
        out.push(char::from(B45_ALPHABET[(x % 45) as usize]));
        out.push(char::from(B45_ALPHABET[(x / 45) as usize]));
    }
    Some(out)
}

/// Decode an RFC 9285 Base45 string (max 768 chars / 512 raw bytes), preserving ASCII space `' '`.
/// Rejects empty, oversized, `len % 3 == 1`, non-alphabet bytes, triplets `> 65535`, and pairs `> 255`.
pub(super) fn b45_decode(input: &str) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    if raw.is_empty() || raw.len() > MAX_B45_ENC_LEN || raw.len() % 3 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((raw.len() / 3) * 2 + usize::from(raw.len() % 3 == 2));
    let mut i = 0usize;
    while i + 2 < raw.len() {
        let (c, d, e) = (b45_value(raw[i])?, b45_value(raw[i + 1])?, b45_value(raw[i + 2])?);
        let x = c + d * 45 + e * 2025;
        if x > 0xFFFF {
            return None;
        }
        out.push((x >> 8) as u8);
        out.push((x & 0xFF) as u8);
        i += 3;
    }
    if i < raw.len() {
        let (c, d) = (b45_value(raw[i])?, b45_value(raw[i + 1])?);
        let x = c + d * 45;
        if x > 0xFF {
            return None;
        }
        out.push(x as u8);
    }
    (out.len() <= MAX_B45_RAW_BYTES).then_some(out)
}

/// Evaluate `b45 enc <0xHEX|text>` or `b45 dec <b45>`.
/// Does not trim `rest` after the single delimiter whitespace so leading Base45 `' '` stays intact.
pub(in crate::apps_and_store::omniray_dev) fn eval_b45(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let (bytes, mode) = parse_enc_payload(rest, MAX_B45_RAW_BYTES)?;
        let encoded = b45_encode(&bytes)?;
        Some(OmniEvalResult {
            subtitle: format!("Base45 · enc · {} B -> {} chars · {mode}", bytes.len(), encoded.len()),
            primary_output: encoded,
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        if rest.trim().is_empty() {
            return None;
        }
        let decoded = b45_decode(rest)?;
        Some(OmniEvalResult {
            primary_output: format!("0x{}", encode_hex_upper(&decoded)),
            subtitle: format!(
                "Base45 · dec · {} chars -> {} B · {}",
                rest.len(),
                decoded.len(),
                payload_kind(&decoded)
            ),
            color: None,
        })
    } else {
        None
    }
}

fn b32c_value(b: u8) -> Option<u8> {
    let u = b.to_ascii_uppercase();
    match u {
        b'0'..=b'9' => Some(u - b'0'),
        b'O' => Some(0),
        b'I' | b'L' => Some(1),
        b'A'..=b'H' => Some(u - b'A' + 10),
        b'J' => Some(18),
        b'K' => Some(19),
        b'M' => Some(20),
        b'N' => Some(21),
        b'P'..=b'T' => Some(u - b'P' + 22),
        b'V'..=b'Z' => Some(u - b'V' + 27),
        _ => None,
    }
}

/// Encode `data` to unpadded uppercase Crockford Base32 using RFC 4648 §6 MSB-first 5-bit packing
/// (max 512 raw bytes; trailing incomplete symbol zero-padded on the right).
pub(super) fn b32c_encode(data: &[u8]) -> Option<String> {
    if data.len() > MAX_B32C_RAW_BYTES {
        return None;
    }
    let mut out = String::with_capacity(data.len().saturating_mul(8).div_ceil(5));
    let (mut buffer, mut bits_left): (u16, u8) = (0, 0);
    for &byte in data {
        // Before shifting, `bits_left <= 4`, so `bits_left + 8 <= 12` fits safely in `u16`.
        buffer = (buffer << 8) | u16::from(byte);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            out.push(char::from(B32C_ALPHABET[usize::from((buffer >> bits_left) & 0x1F)]));
        }
        buffer &= (1u16 << bits_left) - 1;
    }
    if bits_left > 0 {
        out.push(char::from(B32C_ALPHABET[usize::from((buffer << (5 - bits_left)) & 0x1F)]));
    }
    Some(out)
}

/// Decode unpadded Crockford Base32 (RFC 4648 §6 MSB-first byte-stream order) returning
/// `(bytes, symbol_count)`. Ignores ASCII `-`, folds `I`/`L` -> `1` and `O` -> `0`
/// case-insensitively, and rejects `U`, `=`, empty/hyphen-only, oversized (`> 820` chars /
/// `> 512` raw B), invalid lengths (`sym_count % 8` in `{1, 3, 6}`), and nonzero trailing bits.
pub(super) fn b32c_decode(input: &str) -> Option<(Vec<u8>, usize)> {
    let raw = input.as_bytes();
    if raw.is_empty() || raw.len() > MAX_B32C_ENC_CHARS {
        return None;
    }
    let mut out = Vec::with_capacity((raw.len().saturating_mul(5)) / 8);
    let (mut buffer, mut bits_left, mut sym_count): (u16, u8, usize) = (0, 0, 0);
    for &b in raw {
        if b == b'-' {
            continue;
        }
        let val = b32c_value(b)?;
        sym_count += 1;
        // Before shifting, `bits_left <= 7`, so `bits_left + 5 <= 12` fits safely in `u16`.
        buffer = (buffer << 5) | u16::from(val);
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xFF) as u8);
            buffer &= (1u16 << bits_left) - 1;
        }
    }
    if sym_count == 0
        || matches!(sym_count % 8, 1 | 3 | 6)
        || buffer != 0
        || out.len() > MAX_B32C_RAW_BYTES
    {
        return None;
    }
    Some((out, sym_count))
}

/// Evaluate `b32c enc <0xHEX|text>` or `b32c dec <b32c>`.
pub(in crate::apps_and_store::omniray_dev) fn eval_b32c(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let (bytes, mode) = parse_enc_payload(rest, MAX_B32C_RAW_BYTES)?;
        let encoded = b32c_encode(&bytes)?;
        Some(OmniEvalResult {
            subtitle: format!(
                "Crockford-B32 · enc · {} B -> {} chars · {mode}",
                bytes.len(),
                encoded.len()
            ),
            primary_output: encoded,
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let tok = single_dec_token(rest)?;
        let (decoded, sym_count) = b32c_decode(tok)?;
        Some(OmniEvalResult {
            primary_output: format!("0x{}", encode_hex_upper(&decoded)),
            subtitle: format!(
                "Crockford-B32 · dec · {} chars -> {} B · {}",
                sym_count,
                decoded.len(),
                payload_kind(&decoded)
            ),
            color: None,
        })
    } else {
        None
    }
}
