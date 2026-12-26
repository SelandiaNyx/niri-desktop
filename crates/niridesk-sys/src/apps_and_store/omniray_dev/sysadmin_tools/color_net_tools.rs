//! Pure-Rust offline WCAG 2.1 color contrast calculator, IPv4 CIDR subnet splitter, and
//! RFC 3492 Punycode IDN converter for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_contrast` (`contrast <#fg #bg>` or `contrast fg bg`): Exact WCAG 2.1 relative
//!     luminance (`0.2126 R + 0.7152 G + 0.0722 B`, sRGB threshold `0.04045`) and ratio
//!     `(L1 + 0.05) / (L2 + 0.05)` with AAA/AA/AA-Large/Fail grading.
//!   - `eval_subnet` (`subnet <ipv4/prefix> <target>`): Equal IPv4 CIDR splitter by `/new_prefix`
//!     (`base < new <= 32`) or power-of-2 count (`2..=65536`), with RFC 3021 `/31 = 2`, `/32 = 1`.
//!   - `eval_puny` (`puny <label_or_domain>`): Bidirectional RFC 3492 Punycode IDN converter
//!     auto-detecting `xn--` ASCII labels (decode -> Unicode) and non-ASCII labels (encode -> ACE)
//!     across dot-separated domains (`<= 253` chars total, `<= 63` bytes per ASCII label).
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR (`core_tools.rs`), CSS color swatch
//!   parsing (`omniray_colors.rs`), network calls, subprocess spawns, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics, zero new Cargo dependencies.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>`.
//!   - Rejects controls and canonical 17 Unicode Bidi/BOM/ZWSP chars on input and decoded Punycode
//!     output; all RFC 3492 arithmetic uses checked integer operations.

use std::net::Ipv4Addr;

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_DOMAIN_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;
const MAX_SUBNET_COUNT: u64 = 65_536;
const MAX_DISPLAY_SUBNETS: u64 = 4;

// RFC 3492 §5 Punycode bootstring parameters.
const PUNY_BASE: u32 = 36;
const PUNY_TMIN: u32 = 1;
const PUNY_TMAX: u32 = 26;
const PUNY_SKEW: u32 = 38;
const PUNY_DAMP: u32 = 700;
const PUNY_INITIAL_BIAS: u32 = 72;
const PUNY_INITIAL_N: u32 = 0x80;
const PUNY_DELIMITER: char = '-';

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

/// Strictly parse 3- or 6-digit ASCII hex color with optional single leading `#`.
fn parse_hex_rgb(token: &str) -> Option<(u8, u8, u8)> {
    let hex = token.strip_prefix('#').unwrap_or(token);
    match *hex.as_bytes() {
        [r, g, b] => Some((hex_nibble(r)? * 17, hex_nibble(g)? * 17, hex_nibble(b)? * 17)),
        [r1, r2, g1, g2, b1, b2] => Some((
            (hex_nibble(r1)? << 4) | hex_nibble(r2)?,
            (hex_nibble(g1)? << 4) | hex_nibble(g2)?,
            (hex_nibble(b1)? << 4) | hex_nibble(b2)?,
        )),
        _ => None,
    }
}

/// Convert an 8-bit sRGB channel to linear light per WCAG 2.1 (`<= 0.04045` linear segment).
fn srgb_to_linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(r: u8, g: u8, b: u8) -> f64 {
    0.2126 * srgb_to_linear(r) + 0.7152 * srgb_to_linear(g) + 0.0722 * srgb_to_linear(b)
}

/// Evaluate `contrast <#fg #bg>` (or `contrast fg bg`) using exact WCAG 2.1 luminance ratio.
pub(in crate::apps_and_store::omniray_dev) fn eval_contrast(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    let mut parts = arg.split_whitespace();
    let (fg_raw, bg_raw) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (fg_r, fg_g, fg_b) = parse_hex_rgb(fg_raw)?;
    let (bg_r, bg_g, bg_b) = parse_hex_rgb(bg_raw)?;

    let (lum_fg, lum_bg) = (
        relative_luminance(fg_r, fg_g, fg_b),
        relative_luminance(bg_r, bg_g, bg_b),
    );
    let ratio = (lum_fg.max(lum_bg) + 0.05) / (lum_fg.min(lum_bg) + 0.05);
    if !ratio.is_finite() {
        return None;
    }
    let grade = if ratio >= 7.0 {
        "AAA (>=7.0)"
    } else if ratio >= 4.5 {
        "AA (>=4.5)"
    } else if ratio >= 3.0 {
        "AA-Large (>=3.0)"
    } else {
        "Fail (<3.0)"
    };
    Some(OmniEvalResult {
        primary_output: format!("{ratio:.2}:1"),
        subtitle: format!(
            "WCAG {grade} · #{fg_r:02X}{fg_g:02X}{fg_b:02X} vs #{bg_r:02X}{bg_g:02X}{bg_b:02X}"
        ),
        color: None,
    })
}

fn ipv4_prefix_mask(prefix: u32) -> u32 {
    // `prefix` is validated in `0..=32`; guard `0` to avoid shift-by-32 overflow.
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    }
}

fn parse_strict_digits_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

/// Evaluate `subnet <ipv4/prefix> <target>` splitting a base CIDR by `/new_prefix` or count.
pub(in crate::apps_and_store::omniray_dev) fn eval_subnet(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    let mut parts = arg.split_whitespace();
    let (cidr, target) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (ip_str, prefix_str) = cidr.split_once('/')?;
    let base_ip = ip_str.parse::<Ipv4Addr>().ok()?;
    let base_prefix = u32::try_from(parse_strict_digits_u64(prefix_str)?).ok()?;
    if base_prefix > 32 {
        return None;
    }

    let (new_prefix, count) = if let Some(new_str) = target.strip_prefix('/') {
        let new_p = u32::try_from(parse_strict_digits_u64(new_str)?).ok()?;
        if new_p <= base_prefix || new_p > 32 {
            return None;
        }
        (new_p, 1u64.checked_shl(new_p - base_prefix)?)
    } else {
        let req_count = parse_strict_digits_u64(target)?;
        if !(2..=MAX_SUBNET_COUNT).contains(&req_count) || !req_count.is_power_of_two() {
            return None;
        }
        let new_p = base_prefix.checked_add(req_count.trailing_zeros())?;
        if new_p > 32 {
            return None;
        }
        (new_p, req_count)
    };

    let raw_ip = u32::from(base_ip);
    let base_net = raw_ip & ipv4_prefix_mask(base_prefix);
    // `new_prefix` is in `1..=32`, so `32 - new_prefix` is in `0..=31`.
    let subnet_size = 1u64 << (32 - new_prefix);
    let usable_hosts = match new_prefix {
        32 => 1,
        31 => 2,
        _ => subnet_size - 2,
    };

    let mut preview = Vec::new();
    for idx in 0..count.min(MAX_DISPLAY_SUBNETS) {
        let addr_u64 = u64::from(base_net).checked_add(idx.checked_mul(subnet_size)?)?;
        let addr = Ipv4Addr::from(u32::try_from(addr_u64).ok()?);
        preview.push(format!("{addr}/{new_prefix}"));
    }
    let mut list = preview.join(", ");
    if count > MAX_DISPLAY_SUBNETS {
        list.push_str(", ...");
    }
    let mut subtitle = format!("{usable_hosts} usable/subnet · {subnet_size} addr · {list}");
    if base_net != raw_ip {
        subtitle.push_str(&format!(" · base {}/{base_prefix}", Ipv4Addr::from(base_net)));
    }
    Some(OmniEvalResult {
        primary_output: format!("{count} x /{new_prefix}"),
        subtitle,
        color: None,
    })
}

fn puny_threshold(k: u32, bias: u32) -> u32 {
    if k <= bias {
        PUNY_TMIN
    } else if k >= bias.saturating_add(PUNY_TMAX) {
        PUNY_TMAX
    } else {
        k - bias
    }
}

/// RFC 3492 §6.1 bias adaptation with checked integer overflow guards.
fn puny_adapt(mut delta: u32, num_points: u32, first_time: bool) -> Option<u32> {
    if num_points == 0 {
        return None;
    }
    delta = if first_time { delta / PUNY_DAMP } else { delta / 2 };
    delta = delta.checked_add(delta / num_points)?;
    let threshold = ((PUNY_BASE - PUNY_TMIN) * PUNY_TMAX) / 2;
    let mut k = 0u32;
    while delta > threshold {
        delta /= PUNY_BASE - PUNY_TMIN;
        k = k.checked_add(PUNY_BASE)?;
    }
    // Loop invariant guarantees `delta <= 455`, so `36 * delta <= 16_380` cannot overflow `u32`.
    k.checked_add(((PUNY_BASE - PUNY_TMIN + 1) * delta) / delta.checked_add(PUNY_SKEW)?)
}

fn puny_encode_digit(d: u32) -> Option<char> {
    match d {
        0..=25 => char::from_u32(u32::from(b'a') + d),
        26..=35 => char::from_u32(u32::from(b'0') + (d - 26)),
        _ => None,
    }
}

fn puny_decode_digit(b: u8) -> Option<u32> {
    match b {
        b'a'..=b'z' => Some(u32::from(b - b'a')),
        b'A'..=b'Z' => Some(u32::from(b - b'A')),
        b'0'..=b'9' => Some(u32::from(b - b'0') + 26),
        _ => None,
    }
}

fn is_valid_ascii_label_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

fn is_ace_prefix(label: &str) -> bool {
    let b = label.as_bytes();
    b.len() >= 4
        && b[0].eq_ignore_ascii_case(&b'x')
        && b[1].eq_ignore_ascii_case(&b'n')
        && b[2] == b'-'
        && b[3] == b'-'
}

/// Encode a single non-ASCII Unicode label into lowercase `xn--...` ASCII per RFC 3492 §6.3.
fn punycode_encode(label: &str) -> Option<String> {
    let (mut input, mut output, mut b) = (Vec::new(), String::new(), 0u32);
    for ch in label.chars() {
        let mapped = ch.to_ascii_lowercase();
        if mapped.is_ascii() {
            if !is_valid_ascii_label_byte(mapped as u8) {
                return None;
            }
            output.push(mapped);
            b = b.checked_add(1)?;
        }
        input.push(u32::from(mapped));
    }
    let max_body_len = MAX_LABEL_LEN - 4;
    let input_len = u32::try_from(input.len()).ok()?;
    if output.len() > max_body_len {
        return None;
    }
    if b == input_len {
        return Some(output);
    }

    let (mut h, mut n, mut delta, mut bias) = (b, PUNY_INITIAL_N, 0u32, PUNY_INITIAL_BIAS);
    if b > 0 {
        output.push(PUNY_DELIMITER);
        if output.len() > max_body_len {
            return None;
        }
    }
    while h < input_len {
        let m = input.iter().copied().filter(|&cp| cp >= n).min()?;
        delta = delta.checked_add(m.checked_sub(n)?.checked_mul(h.checked_add(1)?)?)?;
        n = m;
        for &cp in &input {
            if cp < n {
                delta = delta.checked_add(1)?;
            } else if cp == n {
                let (mut q, mut k) = (delta, PUNY_BASE);
                loop {
                    let t = puny_threshold(k, bias);
                    if q < t {
                        break;
                    }
                    let base_minus_t = PUNY_BASE - t;
                    let q_minus_t = q - t;
                    output.push(puny_encode_digit(t + (q_minus_t % base_minus_t))?);
                    if output.len() > max_body_len {
                        return None;
                    }
                    q = q_minus_t / base_minus_t;
                    k = k.checked_add(PUNY_BASE)?;
                }
                output.push(puny_encode_digit(q)?);
                if output.len() > max_body_len {
                    return None;
                }
                bias = puny_adapt(delta, h.checked_add(1)?, h == b)?;
                delta = 0;
                h = h.checked_add(1)?;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    let ace = format!("xn--{output}");
    (ace.len() <= MAX_LABEL_LEN).then_some(ace)
}

/// Decode the body after `xn--` into a Unicode IDN label per RFC 3492 §6.2.
fn punycode_decode(encoded: &str) -> Option<String> {
    if encoded.is_empty() || encoded.len() > MAX_LABEL_LEN - 4 {
        return None;
    }
    let bytes = encoded.as_bytes();
    let mut output: Vec<char> = Vec::new();
    let start_idx = match encoded.rfind(PUNY_DELIMITER) {
        Some(pos) if pos + 1 < encoded.len() => {
            for &b in &bytes[..pos] {
                if !is_valid_ascii_label_byte(b) {
                    return None;
                }
                output.push(char::from(b.to_ascii_lowercase()));
            }
            pos + 1
        }
        Some(_) => return None,
        None => 0,
    };

    let (mut n, mut i, mut bias, mut idx) = (PUNY_INITIAL_N, 0u32, PUNY_INITIAL_BIAS, start_idx);
    while idx < bytes.len() {
        let (old_i, mut w, mut k) = (i, 1u32, PUNY_BASE);
        loop {
            let b = *bytes.get(idx)?;
            idx += 1;
            let digit = puny_decode_digit(b)?;
            i = i.checked_add(digit.checked_mul(w)?)?;
            let t = puny_threshold(k, bias);
            if digit < t {
                break;
            }
            // Checked after `digit < t` break per RFC 3492 §6.2 to avoid false overflow.
            w = w.checked_mul(PUNY_BASE - t)?;
            k = k.checked_add(PUNY_BASE)?;
        }
        let next_len = u32::try_from(output.len()).ok()?.checked_add(1)?;
        bias = puny_adapt(i.checked_sub(old_i)?, next_len, old_i == 0)?;
        n = n.checked_add(i / next_len)?;
        i %= next_len;
        let ch = char::from_u32(n)?;
        if ch.is_control() || is_bidi_or_invisible(ch) {
            return None;
        }
        let insert_pos = usize::try_from(i).ok()?;
        if insert_pos > output.len() {
            return None;
        }
        output.insert(insert_pos, ch);
        i = i.checked_add(1)?;
    }
    (!output.iter().all(char::is_ascii)).then(|| output.into_iter().collect())
}

/// Evaluate `puny <label_or_domain>` offline using RFC 3492 Punycode encode/decode.
pub(in crate::apps_and_store::omniray_dev) fn eval_puny(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.chars().count() > MAX_DOMAIN_LEN
    {
        return None;
    }

    let (mut out_labels, mut encoded_count, mut decoded_count, mut ascii_total) =
        (Vec::new(), 0usize, 0usize, 0usize);
    for (idx, label) in trimmed.split('.').enumerate() {
        if label.is_empty() {
            return None;
        }
        let dot_cost = usize::from(idx > 0);
        if is_ace_prefix(label) {
            if !label.is_ascii() || label.len() > MAX_LABEL_LEN {
                return None;
            }
            let decoded = punycode_decode(&label[4..])?;
            ascii_total = ascii_total.checked_add(dot_cost + label.len())?;
            out_labels.push(decoded);
            decoded_count += 1;
        } else if !label.is_ascii() {
            let encoded = punycode_encode(label)?;
            ascii_total = ascii_total.checked_add(dot_cost + encoded.len())?;
            out_labels.push(encoded);
            encoded_count += 1;
        } else {
            if label.len() > MAX_LABEL_LEN || !label.bytes().all(is_valid_ascii_label_byte) {
                return None;
            }
            ascii_total = ascii_total.checked_add(dot_cost + label.len())?;
            out_labels.push(label.to_ascii_lowercase());
        }
    }

    let primary_output = out_labels.join(".");
    if ascii_total > MAX_DOMAIN_LEN || primary_output.chars().count() > MAX_DOMAIN_LEN {
        return None;
    }
    let total_labels = out_labels.len();
    let subtitle = match (encoded_count, decoded_count) {
        (0, 0) => format!("IDN Punycode · already ASCII · {total_labels} label(s)"),
        (e, 0) => format!("Punycode encoded (Unicode -> ACE) · {e}/{total_labels} label(s)"),
        (0, d) => format!("Punycode decoded (ACE -> Unicode) · {d}/{total_labels} label(s)"),
        (e, d) => format!("Punycode mixed ({d} decoded, {e} encoded) · {total_labels} label(s)"),
    };
    Some(OmniEvalResult {
        primary_output,
        subtitle,
        color: None,
    })
}
