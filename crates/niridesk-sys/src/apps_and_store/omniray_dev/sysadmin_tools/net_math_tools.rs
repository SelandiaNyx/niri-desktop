//! Pure-Rust offline IPv6 CIDR calculator (`cidr6`), Crockford Base32 ULID codec/generator
//! (`ulid`), and FNV-1a 64/32-bit digest (`fnv`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_cidr6` (`cidr6 <addr/prefix>`): Overflow-safe `u128` IPv6 CIDR calculator requiring
//!     an explicit `/0..=128` prefix (no zone IDs, controls, or Bidi chars). Outputs RFC 5952
//!     canonical `net/p`, last address, prefix scope label, and `/64` subnet count (for `p <= 64`)
//!     or `2^(128-p)` address count (for `p > 64`). Reuses `sys_codec_tools::format_rfc5952`.
//!   - `eval_ulid` (`ulid <26-char-ulid | new | epoch_ms>`): Crockford Base32 ULID decoder
//!     (case-insensitive, folds `I`/`L` -> `1` and `O` -> `0`, rejects `U` and overflow above
//!     `7ZZZZZZZZZZZZZZZZZZZZZZZZZ`) returning UTC ISO-8601 + 48-bit Unix ms + 80-bit random hex
//!     + canonical Base32, plus CSPRNG generator (`ulid new` or `ulid <epoch_ms>`) backed by
//!       workspace `ring::rand::SystemRandom` (note: `niridesk-sys` uses `ring`, not `getrandom`
//!       directly). Reuses `omniray_snippets::unix_secs_to_ymd_hms`.
//!   - `eval_fnv` (`fnv <text>`): Pure stdlib FNV-1a 64-bit (`0xcbf29ce484222325` /
//!     `0x100000001b3`) and 32-bit (`0x811c9dc5` / `0x01000193`) hex & decimal digest with zero
//!     raw-text echo. Rejects empty, whitespace-only, oversized, control, and Bidi inputs.
//! - **Explicitly does NOT own**: Core IPv4/IPv6 CIDR & UUID v4 (`core_tools.rs`), IPv6 address
//!   inspector with zone IDs (`sys_codec_tools.rs`), SHA/CRC (`crypto_text_tools.rs`), network
//!   calls, subprocess spawns, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` / `.expect()`,
//!     zero `chunks_exact`, zero panics, zero new Cargo dependencies.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>`.
//!   - Reuses `crate::text_sanitize::is_bidi_or_invisible_format` for the canonical 17 Unicode
//!     Bidi/BOM/ZWSP format characters.

use std::net::Ipv6Addr;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};

use super::sys_codec_tools::format_rfc5952;
use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::apps_and_store::omniray_snippets::unix_secs_to_ymd_hms;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_CIDR6_INPUT_BYTES: usize = 128;
const MAX_ULID_INPUT_BYTES: usize = 64;
const MAX_ULID_MS: u64 = 0xFFFF_FFFF_FFFF; // 2^48 - 1 (281_474_976_710_655 ms)

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
const ULID_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const FNV64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV64_PRIME: u64 = 0x0000_0100_0000_01b3;
const FNV32_OFFSET_BASIS: u32 = 0x811c_9dc5;
const FNV32_PRIME: u32 = 0x0100_0193;

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn format_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(char::from(HEX_LOWER[usize::from(b >> 4)]));
        out.push(char::from(HEX_LOWER[usize::from(b & 0x0f)]));
    }
    out
}

fn parse_strict_u8(s: &str) -> Option<u8> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u8>().ok()
}

fn ipv6_prefix_mask(prefix: u8) -> u128 {
    // Guard `prefix == 0` so shift amount never equals bit width (128).
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - u32::from(prefix))
    }
}

fn classify_ipv6_scope(v6: Ipv6Addr) -> &'static str {
    let seg = v6.segments();
    if v6.is_unspecified() {
        "Unspecified"
    } else if v6.is_loopback() {
        "Loopback"
    } else if v6.to_ipv4_mapped().is_some() {
        "IPv4-mapped (::ffff:0:0/96)"
    } else if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        "Documentation (2001:db8::/32)"
    } else if (seg[0] & 0xffc0) == 0xfe80 {
        "Link-Local (fe80::/10)"
    } else if (seg[0] & 0xfe00) == 0xfc00 {
        "ULA (fc00::/7)"
    } else if v6.is_multicast() {
        "Multicast (ff00::/8)"
    } else if (seg[0] & 0xe000) == 0x2000 {
        "Global Unicast"
    } else {
        "Reserved / Special"
    }
}

fn format_cidr6_count(prefix: u8) -> String {
    if prefix <= 64 {
        let exp = 64 - u32::from(prefix);
        if exp == 0 {
            "1 /64 subnet".to_string()
        } else if exp <= 32 {
            let n = 1u64 << exp;
            format!("{n} /64 subnets (2^{exp})")
        } else {
            format!("2^{exp} /64 subnets")
        }
    } else {
        let host_bits = 128 - u32::from(prefix);
        if host_bits == 0 {
            "1 addr (2^0)".to_string()
        } else if host_bits <= 32 {
            let n = 1u64 << host_bits;
            format!("{n} addrs (2^{host_bits})")
        } else {
            format!("2^{host_bits} addrs")
        }
    }
}

/// Evaluate `cidr6 <addr/prefix>` returning RFC 5952 canonical `net/p`, last address, scope,
/// and `/64` subnet count (for `p <= 64`) or address count (for `p > 64`).
pub(in crate::apps_and_store::omniray_dev) fn eval_cidr6(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_CIDR6_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
        || arg.contains('%')
    {
        return None;
    }

    let (addr_str, prefix_str) = arg.split_once('/')?;
    if prefix_str.contains('/') {
        return None;
    }
    let prefix = parse_strict_u8(prefix_str)?;
    if prefix > 128 {
        return None;
    }

    let ip: Ipv6Addr = addr_str.parse().ok()?;
    let mask = ipv6_prefix_mask(prefix);
    let net_u128 = u128::from(ip) & mask;
    let last_u128 = net_u128 | !mask;
    let net_addr = Ipv6Addr::from(net_u128);
    let last_addr = Ipv6Addr::from(last_u128);

    let net_str = format_rfc5952(net_addr);
    let last_str = format_rfc5952(last_addr);
    // Classify the masked network prefix so scope reflects the actual CIDR block.
    let scope = classify_ipv6_scope(net_addr);
    let count_label = format_cidr6_count(prefix);

    Some(OmniEvalResult {
        primary_output: format!("{net_str}/{prefix}"),
        subtitle: format!("{scope} · last {last_str} · {count_label}"),
        color: None,
    })
}

fn crockford_decode_char(b: u8) -> Option<u8> {
    match b {
        b'0' | b'O' | b'o' => Some(0),
        b'1' | b'I' | b'i' | b'L' | b'l' => Some(1),
        b'2' => Some(2),
        b'3' => Some(3),
        b'4' => Some(4),
        b'5' => Some(5),
        b'6' => Some(6),
        b'7' => Some(7),
        b'8' => Some(8),
        b'9' => Some(9),
        b'A' | b'a' => Some(10),
        b'B' | b'b' => Some(11),
        b'C' | b'c' => Some(12),
        b'D' | b'd' => Some(13),
        b'E' | b'e' => Some(14),
        b'F' | b'f' => Some(15),
        b'G' | b'g' => Some(16),
        b'H' | b'h' => Some(17),
        b'J' | b'j' => Some(18),
        b'K' | b'k' => Some(19),
        b'M' | b'm' => Some(20),
        b'N' | b'n' => Some(21),
        b'P' | b'p' => Some(22),
        b'Q' | b'q' => Some(23),
        b'R' | b'r' => Some(24),
        b'S' | b's' => Some(25),
        b'T' | b't' => Some(26),
        b'V' | b'v' => Some(27),
        b'W' | b'w' => Some(28),
        b'X' | b'x' => Some(29),
        b'Y' | b'y' => Some(30),
        b'Z' | b'z' => Some(31),
        // Rejects `U`/`u`, hyphens, whitespace, and non-ASCII bytes.
        _ => None,
    }
}

/// Encode a 128-bit ULID value into 26 uppercase Crockford Base32 characters.
pub(super) fn ulid_encode(mut value: u128) -> String {
    let mut digits = [0u8; 26];
    for slot in digits.iter_mut().rev() {
        *slot = ULID_ALPHABET[(value & 0x1f) as usize];
        value >>= 5;
    }
    let mut out = String::with_capacity(26);
    for b in digits {
        out.push(char::from(b));
    }
    out
}

/// Decode a 26-char Crockford Base32 ULID string, rejecting `U` and overflow past `7ZZZ...Z`.
pub(super) fn ulid_decode(input: &str) -> Option<u128> {
    let bytes = input.as_bytes();
    if bytes.len() != 26 {
        return None;
    }
    // 26 Base32 chars hold 130 bits; the top 2 bits must be zero (first digit <= 7).
    let first = crockford_decode_char(*bytes.first()?)?;
    if first > 7 {
        return None;
    }
    let mut value = u128::from(first);
    for &b in &bytes[1..] {
        let digit = crockford_decode_char(b)?;
        value = (value << 5) | u128::from(digit);
    }
    Some(value)
}

fn format_unix_ms_iso_utc(ms: u64) -> String {
    // Max 48-bit `ms / 1000` is ~2.8e11, well within `i64::MAX`.
    let secs = (ms / 1000) as i64;
    let rem_ms = ms % 1000;
    let (year, month, day, hour, minute, second) = unix_secs_to_ymd_hms(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{rem_ms:03}Z")
}

fn generate_ulid_for_ms(ms: u64) -> Option<OmniEvalResult> {
    if ms > MAX_ULID_MS {
        return None;
    }
    let rng = SystemRandom::new();
    let mut rand_bytes = [0u8; 10];
    rng.fill(&mut rand_bytes).ok()?;
    let ts_be = ms.to_be_bytes();
    let mut buf = [0u8; 16];
    buf[..6].copy_from_slice(&ts_be[2..8]);
    buf[6..].copy_from_slice(&rand_bytes);
    let ulid_str = ulid_encode(u128::from_be_bytes(buf));
    let iso = format_unix_ms_iso_utc(ms);
    let rand_hex = format_hex_lower(&rand_bytes);
    Some(OmniEvalResult {
        primary_output: ulid_str,
        subtitle: format!("ULID generated · {iso} · ms {ms} · rand {rand_hex}"),
        color: None,
    })
}

/// Evaluate `ulid <26-char-ulid | new | epoch_ms>` (Crockford Base32 decoder & CSPRNG generator).
pub(in crate::apps_and_store::omniray_dev) fn eval_ulid(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_ULID_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    if arg.eq_ignore_ascii_case("new") {
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
        let ms = u64::try_from(now_ms).ok()?;
        return generate_ulid_for_ms(ms);
    }

    // Check 26-char ULID decode before numeric `epoch_ms` so zero-padded nil ULIDs decode.
    if arg.len() == 26 {
        let value = ulid_decode(arg)?;
        let buf = value.to_be_bytes();
        let ms = (value >> 80) as u64;
        let iso = format_unix_ms_iso_utc(ms);
        let rand_hex = format_hex_lower(&buf[6..]);
        let canonical = ulid_encode(value);
        return Some(OmniEvalResult {
            primary_output: iso,
            subtitle: format!("ULID decoded · ms {ms} · rand {rand_hex} · canonical {canonical}"),
            color: None,
        });
    }

    if arg.len() <= 16 && arg.bytes().all(|b| b.is_ascii_digit()) {
        let ms: u64 = arg.parse().ok()?;
        return generate_ulid_for_ms(ms);
    }

    None
}

/// Compute pure stdlib FNV-1a 64-bit digest.
pub(super) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV64_OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV64_PRIME);
    }
    hash
}

/// Compute pure stdlib FNV-1a 32-bit digest.
pub(super) fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash = FNV32_OFFSET_BASIS;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(FNV32_PRIME);
    }
    hash
}

/// Evaluate `fnv <text>` returning FNV-1a 64-bit and 32-bit hex & decimal digests without echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_fnv(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.trim().is_empty()
        || arg.len() > MAX_DEV_INPUT_BYTES
        || has_control_or_bidi(arg)
    {
        return None;
    }

    let bytes = arg.as_bytes();
    let h64 = fnv1a_64(bytes);
    let h32 = fnv1a_32(bytes);
    let byte_len = bytes.len();

    Some(OmniEvalResult {
        primary_output: format!("0x{h64:016x}"),
        subtitle: format!("FNV-1a 64-bit dec {h64} · 32-bit 0x{h32:08x} (dec {h32}) · {byte_len} B"),
        color: None,
    })
}
