//! Pure-Rust offline filesystem checksum & binary-to-text codec tools: Castagnoli CRC-32C
//! (`crc32c`), Base62 unsigned 128-bit integer codec (`b62`), and ZeroMQ RFC 32 Z85 codec (`z85`)
//! for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_crc32c` (`crc32c <text|0xHEX>`): Castagnoli CRC-32C (reflected polynomial `0x82F63B78`,
//!     init `0xFFFFFFFF`, refin/refout `true`, xorout `0xFFFFFFFF` — used by Btrfs, ext4, iSCSI,
//!     and RocksDB) over up to `1024` bytes of UTF-8 text or `0x`-prefixed even-length hex bytes.
//!     Copy value is `0x{:08X}`; subtitle reports algorithm, decimal `u32`, input mode (`utf8` /
//!     `hex`), and byte count with zero raw-text echo.
//!   - `eval_b62` (`b62 <decimal_u128 | 0xHEX>` / `b62 dec <b62_str>`): Base62 codec using the
//!     standard ASCII alphabet `0-9A-Za-z` (zero-safe `"0"`). Encode accepts unsigned decimal
//!     `u128` or `0x`-prefixed hex; decode checks `u128` overflow cleanly and outputs decimal with
//!     `0x{:X}` hex in the subtitle.
//!   - `eval_z85` (`z85 enc <text|0xHEX>` / `z85 dec <z85>`): ZeroMQ RFC 32 Z85 binary-to-text
//!     codec using alphabet `0-9a-zA-Z.-:+=^!/*?&<>()[]{}@%$#`. Encode requires non-empty input
//!     with byte length divisible by `4` (up to `1024` bytes). Decode requires non-empty input
//!     with length divisible by `5` (up to `1280` chars) and overflow-checked `u32` block decoding,
//!     returning `0x`-prefixed uppercase hex bytes with zero raw-text echo.
//! - **Explicitly does NOT own**: IEEE CRC-32/SHA-512 (`crypto_text_tools.rs`), CRC-16
//!   (`binary_proto_tools.rs`), CRC-8/xxHash32 (`hash_bit_tools.rs`), Adobe Ascii85
//!   (`sys_codec_tools.rs`), Base58 (`math_crypto_tools.rs`), network calls, subprocesses, or
//!   GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero `.chunks_exact()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Subtitles are strictly ASCII-safe with middle-dot `·` separators matching `iso_id_tools.rs`
//!     so both `UiLocale::ZhCn` and `UiLocale::EnUs` pass purity checks.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`crc32c`, `b62`, `z85`) never hijack
//!     desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_CRC32C_BYTES: usize = 1024;
const MAX_B62_INPUT_BYTES: usize = 128;
const MAX_Z85_RAW_BYTES: usize = 1024;
const MAX_Z85_ENC_LEN: usize = (MAX_Z85_RAW_BYTES / 4) * 5;

// Reflected Castagnoli polynomial (normal form 0x1EDC6F41) used by RFC 3720 / Btrfs / ext4.
const CRC32C_POLY_REFLECTED: u32 = 0x82F6_3B78;

const B62_ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

// Exact ZeroMQ RFC 32 Z85 alphabet (85 printable ASCII characters).
const Z85_ALPHABET: &[u8; 85] =
    b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?&<>()[]{}@%$#";

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn split_first_ws(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let head = &input[..idx];
    let tail = &input[idx + ch.len_utf8()..];
    if head.is_empty() || tail.is_empty() {
        return None;
    }
    Some((head, tail))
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
        let hi = hex_nibble(raw[i])?;
        let lo = hex_nibble(raw[i + 1])?;
        out.push((hi << 4) | lo);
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

fn plural_chars(n: usize) -> &'static str {
    if n == 1 { "char" } else { "chars" }
}

/// Compute Castagnoli CRC-32C over `bytes` (poly `0x82F63B78` reflected, init `0xFFFFFFFF`,
/// xorout `0xFFFFFFFF`). Canonical RFC 3720 vector: `crc32c(b"123456789") == 0xE3069283`.
pub(super) fn crc32c(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ CRC32C_POLY_REFLECTED;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Evaluate `crc32c <text|0xHEX>` returning `0x{:08X}` with decimal value, input mode, and byte
/// count. Rejects empty, whitespace-only, oversized (`> 1024 B`), odd/invalid hex, control, and
/// canonical 17 Bidi/invisible format chars; never echoes raw input.
pub(in crate::apps_and_store::omniray_dev) fn eval_crc32c(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.trim().is_empty() || has_control_or_bidi(arg) {
        return None;
    }

    let (sum, mode, byte_len) =
        if let Some(hex_body) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
            let decoded = parse_even_hex_bytes(hex_body, MAX_CRC32C_BYTES)?;
            (crc32c(&decoded), "hex", decoded.len())
        } else {
            let bytes = arg.as_bytes();
            if bytes.len() > MAX_CRC32C_BYTES {
                return None;
            }
            (crc32c(bytes), "utf8", bytes.len())
        };

    Some(OmniEvalResult {
        primary_output: format!("0x{sum:08X}"),
        subtitle: format!("CRC-32C · Castagnoli · dec {sum} · {mode} · {byte_len} B"),
        color: None,
    })
}

/// Encode an unsigned 128-bit integer to standard Base62 (`0-9A-Za-z`, zero-safe `"0"`).
pub(super) fn b62_encode_u128(mut value: u128) -> String {
    if value == 0 {
        return "0".to_string();
    }
    let mut buf = [0u8; 24];
    let mut len = 0usize;
    while value > 0 {
        let rem = (value % 62) as usize;
        buf[len] = B62_ALPHABET[rem];
        len += 1;
        value /= 62;
    }
    let mut out = String::with_capacity(len);
    while len > 0 {
        len -= 1;
        out.push(char::from(buf[len]));
    }
    out
}

fn b62_digit(b: u8) -> Option<u128> {
    match b {
        b'0'..=b'9' => Some(u128::from(b - b'0')),
        b'A'..=b'Z' => Some(u128::from(b - b'A' + 10)),
        b'a'..=b'z' => Some(u128::from(b - b'a' + 36)),
        _ => None,
    }
}

/// Decode a non-empty Base62 string (`0-9A-Za-z`) into `u128`, rejecting invalid digits and
/// `u128` overflow.
pub(super) fn b62_decode_u128(input: &str) -> Option<u128> {
    if input.is_empty() || input.len() > MAX_B62_INPUT_BYTES {
        return None;
    }
    let mut acc: u128 = 0;
    for b in input.bytes() {
        let d = b62_digit(b)?;
        acc = acc.checked_mul(62)?.checked_add(d)?;
    }
    Some(acc)
}

fn parse_strict_u128(token: &str) -> Option<u128> {
    if let Some(hex_body) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        if hex_body.is_empty() || !hex_body.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u128::from_str_radix(hex_body, 16).ok()
    } else {
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        token.parse::<u128>().ok()
    }
}

/// Evaluate `b62 <decimal_u128 | 0xHEX>` (encode) or `b62 dec <b62_str>` (decode).
pub(in crate::apps_and_store::omniray_dev) fn eval_b62(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_B62_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }

    if let Some((subcmd, rest)) = split_first_ws(arg) {
        if !subcmd.eq_ignore_ascii_case("dec") {
            return None;
        }
        let token = rest.trim();
        if token.is_empty() || token.chars().any(char::is_whitespace) {
            return None;
        }
        let value = b62_decode_u128(token)?;
        let len = token.len();
        let unit = plural_chars(len);
        return Some(OmniEvalResult {
            primary_output: format!("{value}"),
            subtitle: format!("Base62 · dec · 0x{value:X} · {len} {unit}"),
            color: None,
        });
    }

    let value = parse_strict_u128(arg)?;
    let encoded = b62_encode_u128(value);
    let len = encoded.len();
    let unit = plural_chars(len);
    Some(OmniEvalResult {
        primary_output: encoded,
        subtitle: format!("Base62 · enc · dec {value} · 0x{value:X} · {len} {unit}"),
        color: None,
    })
}

fn z85_digit(b: u8) -> Option<u8> {
    Z85_ALPHABET
        .iter()
        .position(|&ch| ch == b)
        .map(|idx| idx as u8)
}

/// Encode `bytes` with ZeroMQ RFC 32 Z85. Requires non-empty input with length divisible by `4`.
pub(super) fn z85_encode(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) || bytes.len() > MAX_Z85_RAW_BYTES {
        return None;
    }
    let mut out = String::with_capacity((bytes.len() / 4) * 5);
    let mut i = 0usize;
    while i < bytes.len() {
        let mut word = u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let mut group = [0u8; 5];
        for slot in group.iter_mut().rev() {
            *slot = Z85_ALPHABET[(word % 85) as usize];
            word /= 85;
        }
        for b in group {
            out.push(char::from(b));
        }
        i += 4;
    }
    Some(out)
}

/// Decode ZeroMQ RFC 32 Z85 `input` into raw bytes. Requires non-empty input with length
/// divisible by `5`, valid alphabet chars, and overflow-checked `u32` blocks.
pub(super) fn z85_decode(input: &str) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    if raw.is_empty() || !raw.len().is_multiple_of(5) || raw.len() > MAX_Z85_ENC_LEN {
        return None;
    }
    let mut out = Vec::with_capacity((raw.len() / 5) * 4);
    let mut i = 0usize;
    while i < raw.len() {
        let mut val: u64 = 0;
        for offset in 0..5 {
            let d = z85_digit(raw[i + offset])?;
            val = val.checked_mul(85)?.checked_add(u64::from(d))?;
        }
        // Reject 5-char groups encoding values above u32::MAX (e.g. `%nSc1` or `#####`).
        let word = u32::try_from(val).ok()?;
        out.extend_from_slice(&word.to_be_bytes());
        i += 5;
    }
    Some(out)
}

/// Evaluate `z85 enc <text|0xHEX>` or `z85 dec <z85>`.
pub(in crate::apps_and_store::omniray_dev) fn eval_z85(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg)?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let (bytes, mode) =
            if let Some(hex_body) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
                (parse_even_hex_bytes(hex_body, MAX_Z85_RAW_BYTES)?, "hex")
            } else {
                let raw = rest.as_bytes();
                if raw.is_empty() || raw.len() > MAX_Z85_RAW_BYTES {
                    return None;
                }
                (raw.to_vec(), "utf8")
            };
        let encoded = z85_encode(&bytes)?;
        let byte_len = bytes.len();
        let char_len = encoded.len();
        Some(OmniEvalResult {
            primary_output: encoded,
            subtitle: format!("Z85 · enc · {byte_len} B -> {char_len} chars · {mode}"),
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let token = rest.trim();
        if token.is_empty() || token.chars().any(char::is_whitespace) {
            return None;
        }
        let decoded = z85_decode(token)?;
        let hex = encode_hex_upper(&decoded);
        let char_len = token.len();
        let byte_len = decoded.len();
        let kind = if std::str::from_utf8(&decoded)
            .is_ok_and(|s| !s.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c)))
        {
            "utf8"
        } else {
            "bin"
        };
        Some(OmniEvalResult {
            primary_output: format!("0x{hex}"),
            subtitle: format!("Z85 · dec · {char_len} chars -> {byte_len} B · {kind}"),
            color: None,
        })
    } else {
        None
    }
}
