//! Pure-Rust offline RFC 4122/9562 UUID v5 (`uuid5`), Bitcoin/IPFS Base58 (`b58`), and exact
//! checked `u128` combinatorics (`comb`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_uuid5` (`uuid5 <dns|url|oid|x500|uuid> <name>`): Deterministic RFC 4122 / RFC 9562
//!     UUID v5 using a self-contained FIPS 180-4 SHA-1 implementation (exclusively for UUID v5
//!     namespace hashing, never for cryptographic security).
//!   - `eval_b58` (`b58 <text | enc <text> | dec <b58>>`): Bitcoin/IPFS Base58 encoder/decoder
//!     preserving leading zero bytes as `'1'`. Explicit `enc`/`dec` subcommands or auto-encode;
//!     rejects `0`/`O`/`I`/`l`, non-UTF-8 decoded payloads, and controls/17-char Bidi on decode.
//!   - `eval_comb` (`comb <n> <k>`): Exact checked `u128` binomial coefficient `C(n, k)` (via
//!     GCD-reduced multiplication to avoid spurious intermediate overflow) and permutation `P(n, k)`
//!     for `0 <= k <= n <= 128`.
//! - **Explicitly does NOT own**: Core crypto/Base64/UUID v4 (`core_tools.rs`), Base32/JSON/Roman
//!   (`encoding_tools.rs`), network calls, subprocess spawns, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics, zero new Cargo dependencies.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>`.
//!   - Rejects C0/DEL/C1 controls and canonical 17 Unicode Bidi/BOM/ZWSP chars on `uuid5` input and
//!     `b58` decode input/output.

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
const B58_ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const MAX_COMB_N: u128 = 128;

// RFC 4122 Appendix C / RFC 9562 §6.5 standard namespace UUIDs (big-endian network byte order).
const NS_DNS: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];
const NS_URL: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x11, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];
const NS_OID: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x12, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];
const NS_X500: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x14, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters rejected from untrusted inputs/outputs.
fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_bidi_or_invisible(c))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strictly parse canonical hyphenated `8-4-4-4-12` UUID text into 16 big-endian bytes.
fn parse_uuid(s: &str) -> Option<[u8; 16]> {
    let b = s.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    let mut out = [0u8; 16];
    let mut out_idx = 0usize;
    let mut pos = 0usize;
    while pos < 36 {
        if pos == 8 || pos == 13 || pos == 18 || pos == 23 {
            pos += 1;
            continue;
        }
        let hi = hex_nibble(*b.get(pos)?)?;
        let lo = hex_nibble(*b.get(pos + 1)?)?;
        *out.get_mut(out_idx)? = (hi << 4) | lo;
        out_idx += 1;
        pos += 2;
    }
    (out_idx == 16).then_some(out)
}

fn format_uuid(bytes: &[u8; 16]) -> String {
    let mut out = String::with_capacity(36);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx == 4 || idx == 6 || idx == 8 || idx == 10 {
            out.push('-');
        }
        out.push(char::from(HEX_LOWER[usize::from(b >> 4)]));
        out.push(char::from(HEX_LOWER[usize::from(b & 0x0F)]));
    }
    out
}

/// Pure stdlib FIPS 180-4 SHA-1 digest used exclusively for RFC 4122/9562 UUID v5 generation.
pub(super) fn sha1_digest(data: &[u8]) -> Option<[u8; 20]> {
    let bit_len = u64::try_from(data.len()).ok()?.checked_mul(8)?;
    let mut buf = Vec::with_capacity(data.len().checked_add(72)?);
    buf.extend_from_slice(data);
    buf.push(0x80);
    while buf.len() % 64 != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());

    let (mut h0, mut h1, mut h2, mut h3, mut h4): (u32, u32, u32, u32, u32) = (
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    );
    let mut w = [0u32; 80];
    for chunk in buf.as_chunks::<64>().0 {
        for (slot, word) in w[..16].iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (slot, val) in out.as_chunks_mut::<4>().0.iter_mut().zip([h0, h1, h2, h3, h4]) {
        *slot = val.to_be_bytes();
    }
    Some(out)
}

/// Evaluate `uuid5 <dns|url|oid|x500|uuid> <name>` per RFC 4122 / RFC 9562.
pub(in crate::apps_and_store::omniray_dev) fn eval_uuid5(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    let trimmed = arg.trim_start();
    let ws_idx = trimmed.find(char::is_whitespace)?;
    let ns_tok = &trimmed[..ws_idx];
    let name = trimmed[ws_idx..].trim_start();
    if ns_tok.is_empty() || name.is_empty() {
        return None;
    }

    let (ns_bytes, ns_label) = match ns_tok.to_ascii_lowercase().as_str() {
        "dns" => (NS_DNS, "DNS"),
        "url" => (NS_URL, "URL"),
        "oid" => (NS_OID, "OID"),
        "x500" => (NS_X500, "X.500"),
        _ => (parse_uuid(ns_tok)?, "custom"),
    };

    let mut input = Vec::with_capacity(16usize.checked_add(name.len())?);
    input.extend_from_slice(&ns_bytes);
    input.extend_from_slice(name.as_bytes());
    let digest = sha1_digest(&input)?;

    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&digest[..16]);
    // Set RFC 4122/9562 version = 5 (bits 4..7 of byte 6) and variant = 10xx (bits 6..7 of byte 8).
    uuid[6] = (uuid[6] & 0x0F) | 0x50;
    uuid[8] = (uuid[8] & 0x3F) | 0x80;

    Some(OmniEvalResult {
        primary_output: format_uuid(&uuid),
        subtitle: format!("UUID v5 (SHA-1) · namespace {ns_label} · {} B name", name.len()),
        color: None,
    })
}

/// Encode raw bytes to Bitcoin/IPFS Base58, preserving each leading `0x00` byte as `'1'`.
pub(super) fn b58_encode(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let zeros = bytes.iter().take_while(|&&b| b == 0).count();
    let cap = (bytes.len() - zeros).saturating_mul(138) / 100 + 1;
    let mut digits: Vec<u8> = Vec::with_capacity(cap);
    for &byte in &bytes[zeros..] {
        let mut carry = u32::from(byte);
        for d in &mut digits {
            carry += u32::from(*d) << 8;
            *d = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let mut out = String::with_capacity(zeros.saturating_add(digits.len()));
    for _ in 0..zeros {
        out.push('1');
    }
    for &d in digits.iter().rev() {
        out.push(char::from(B58_ALPHABET[usize::from(d)]));
    }
    out
}

fn b58_value(b: u8) -> Option<u8> {
    // Bitcoin/IPFS Base58 excludes visually ambiguous `0`, `O`, `I`, and `l`.
    match b {
        b'1'..=b'9' => Some(b - b'1'),
        b'A'..=b'H' => Some(b - b'A' + 9),
        b'J'..=b'N' => Some(b - b'J' + 17),
        b'P'..=b'Z' => Some(b - b'P' + 22),
        b'a'..=b'k' => Some(b - b'a' + 33),
        b'm'..=b'z' => Some(b - b'm' + 44),
        _ => None,
    }
}

/// Decode Bitcoin/IPFS Base58 into raw bytes, preserving each leading `'1'` as `0x00`.
pub(super) fn b58_decode(encoded: &str) -> Option<Vec<u8>> {
    if encoded.is_empty() {
        return None;
    }
    let zeros = encoded.bytes().take_while(|&b| b == b'1').count();
    let mut bytes: Vec<u8> = Vec::with_capacity(encoded.len() - zeros);
    for b in encoded.bytes().skip(zeros) {
        let mut carry = u32::from(b58_value(b)?);
        for slot in &mut bytes {
            carry += u32::from(*slot) * 58;
            *slot = (carry & 0xFF) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.push((carry & 0xFF) as u8);
            carry >>= 8;
        }
    }
    let mut out = vec![0u8; zeros];
    out.extend(bytes.into_iter().rev());
    Some(out)
}

/// Evaluate `b58 <text | enc <text> | dec <b58>>` using the Bitcoin/IPFS Base58 alphabet.
pub(in crate::apps_and_store::omniray_dev) fn eval_b58(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed_start = arg.trim_start();
    if trimmed_start.is_empty()
        || trimmed_start.trim_end().eq_ignore_ascii_case("enc")
        || trimmed_start.trim_end().eq_ignore_ascii_case("dec")
    {
        return None;
    }

    let (is_decode, payload) = match trimmed_start.find(char::is_whitespace) {
        Some(ws_idx) => {
            let first = &trimmed_start[..ws_idx];
            let rest = trimmed_start[ws_idx..].trim_start();
            if first.eq_ignore_ascii_case("enc") {
                if rest.is_empty() {
                    return None;
                }
                (false, rest)
            } else if first.eq_ignore_ascii_case("dec") {
                let token = rest.trim_end();
                if token.is_empty() {
                    return None;
                }
                (true, token)
            } else {
                (false, trimmed_start)
            }
        }
        None => (false, trimmed_start),
    };

    if is_decode {
        let raw = b58_decode(payload)?;
        let decoded = String::from_utf8(raw).ok()?;
        if has_control_or_bidi(&decoded) {
            return None;
        }
        let byte_len = decoded.len();
        Some(OmniEvalResult {
            primary_output: decoded,
            subtitle: format!("Base58 decoded (Bitcoin/IPFS) · {} chars -> {byte_len} B", payload.len()),
            color: None,
        })
    } else {
        let encoded = b58_encode(payload.as_bytes());
        Some(OmniEvalResult {
            subtitle: format!(
                "Base58 encoded (Bitcoin/IPFS) · {} B -> {} chars",
                payload.len(),
                encoded.len()
            ),
            primary_output: encoded,
            color: None,
        })
    }
}

fn parse_strict_u128(s: &str) -> Option<u128> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u128>().ok()
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Exact `C(n, k)` using GCD cancellation before multiplication so `n <= 128` never spuriously overflows.
fn checked_comb(n: u128, k: u128) -> Option<u128> {
    let r = k.min(n.checked_sub(k)?);
    let mut res = 1u128;
    for i in 0..r {
        let mut num = n.checked_sub(i)?;
        let mut den = i.checked_add(1)?;
        let g1 = gcd_u128(num, den);
        num /= g1;
        den /= g1;
        let g2 = gcd_u128(res, den);
        res /= g2;
        den /= g2;
        if den != 1 {
            return None;
        }
        res = res.checked_mul(num)?;
    }
    Some(res)
}

fn checked_perm(n: u128, k: u128) -> Option<u128> {
    let start = n.checked_sub(k)?.checked_add(1)?;
    (start..=n).try_fold(1u128, |acc, factor| acc.checked_mul(factor))
}

/// Evaluate `comb <n> <k>` for `0 <= k <= n <= 128` using exact checked `u128` arithmetic.
pub(in crate::apps_and_store::omniray_dev) fn eval_comb(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    let mut parts = arg.split_whitespace();
    let (n_tok, k_tok) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let n = parse_strict_u128(n_tok)?;
    let k = parse_strict_u128(k_tok)?;
    if n > MAX_COMB_N || k > n {
        return None;
    }
    let c_nk = checked_comb(n, k)?;
    let p_str = match checked_perm(n, k) {
        Some(p) => p.to_string(),
        None => "overflow".to_string(),
    };
    Some(OmniEvalResult {
        primary_output: format!("{c_nk}"),
        subtitle: format!("C({n},{k}) = {c_nk} · P({n},{k}) = {p_str}"),
        color: None,
    })
}
