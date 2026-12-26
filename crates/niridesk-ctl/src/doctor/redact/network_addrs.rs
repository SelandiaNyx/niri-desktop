//! MAC, IPv4, and IPv6 address redaction passes preserving PCI BDFs, USB VID:PIDs, clocks,
//! kernel/semver strings, and Rust `::` module paths.

fn is_mac_address_at(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 17 > bytes.len() {
        return None;
    }
    if i > 0 && bytes[i - 1].is_ascii_hexdigit() {
        return None;
    }
    if i + 17 < bytes.len() && bytes[i + 17].is_ascii_hexdigit() {
        return None;
    }
    let sep = bytes[i + 2];
    if sep != b':' && sep != b'-' {
        return None;
    }
    for group in 0..6 {
        let off = i + group * 3;
        if !bytes[off].is_ascii_hexdigit() || !bytes[off + 1].is_ascii_hexdigit() {
            return None;
        }
        if group < 5 && bytes[off + 2] != sep {
            return None;
        }
    }
    Some(i + 17)
}

pub(super) fn redact_mac_addresses(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        if let Some(end) = is_mac_address_at(bytes, i) {
            out.push_str(&text[last..i]);
            out.push_str("<redacted-mac>");
            count += 1;
            last = end;
            i = end;
        } else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}

fn parse_ipv4_at(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.') {
        return None;
    }
    let mut idx = i;
    for oct in 0..4 {
        let mut digits = 0_usize;
        let mut val = 0_u32;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() && digits < 3 {
            val = val * 10 + u32::from(bytes[idx] - b'0');
            idx += 1;
            digits += 1;
        }
        if digits == 0 || val > 255 {
            return None;
        }
        if oct < 3 {
            if idx >= bytes.len() || bytes[idx] != b'.' {
                return None;
            }
            idx += 1;
        }
    }
    if idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'.') {
        return None;
    }
    Some(idx)
}

pub(super) fn redact_ipv4_addresses(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        if let Some(end) = parse_ipv4_at(bytes, i) {
            out.push_str(&text[last..i]);
            out.push_str("<redacted-ipv4>");
            count += 1;
            last = end;
            i = end;
        } else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}

fn is_valid_ipv6_token(core: &str) -> bool {
    if !core.contains(':') || core.contains(":::") {
        return false;
    }
    // Reject multiple `::` runs so Rust paths like `dead::beef::cafe` stay intact.
    let dc_count = core.matches("::").count();
    if dc_count > 1 {
        return false;
    }
    // Preserve short ISO timestamps like `12:34:56` (no double colon, only 2 colons).
    let colon_count = core.bytes().filter(|&b| b == b':').count();
    let has_dc = dc_count == 1;
    if !has_dc && colon_count < 7 {
        return false;
    }
    if has_dc && colon_count < 2 {
        return false;
    }
    // Preserve pure decimal clock tokens or PCI BDFs (`0000:03:00.0`).
    if !has_dc && core.contains('.') {
        return false;
    }
    let parts: Vec<&str> = core.split(':').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.len() > 8 || (has_dc && parts.len() == 8) {
        return false;
    }
    parts
        .iter()
        .all(|p| !p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn parse_ipv6_at(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && (bytes[i - 1].is_ascii_hexdigit() || bytes[i - 1] == b':') {
        return None;
    }
    if !(bytes[i].is_ascii_hexdigit() || bytes[i] == b':') {
        return None;
    }
    let mut end = i;
    while end < bytes.len()
        && (bytes[end].is_ascii_hexdigit() || bytes[end] == b':' || bytes[end] == b'.')
    {
        end += 1;
    }
    let slice = std::str::from_utf8(&bytes[i..end]).ok()?;
    let trimmed = slice.trim_end_matches('.');
    // Preserve Rust single-`::` paths like `foo::dead` or `bar::cafe` when preceded by an identifier char.
    if i > 0
        && trimmed.starts_with("::")
        && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')
    {
        return None;
    }
    if is_valid_ipv6_token(trimmed) {
        Some(i + trimmed.len())
    } else {
        None
    }
}

pub(super) fn redact_ipv6_addresses(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        if let Some(end) = parse_ipv6_at(bytes, i) {
            out.push_str(&text[last..i]);
            out.push_str("<redacted-ipv6>");
            count += 1;
            last = end;
            i = end;
        } else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}
