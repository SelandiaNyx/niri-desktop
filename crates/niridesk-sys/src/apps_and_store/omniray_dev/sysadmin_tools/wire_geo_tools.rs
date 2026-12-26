//! Pure-Rust offline framing, spatial & binary-to-text codec tools: Consistent Overhead Byte
//! Stuffing (`cobs`), Gustavo Niemeyer base32 Geohash (`geohash`), and Joachim Henke basE91
//! (`b91`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_cobs` (`cobs enc <0xHEX|text>` / `cobs dec <0xHEX>`): Canonical Cheshire & Baker
//!     COBS framing over `1..=512` raw bytes (no trailing `0x00` delimiter, no redundant trailing
//!     `0x01` after a full 254-byte non-zero run). Decode rejects empty frames, embedded `0x00`,
//!     truncated runs, and decoded output exceeding `512` bytes. Zero raw-text echo.
//!   - `eval_geohash` (`geohash <lat,lon [prec=1..=12]>` / `geohash dec <hash>`): Base32 Geohash
//!     (`0123456789bcdefghjkmnpqrstuvwxyz`, default prec `7`). Validates finite `lat in [-90, 90]`,
//!     `lon in [-180, 180]`, and `prec in 1..=12`. Decode outputs center `lat,lon` + bbox/precision.
//!   - `eval_b91` (`b91 enc <text|0xHEX>` / `b91 dec <b91>`): Joachim Henke basE91 codec over
//!     `1..=512` raw bytes using the canonical 91-char ASCII alphabet. Zero raw-text echo.
//! - **Explicitly does NOT own**: CRC-64/VLQ/Base36 (`hash_radix_tools.rs`), Z85/CRC-32C/Base62
//!   (`fs_codec_tools.rs`), Ascii85 (`sys_codec_tools.rs`), network calls, subprocesses, or UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, 0 `unsafe`, 0 `.unwrap()` / `.expect()`, 0 `.chunks_exact()`, 0 panics.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Strictly ASCII-safe `·` subtitles; callers enforce `<cmd> <non-empty arg>`.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_COBS_RAW_BYTES: usize = 512;
const MAX_COBS_ENC_BYTES: usize = MAX_COBS_RAW_BYTES + (MAX_COBS_RAW_BYTES / 254) + 1;
const GEOHASH_ALPHABET: &[u8; 32] = b"0123456789bcdefghjkmnpqrstuvwxyz";
const GEOHASH_DEFAULT_PREC: usize = 7;
const GEOHASH_MAX_PREC: usize = 12;
const GEOHASH_MAX_INPUT_BYTES: usize = 96;
const MAX_B91_RAW_BYTES: usize = 512;
// 512 * 8 = 4096 bits -> worst-case 13 bits/pair = 315*2 + 1 = 631 chars; allow generous 640 cap.
const MAX_B91_ENC_LEN: usize = 640;
const B91_ALPHABET: &[u8; 91] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!#$%&()*+,./:;<=>?@[]^_`{|}~\"";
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

/// Encode `data` with canonical Cheshire & Baker COBS (no trailing `0x00` delimiter, no redundant
/// trailing `0x01` when input ends on a full 254-byte non-zero run).
pub(super) fn cobs_encode(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() > MAX_COBS_RAW_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() + (data.len() / 254) + 1);
    let (mut code_idx, mut code) = (0usize, 1u8);
    out.push(0);
    for (idx, &b) in data.iter().enumerate() {
        if b == 0 {
            out[code_idx] = code;
            code_idx = out.len();
            out.push(0);
            code = 1;
        } else {
            out.push(b);
            code += 1;
            if code == 0xFF {
                out[code_idx] = code;
                code = 1;
                if idx + 1 < data.len() {
                    code_idx = out.len();
                    out.push(0);
                } else {
                    return Some(out);
                }
            }
        }
    }
    out[code_idx] = code;
    Some(out)
}

/// Decode a COBS frame (without trailing `0x00` delimiter). Rejects empty/oversized frames,
/// embedded `0x00` bytes, truncated runs, and decoded output exceeding `MAX_COBS_RAW_BYTES`.
pub(super) fn cobs_decode(encoded: &[u8]) -> Option<Vec<u8>> {
    if encoded.is_empty() || encoded.len() > MAX_COBS_ENC_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(encoded.len());
    let mut i = 0usize;
    while i < encoded.len() {
        let code = encoded[i];
        if code == 0 {
            return None;
        }
        i += 1;
        let count = usize::from(code - 1);
        if count > encoded.len().saturating_sub(i) {
            return None;
        }
        for &b in &encoded[i..i + count] {
            if b == 0 {
                return None;
            }
            out.push(b);
        }
        i += count;
        if code < 0xFF && i < encoded.len() {
            out.push(0);
        }
        if out.len() > MAX_COBS_RAW_BYTES {
            return None;
        }
    }
    Some(out)
}

/// Evaluate `cobs enc <0xHEX|text>` or `cobs dec <0xHEX>`.
pub(in crate::apps_and_store::omniray_dev) fn eval_cobs(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let (bytes, mode) = parse_enc_payload(rest, MAX_COBS_RAW_BYTES)?;
        let encoded = cobs_encode(&bytes)?;
        Some(OmniEvalResult {
            primary_output: format!("0x{}", encode_hex_upper(&encoded)),
            subtitle: format!("COBS · enc · {} B -> {} B · {mode}", bytes.len(), encoded.len()),
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let tok = single_dec_token(rest)?;
        let hex = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X"))?;
        let encoded = parse_even_hex_bytes(hex, MAX_COBS_ENC_BYTES)?;
        let decoded = cobs_decode(&encoded)?;
        if decoded.is_empty() {
            return None;
        }
        Some(OmniEvalResult {
            primary_output: format!("0x{}", encode_hex_upper(&decoded)),
            subtitle: format!(
                "COBS · dec · {} B -> {} B · {}",
                encoded.len(),
                decoded.len(),
                payload_kind(&decoded)
            ),
            color: None,
        })
    } else {
        None
    }
}

/// Decoded Geohash center and bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct GeohashBounds {
    pub(super) lat: f64,
    pub(super) lon: f64,
    pub(super) lat_min: f64,
    pub(super) lat_max: f64,
    pub(super) lon_min: f64,
    pub(super) lon_max: f64,
    pub(super) precision: usize,
}

/// Encode `(lat, lon)` to base32 Geohash of length `prec` (`1..=12`).
/// Even bits bisect longitude `[-180, 180]`; odd bits bisect latitude `[-90, 90]`.
pub(super) fn geohash_encode(lat: f64, lon: f64, prec: usize) -> Option<String> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
        || !(1..=GEOHASH_MAX_PREC).contains(&prec)
    {
        return None;
    }
    let (mut lat_min, mut lat_max, mut lon_min, mut lon_max) = (-90.0, 90.0, -180.0, 180.0);
    let (mut is_lon, mut bit, mut ch) = (true, 0u8, 0usize);
    let mut out = String::with_capacity(prec);
    while out.len() < prec {
        let (val, lo, hi) = if is_lon {
            (lon, &mut lon_min, &mut lon_max)
        } else {
            (lat, &mut lat_min, &mut lat_max)
        };
        let mid = (*lo + *hi) * 0.5;
        if val >= mid {
            ch = (ch << 1) | 1;
            *lo = mid;
        } else {
            ch <<= 1;
            *hi = mid;
        }
        is_lon = !is_lon;
        bit += 1;
        if bit == 5 {
            out.push(char::from(GEOHASH_ALPHABET[ch]));
            bit = 0;
            ch = 0;
        }
    }
    Some(out)
}

/// Decode a base32 Geohash (`1..=12` chars, case-insensitive) to center coordinates and bbox.
pub(super) fn geohash_decode(hash: &str) -> Option<GeohashBounds> {
    let raw = hash.as_bytes();
    if raw.is_empty() || raw.len() > GEOHASH_MAX_PREC {
        return None;
    }
    let (mut lat_min, mut lat_max, mut lon_min, mut lon_max) = (-90.0, 90.0, -180.0, 180.0);
    let mut is_lon = true;
    for &b in raw {
        let lower = b.to_ascii_lowercase();
        let idx = GEOHASH_ALPHABET.iter().position(|&c| c == lower)? as u8;
        for shift in (0..5).rev() {
            let (lo, hi) = if is_lon {
                (&mut lon_min, &mut lon_max)
            } else {
                (&mut lat_min, &mut lat_max)
            };
            let mid = (*lo + *hi) * 0.5;
            if ((idx >> shift) & 1) != 0 { *lo = mid; } else { *hi = mid; }
            is_lon = !is_lon;
        }
    }
    let (lat_r, lon_r) = ((lat_min + lat_max) * 0.5, (lon_min + lon_max) * 0.5);
    Some(GeohashBounds {
        lat: if lat_r == 0.0 { 0.0 } else { lat_r },
        lon: if lon_r == 0.0 { 0.0 } else { lon_r },
        lat_min, lat_max, lon_min, lon_max,
        precision: raw.len(),
    })
}

fn parse_strict_coord(s: &str) -> Option<f64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+')) {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_geohash_prec(raw: &str) -> Option<usize> {
    let tok = raw.trim();
    let digits = tok.strip_prefix("prec=").or_else(|| tok.strip_prefix("PREC=")).unwrap_or(tok);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok().filter(|p| (1..=GEOHASH_MAX_PREC).contains(p))
}

/// Evaluate `geohash <lat,lon [prec=1..=12]>` or `geohash dec <hash>`.
pub(in crate::apps_and_store::omniray_dev) fn eval_geohash(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > GEOHASH_MAX_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    if let Some((subcmd, rest)) = split_first_ws(arg)
        && subcmd.eq_ignore_ascii_case("dec")
    {
        let b = geohash_decode(single_dec_token(rest)?)?;
        return Some(OmniEvalResult {
            primary_output: format!("{:.6},{:.6}", b.lat, b.lon),
            subtitle: format!(
                "Geohash · dec · p{} · lat [{:.4},{:.4}] · lon [{:.4},{:.4}]",
                b.precision, b.lat_min, b.lat_max, b.lon_min, b.lon_max
            ),
            color: None,
        });
    }
    let (lat_part, after_comma) = arg.split_once(',')?;
    if after_comma.contains(',') {
        return None;
    }
    let lat_str = single_dec_token(lat_part)?;
    let lat = parse_strict_coord(lat_str)?;
    let rest = after_comma.trim();
    if rest.is_empty() {
        return None;
    }
    let (lon_str, prec) = match split_first_ws(rest) {
        Some((lon_tok, prec_tok)) => (lon_tok, parse_geohash_prec(prec_tok)?),
        None => (rest, GEOHASH_DEFAULT_PREC),
    };
    let lon = parse_strict_coord(lon_str)?;
    let hash = geohash_encode(lat, lon, prec)?;
    Some(OmniEvalResult {
        primary_output: hash,
        subtitle: format!("Geohash · enc · p{prec} · {lat:.5},{lon:.5}"),
        color: None,
    })
}

/// Encode `data` with Joachim Henke's canonical basE91 algorithm (max 512 raw bytes).
pub(super) fn b91_encode(data: &[u8]) -> Option<String> {
    if data.len() > MAX_B91_RAW_BYTES {
        return None;
    }
    let mut out = String::with_capacity((data.len() * 16) / 13 + 2);
    let (mut b, mut n) = (0u32, 0u32);
    for &byte in data {
        b |= u32::from(byte) << n;
        n += 8;
        if n > 13 {
            let mut v = b & 8191;
            if v > 88 {
                b >>= 13;
                n -= 13;
            } else {
                v = b & 16383;
                b >>= 14;
                n -= 14;
            }
            out.push(char::from(B91_ALPHABET[(v % 91) as usize]));
            out.push(char::from(B91_ALPHABET[(v / 91) as usize]));
        }
    }
    if n > 0 {
        out.push(char::from(B91_ALPHABET[(b % 91) as usize]));
        if n > 7 || b > 90 {
            out.push(char::from(B91_ALPHABET[(b / 91) as usize]));
        }
    }
    Some(out)
}

/// Decode a basE91 string into raw bytes (max 512 raw bytes), rejecting invalid alphabet chars.
pub(super) fn b91_decode(input: &str) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    if raw.is_empty() || raw.len() > MAX_B91_ENC_LEN {
        return None;
    }
    let mut out = Vec::with_capacity((raw.len() * 14) / 16 + 1);
    let (mut b, mut n, mut pending) = (0u32, 0u32, None::<u32>);
    for &ch in raw {
        let c = B91_ALPHABET.iter().position(|&a| a == ch)? as u32;
        match pending {
            None => pending = Some(c),
            Some(lo) => {
                let pair = lo + c * 91;
                b |= pair << n;
                n += if (pair & 8191) > 88 { 13 } else { 14 };
                while n > 7 {
                    out.push((b & 0xFF) as u8);
                    b >>= 8;
                    n -= 8;
                }
                if out.len() > MAX_B91_RAW_BYTES {
                    return None;
                }
                pending = None;
            }
        }
    }
    if let Some(lo) = pending {
        out.push(((b | (lo << n)) & 0xFF) as u8);
    }
    (out.len() <= MAX_B91_RAW_BYTES).then_some(out)
}

/// Evaluate `b91 enc <text|0xHEX>` or `b91 dec <b91>`.
pub(in crate::apps_and_store::omniray_dev) fn eval_b91(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_control_or_bidi(arg) {
        return None;
    }
    let (subcmd, rest) = split_first_ws(arg.trim_start())?;
    if subcmd.eq_ignore_ascii_case("enc") {
        let (bytes, mode) = parse_enc_payload(rest, MAX_B91_RAW_BYTES)?;
        let encoded = b91_encode(&bytes)?;
        Some(OmniEvalResult {
            subtitle: format!("basE91 · enc · {} B -> {} chars · {mode}", bytes.len(), encoded.len()),
            primary_output: encoded,
            color: None,
        })
    } else if subcmd.eq_ignore_ascii_case("dec") {
        let tok = single_dec_token(rest)?;
        let decoded = b91_decode(tok)?;
        Some(OmniEvalResult {
            primary_output: format!("0x{}", encode_hex_upper(&decoded)),
            subtitle: format!(
                "basE91 · dec · {} chars -> {} B · {}",
                tok.len(),
                decoded.len(),
                payload_kind(&decoded)
            ),
            color: None,
        })
    } else {
        None
    }
}
