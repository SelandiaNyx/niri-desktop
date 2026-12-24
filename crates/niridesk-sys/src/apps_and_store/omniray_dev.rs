//! Pure-Rust Omni-Ray Offline Developer & Sysadmin Toolkit (`omniray_dev`).
//!
//! - **What this file owns**:
//!   1. **POSIX `chmod` converter**: octal (`755`, `0644`, `4755`, `1777`) <-> symbolic
//!      (`rwxr-xr-x`, `-rw-r--r--`, `rwsr-xr-x`, `rwxrwxrwt`) and `u=..., g=..., o=...` summary.
//!   2. **IPv4 CIDR subnet calculator**: `[cidr ]<a.b.c.d>/<0..=32>` returning network, netmask,
//!      usable host range (RFC 3021 `/31` and single-host `/32` aware), broadcast, and host count.
//!   3. **Base64 encode/decode**: `b64`/`base64` and `b64dec`/`unbase64` (standard & URL-safe,
//!      padded & unpadded, capped at 4096 input bytes).
//!   4. **RFC 3986 Percent URL encode/decode**: `urlencode` and `urldecode` (strict `%XX`, UTF-8).
//!   5. **SHA-256 digest**: `sha256 <text>` via workspace `ring::digest::SHA256` (4096-byte cap).
//!   6. **Cryptographic UUID v4**: exact `uuid` / `uuid4` via `ring::rand::SystemRandom`.
//! - **Explicitly does NOT own**: Math/unit/timestamp evaluation (`omniray_eval.rs`) or CSS color
//!   parsing (`omniray_colors.rs`).
//! - **Safety invariants**: Zero network calls, zero subprocess spawns, zero new Cargo crates,
//!   bounded input sizes (`MAX_DEV_INPUT_BYTES = 4096`), and strict non-panicking parsing.

use std::net::Ipv4Addr;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};

use super::omniray_eval::OmniEvalResult;

const MAX_DEV_INPUT_BYTES: usize = 4096;

/// Try evaluating `trimmed` as an offline developer or sysadmin utility command.
pub fn try_eval_dev_tool(trimmed: &str) -> Option<OmniEvalResult> {
    if trimmed.is_empty() || trimmed.len() > MAX_DEV_INPUT_BYTES + 16 {
        return None;
    }

    if trimmed.eq_ignore_ascii_case("uuid") || trimmed.eq_ignore_ascii_case("uuid4") {
        return eval_uuid_v4();
    }

    if let Some((cmd, arg)) = split_cmd_and_arg(trimmed) {
        let lower_cmd = cmd.to_ascii_lowercase();
        match lower_cmd.as_str() {
            "chmod" => return eval_chmod(arg.trim()),
            "cidr" => return eval_ipv4_cidr(arg.trim()),
            "b64" | "base64" => return eval_b64_encode(arg),
            "b64dec" | "unbase64" => return eval_b64_decode(arg.trim()),
            "urlencode" => return eval_url_encode(arg),
            "urldecode" => return eval_url_decode(arg.trim()),
            "sha256" => return eval_sha256(arg),
            _ => {}
        }
    }

    // Bare IPv4 CIDR notation without `cidr ` prefix (e.g. `192.168.1.10/24`).
    if !trimmed.contains(char::is_whitespace) && trimmed.contains('/') {
        return eval_ipv4_cidr(trimmed);
    }

    None
}

fn split_cmd_and_arg(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let cmd = &input[..idx];
    let rest = &input[idx + 1..];
    if cmd.is_empty() || rest.is_empty() || rest.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    Some((cmd, rest))
}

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

fn eval_chmod(arg: &str) -> Option<OmniEvalResult> {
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

fn eval_ipv4_cidr(arg: &str) -> Option<OmniEvalResult> {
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

fn eval_b64_encode(payload: &str) -> Option<OmniEvalResult> {
    let encoded = STANDARD.encode(payload.as_bytes());
    let in_len = payload.len();
    let out_len = encoded.len();
    Some(OmniEvalResult {
        primary_output: encoded,
        subtitle: format!("Base64 ({in_len} B -> {out_len} chars)"),
        color: None,
    })
}

fn eval_b64_decode(payload: &str) -> Option<OmniEvalResult> {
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

fn eval_url_encode(payload: &str) -> Option<OmniEvalResult> {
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

fn eval_url_decode(payload: &str) -> Option<OmniEvalResult> {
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

fn eval_sha256(payload: &str) -> Option<OmniEvalResult> {
    let sum = digest(&SHA256, payload.as_bytes());
    let hex: String = sum.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let in_len = payload.len();
    Some(OmniEvalResult {
        primary_output: hex,
        subtitle: format!("SHA-256 ({in_len} B)"),
        color: None,
    })
}

fn eval_uuid_v4() -> Option<OmniEvalResult> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chmod_converts_octal_symbolic_and_special_bits() {
        let r755 = try_eval_dev_tool("chmod 755").unwrap();
        assert_eq!(r755.primary_output, "rwxr-xr-x");
        assert_eq!(r755.subtitle, "0755 · u=rwx, g=rx, o=rx");

        let r0644 = try_eval_dev_tool("chmod 0644").unwrap();
        assert_eq!(r0644.primary_output, "rw-r--r--");
        assert!(r0644.subtitle.starts_with("0644"));

        let r4755 = try_eval_dev_tool("chmod 4755").unwrap();
        assert_eq!(r4755.primary_output, "rwsr-xr-x");

        let r1777 = try_eval_dev_tool("chmod 1777").unwrap();
        assert_eq!(r1777.primary_output, "rwxrwxrwt");

        let sym = try_eval_dev_tool("chmod -rw-r--r--").unwrap();
        assert_eq!(sym.primary_output, "0644");
        assert!(sym.subtitle.starts_with("-rw-r--r--"));

        assert!(try_eval_dev_tool("chmod 888").is_none());
        assert!(try_eval_dev_tool("chmod").is_none());
        assert!(try_eval_dev_tool("firefox").is_none());
    }

    #[test]
    fn ipv4_cidr_handles_normal_31_32_and_0_prefixes() {
        let c24 = try_eval_dev_tool("192.168.1.42/24").unwrap();
        assert_eq!(c24.primary_output, "192.168.1.0/24");
        assert!(c24.subtitle.contains("Mask 255.255.255.0"));
        assert!(c24.subtitle.contains("192.168.1.1 - 192.168.1.254"));
        assert!(c24.subtitle.contains("Hosts 254"));

        let c31 = try_eval_dev_tool("cidr 10.0.0.1/31").unwrap();
        assert_eq!(c31.primary_output, "10.0.0.0/31");
        assert!(c31.subtitle.contains("RFC 3021"));
        assert!(c31.subtitle.contains("Hosts 2"));

        let c32 = try_eval_dev_tool("10.0.0.9/32").unwrap();
        assert_eq!(c32.primary_output, "10.0.0.9/32");
        assert!(c32.subtitle.contains("Hosts 1"));

        let c0 = try_eval_dev_tool("1.2.3.4/0").unwrap();
        assert_eq!(c0.primary_output, "0.0.0.0/0");
        assert!(c0.subtitle.contains("Mask 0.0.0.0"));

        assert!(try_eval_dev_tool("192.168.1.0/33").is_none());
    }

    #[test]
    fn base64_url_sha256_and_uuid_v4_work_offline() {
        let enc = try_eval_dev_tool("b64 hello").unwrap();
        assert_eq!(enc.primary_output, "aGVsbG8=");
        assert_eq!(try_eval_dev_tool("b64dec aGVsbG8=").unwrap().primary_output, "hello");
        assert_eq!(try_eval_dev_tool("unbase64 aGVsbG8").unwrap().primary_output, "hello");
        assert!(try_eval_dev_tool("b64dec !!!invalid!!!").is_none());

        let uenc = try_eval_dev_tool("urlencode a+b 你好").unwrap();
        assert_eq!(uenc.primary_output, "a%2Bb%20%E4%BD%A0%E5%A5%BD");
        assert_eq!(
            try_eval_dev_tool("urldecode a%2Bb%20%E4%BD%A0%E5%A5%BD")
                .unwrap()
                .primary_output,
            "a+b 你好"
        );
        assert!(try_eval_dev_tool("urldecode %ZZ").is_none());

        let h = try_eval_dev_tool("sha256 hello").unwrap();
        assert_eq!(
            h.primary_output,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );

        let u1 = try_eval_dev_tool("uuid").unwrap().primary_output;
        let u2 = try_eval_dev_tool("UUID4").unwrap().primary_output;
        assert_eq!(u1.len(), 36);
        assert_eq!(&u1[14..15], "4");
        assert!(matches!(&u1[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(u1, u2);
    }
}
