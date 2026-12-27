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
//!   (`sysadmin_tools/`).
//! - **Safety invariants**: Zero network calls, zero subprocess spawns, bounded input lengths
//!   enforced by the `omniray_dev` dispatcher, and strict non-panicking parsing.

use std::net::{Ipv4Addr, Ipv6Addr};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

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
    if compact.is_empty() {
        return None;
    }
    let bytes = STANDARD
        .decode(&compact)
        .or_else(|_| STANDARD_NO_PAD.decode(&compact))
        .or_else(|_| URL_SAFE.decode(&compact))
        .or_else(|_| URL_SAFE_NO_PAD.decode(&compact))
        .ok()?;
    let n = bytes.len();
    let bytes = match String::from_utf8(bytes) {
        Ok(text)
            if !text.chars().any(|c| {
                (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                    || is_bidi_or_invisible_format(c)
            }) =>
        {
            return Some(OmniEvalResult {
                primary_output: text,
                subtitle: format!("Base64 decoded ({n} B · UTF-8)"),
                color: None,
            });
        }
        Ok(text) => text.into_bytes(),
        Err(err) => err.into_bytes(),
    };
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
    if payload.is_empty() {
        return None;
    }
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
    if text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\n' | '\r' | '\t')) || is_bidi_or_invisible_format(c)
    }) {
        return None;
    }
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

/// POSIX `umask` calculator showing default newly-created file (`0666 & !mask`) and
/// directory (`0777 & !mask`) permissions.
pub(super) fn eval_umask(arg: &str) -> Option<OmniEvalResult> {
    if !(3..=4).contains(&arg.len()) || !arg.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        return None;
    }
    let mask = u16::from_str_radix(arg, 8).ok()?;
    if mask > 0o777 {
        return None;
    }
    let file_mode = 0o666 & !mask;
    let dir_mode = 0o777 & !mask;
    let (file_sym, _) = mode_bits_to_symbolic(file_mode);
    let (dir_sym, _) = mode_bits_to_symbolic(dir_mode);
    Some(OmniEvalResult {
        primary_output: format!("file {file_mode:04o} ({file_sym}) · dir {dir_mode:04o} ({dir_sym})"),
        subtitle: format!("umask {mask:04o} · Files -{file_sym} · Dirs d{dir_sym}"),
        color: None,
    })
}

fn classify_ipv6_scope(addr: Ipv6Addr) -> &'static str {
    let segs = addr.segments();
    if addr.is_unspecified() {
        "Unspecified"
    } else if addr.is_loopback() {
        "Loopback"
    } else if addr.is_multicast() {
        "Multicast"
    } else if (segs[0] & 0xffc0) == 0xfe80 {
        "Link-Local"
    } else if (segs[0] & 0xfe00) == 0xfc00 {
        "Unique Local (ULA)"
    } else if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        "Documentation"
    } else {
        "Global Unicast"
    }
}

/// IPv6 CIDR subnet calculator (`[cidr ]<ipv6>/<0..=128>`) with overflow-safe `u128` masking.
pub(super) fn eval_ipv6_cidr(arg: &str) -> Option<OmniEvalResult> {
    let (ip_str, prefix_str) = arg.split_once('/')?;
    if prefix_str.is_empty() || !prefix_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix: u8 = prefix_str.parse().ok()?;
    if prefix > 128 {
        return None;
    }
    let ip: Ipv6Addr = ip_str.parse().ok()?;
    let ip_u128 = u128::from(ip);
    let mask_u128 = match prefix {
        0 => 0_u128,
        128 => u128::MAX,
        p => u128::MAX << (128 - p),
    };
    let net_u128 = ip_u128 & mask_u128;
    let last_u128 = net_u128 | !mask_u128;
    let net = Ipv6Addr::from(net_u128);
    let last = Ipv6Addr::from(last_u128);
    let scope = classify_ipv6_scope(ip);
    let host_bits = 128 - u32::from(prefix);
    let addrs_label = if host_bits < 32 {
        (1_u64 << host_bits).to_string()
    } else {
        format!("2^{host_bits}")
    };
    Some(OmniEvalResult {
        primary_output: format!("{net}/{prefix}"),
        subtitle: format!("{scope} · Range {net} - {last} · Addrs {addrs_label}"),
        color: None,
    })
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

fn format_compact_decimal(val: f64) -> String {
    if (val - val.round()).abs() < 1e-6 {
        format!("{:.0}", val.round())
    } else {
        let s = format!("{val:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// HiDPI logical viewport calculator matching strict `<W>x<H> @ <scale>[x|%]`.
pub(super) fn eval_hidpi_viewport(trimmed: &str) -> Option<OmniEvalResult> {
    let (res_part, scale_part) = trimmed.split_once('@')?;
    let res_norm = res_part.trim().replace('×', "x").to_ascii_lowercase();
    let (w_str, h_str) = res_norm.split_once('x')?;
    let w_str = w_str.trim();
    let h_str = h_str.trim();
    if w_str.is_empty()
        || h_str.is_empty()
        || !w_str.bytes().all(|b| b.is_ascii_digit())
        || !h_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let w: u32 = w_str.parse().ok()?;
    let h: u32 = h_str.parse().ok()?;
    if w == 0 || h == 0 || w > 65_535 || h > 65_535 {
        return None;
    }

    let raw_scale = scale_part.trim();
    let scale = if let Some(pct) = raw_scale.strip_suffix('%') {
        pct.trim().parse::<f64>().ok()? / 100.0
    } else {
        let cleaned = raw_scale
            .strip_suffix('x')
            .or_else(|| raw_scale.strip_suffix('X'))
            .or_else(|| raw_scale.strip_suffix('×'))
            .unwrap_or(raw_scale);
        cleaned.trim().parse::<f64>().ok()?
    };
    if !scale.is_finite() || !(0.25..=8.0).contains(&scale) {
        return None;
    }

    let log_w = f64::from(w) / scale;
    let log_h = f64::from(h) / scale;
    let g = gcd_u32(w, h);
    let mp = (f64::from(w) * f64::from(h)) / 1_000_000.0;
    Some(OmniEvalResult {
        primary_output: format!(
            "{}×{}",
            format_compact_decimal(log_w),
            format_compact_decimal(log_h)
        ),
        subtitle: format!(
            "{w}×{h} @ {}× · {}:{} · {mp:.2} MP",
            format_compact_decimal(scale),
            w / g,
            h / g
        ),
        color: None,
    })
}
