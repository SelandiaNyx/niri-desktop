//! Core offline developer & sysadmin utilities for `omniray_dev`.
//!
//! - **What this file owns**:
//!   1. **POSIX `chmod` converter**: octal (`755`, `0644`, `4755`, `1777`) <-> symbolic
//!      (`rwxr-xr-x`, `-rw-r--r--`, `rwsr-xr-x`, `rwxrwxrwt`) and `u=..., g=..., o=...` summary.
//!   2. **IPv4 CIDR subnet calculator**: `[cidr ]<a.b.c.d>/<0..=32>` returning network, netmask,
//!      usable host range (RFC 3021 `/31` and single-host `/32` aware), broadcast, and host count.
//!   3. **Base64 encode/decode**: `b64`/`base64` and `b64dec`/`unbase64` (standard & URL-safe,
//!      padded & unpadded).
//!   4. **RFC 3986 Percent URL encode/decode**: `urlencode` and `urldecode` (strict `%XX`, UTF-8).
//!   5. **SHA-256 digest**: `sha256 <text>` via workspace `ring::digest::SHA256`.
//!   6. **Cryptographic UUID v4**: exact `uuid` / `uuid4` via `ring::rand::SystemRandom`.
//! - **Explicitly does NOT own**: Cron, HTTP status, errno, signal, or Unicode tools
//!   (`sysadmin_tools.rs`).
//! - **Safety invariants**: Zero network calls, zero subprocess spawns, bounded input lengths
//!   enforced by the `omniray_dev` dispatcher, and strict non-panicking parsing.

use std::net::Ipv4Addr;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};

use crate::apps_and_store::omniray_eval::OmniEvalResult;

fn triad_to_symbolic(bits: u8, special_bit: bool, special_lo: char, special_hi: char) -> String {
    let r = if bits & 0b100 != 0 { 'r' } else { '-' };
    let w = if bits & 0b010 != 0 { 'w' } else { '-' };
    let x = match (bits & 0b001 != 0, special_bit) {
        (true, true) => special_lo,
        (false, true) => special_hi,
        (true, false) => 'x',
        (false, false) => '-',
    };
    let mut s = String::with_capacity(3);
    s.push(r);
    s.push(w);
    s.push(x);
    s
}

fn format_mode_clause(bits: u8) -> String {
    let mut s = String::with_capacity(3);
    if bits & 0b100 != 0 {
        s.push('r');
    }
    if bits & 0b010 != 0 {
        s.push('w');
    }
    if bits & 0b001 != 0 {
        s.push('x');
    }
    if s.is_empty() {
        s.push('-');
    }
    s
}

fn mode_bits_to_symbolic(mode: u16) -> (String, String) {
    let special = (mode >> 9) & 0b111;
    let u = ((mode >> 6) & 0b111) as u8;
    let g = ((mode >> 3) & 0b111) as u8;
    let o = (mode & 0b111) as u8;

    let mut sym = String::with_capacity(9);
    sym.push_str(&triad_to_symbolic(u, special & 0b100 != 0, 's', 'S'));
    sym.push_str(&triad_to_symbolic(g, special & 0b010 != 0, 's', 'S'));
    sym.push_str(&triad_to_symbolic(o, special & 0b001 != 0, 't', 'T'));

    let clauses = format!(
        "u={}, g={}, o={}",
        format_mode_clause(u),
        format_mode_clause(g),
        format_mode_clause(o)
    );
    (sym, clauses)
}

fn parse_symbolic_mode(raw: &str) -> Option<u16> {
    let chars: Vec<char> = raw.chars().collect();
    let triad_slice = match chars.len() {
        9 => &chars[..],
        10 if matches!(chars[0], '-' | 'd' | 'l' | 'b' | 'c' | 'p' | 's') => &chars[1..],
        _ => return None,
    };

    let parse_triad = |t: &[char], is_sticky: bool| -> Option<(u8, bool)> {
        let r = match t[0] {
            'r' => 0b100,
            '-' => 0,
            _ => return None,
        };
        let w = match t[1] {
            'w' => 0b010,
            '-' => 0,
            _ => return None,
        };
        let (x, sp) = if is_sticky {
            match t[2] {
                'x' => (0b001, false),
                '-' => (0, false),
                't' => (0b001, true),
                'T' => (0, true),
                _ => return None,
            }
        } else {
            match t[2] {
                'x' => (0b001, false),
                '-' => (0, false),
                's' => (0b001, true),
                'S' => (0, true),
                _ => return None,
            }
        };
        Some((r | w | x, sp))
    };

    let (u, suid) = parse_triad(&triad_slice[0..3], false)?;
    let (g, sgid) = parse_triad(&triad_slice[3..6], false)?;
    let (o, sticky) = parse_triad(&triad_slice[6..9], true)?;
    let special = (u16::from(suid) << 2) | (u16::from(sgid) << 1) | u16::from(sticky);
    Some((special << 9) | (u16::from(u) << 6) | (u16::from(g) << 3) | u16::from(o))
}

pub(super) fn eval_chmod(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() {
        return None;
    }

    if (3..=4).contains(&arg.len()) && arg.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        let mode = u16::from_str_radix(arg, 8).ok()?;
        let (sym, clauses) = mode_bits_to_symbolic(mode);
        let octal = format!("{mode:04o}");
        return Some(OmniEvalResult {
            primary_output: sym,
            subtitle: format!("{octal} · {clauses}"),
            color: None,
        });
    }

    let mode = parse_symbolic_mode(arg)?;
    let (sym, clauses) = mode_bits_to_symbolic(mode);
    let octal = format!("{mode:04o}");
    let lead = if arg.len() == 10 {
        arg.chars().next().unwrap_or('-')
    } else {
        '-'
    };
    Some(OmniEvalResult {
        primary_output: octal,
        subtitle: format!("{lead}{sym} · {clauses}"),
        color: None,
    })
}

pub(super) fn eval_ipv4_cidr(arg: &str) -> Option<OmniEvalResult> {
    let (ip_str, prefix_str) = arg.split_once('/')?;
    if prefix_str.is_empty() || !prefix_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix: u8 = prefix_str.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let ip: Ipv4Addr = ip_str.parse().ok()?;
    let ip_u32 = u32::from(ip);
    let mask_u32 = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    let net_u32 = ip_u32 & mask_u32;
    let bcast_u32 = net_u32 | !mask_u32;
    let net = Ipv4Addr::from(net_u32);
    let mask = Ipv4Addr::from(mask_u32);
    let bcast = Ipv4Addr::from(bcast_u32);

    let (range_text, usable_count): (String, u64) = match prefix {
        32 => (format!("{net}"), 1),
        31 => (format!("{net} - {bcast} (RFC 3021)"), 2),
        _ => {
            let first = Ipv4Addr::from(net_u32.saturating_add(1));
            let last = Ipv4Addr::from(bcast_u32.saturating_sub(1));
            let total = 1_u64 << (32 - prefix);
            (format!("{first} - {last}"), total.saturating_sub(2))
        }
    };

    Some(OmniEvalResult {
        primary_output: format!("{net}/{prefix}"),
        subtitle: format!("Mask {mask} · Range {range_text} · Bcast {bcast} · Hosts {usable_count}"),
        color: None,
    })
}

pub(super) fn eval_b64_encode(payload: &str) -> Option<OmniEvalResult> {
    let encoded = STANDARD.encode(payload.as_bytes());
    let in_len = payload.len();
    let out_len = encoded.len();
    Some(OmniEvalResult {
        primary_output: encoded,
        subtitle: format!("Base64 ({in_len} B -> {out_len} chars)"),
        color: None,
    })
}

pub(super) fn eval_b64_decode(payload: &str) -> Option<OmniEvalResult> {
    if payload.is_empty() {
        return None;
    }
    let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = STANDARD
        .decode(&compact)
        .or_else(|_| STANDARD_NO_PAD.decode(&compact))
        .or_else(|_| URL_SAFE.decode(&compact))
        .or_else(|_| URL_SAFE_NO_PAD.decode(&compact))
        .ok()?;
    let n = bytes.len();
    if let Ok(text) = String::from_utf8(bytes.clone())
        && !text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Some(OmniEvalResult {
            primary_output: text,
            subtitle: format!("Base64 decoded ({n} B · UTF-8)"),
            color: None,
        });
    }
    let hex_preview: String = bytes.iter().take(64).map(|b| format!("{b:02x}")).collect();
    let suffix = if n > 64 { "…" } else { "" };
    Some(OmniEvalResult {
        primary_output: format!("{hex_preview}{suffix}"),
        subtitle: format!("Base64 decoded ({n} B · binary hex)"),
        color: None,
    })
}

pub(super) fn eval_url_encode(payload: &str) -> Option<OmniEvalResult> {
    let mut out = String::with_capacity(payload.len());
    for &b in payload.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    let in_len = payload.len();
    let out_len = out.len();
    Some(OmniEvalResult {
        primary_output: out,
        subtitle: format!("RFC 3986 URL encoded ({in_len} B -> {out_len} chars)"),
        color: None,
    })
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn eval_url_decode(payload: &str) -> Option<OmniEvalResult> {
    let raw = payload.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            if i + 2 >= raw.len() {
                return None;
            }
            let hi = hex_nibble(raw[i + 1])?;
            let lo = hex_nibble(raw[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    let text = String::from_utf8(out).ok()?;
    let out_len = text.len();
    Some(OmniEvalResult {
        primary_output: text,
        subtitle: format!("RFC 3986 URL decoded ({out_len} B · UTF-8)"),
        color: None,
    })
}

pub(super) fn eval_sha256(payload: &str) -> Option<OmniEvalResult> {
    let sum = digest(&SHA256, payload.as_bytes());
    let hex: String = sum.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let in_len = payload.len();
    Some(OmniEvalResult {
        primary_output: hex,
        subtitle: format!("SHA-256 ({in_len} B)"),
        color: None,
    })
}

pub(super) fn eval_uuid_v4() -> Option<OmniEvalResult> {
    let rng = SystemRandom::new();
    let mut b = [0_u8; 16];
    rng.fill(&mut b).ok()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    );
    Some(OmniEvalResult {
        primary_output: uuid,
        subtitle: "UUID v4 (RFC 4122 · CSPRNG)".to_string(),
        color: None,
    })
}
