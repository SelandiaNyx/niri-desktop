//! Diagnostic Text PII & Network Redaction Pipeline (`device_tree::redact`).
//!
//! - **What this file owns**: Deterministic redaction of `$HOME`, `$USER`, `/home/<name>`,
//!   serial numbers, MAC addresses, IPv4 addresses, and IPv6 addresses while carefully leaving
//!   PCI BDFs (`0000:03:00.0`), USB `vid:pid` pairs, timestamps, and kernel versions intact.
//! - **Explicitly does NOT touch**: Never reads host files or environment variables directly.

fn is_word_boundary(text: &str, byte_idx: usize, len: usize) -> bool {
    let before_ok = if byte_idx == 0 {
        true
    } else {
        text[..byte_idx]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_')
    };
    let after_idx = byte_idx + len;
    let after_ok = if after_idx >= text.len() {
        true
    } else {
        text[after_idx..]
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_')
    };
    before_ok && after_ok
}

fn replace_token_exact(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0_usize;
    while let Some(rel) = text[pos..].find(needle) {
        let abs = pos + rel;
        if is_word_boundary(text, abs, needle.len()) {
            out.push_str(&text[pos..abs]);
            out.push_str(replacement);
            pos = abs + needle.len();
        } else {
            out.push_str(&text[pos..abs + needle.len()]);
            pos = abs + needle.len();
        }
    }
    out.push_str(&text[pos..]);
    out
}

fn redact_home_paths(text: &str, home_dir: Option<&str>) -> String {
    let mut res = if let Some(home) = home_dir.map(str::trim).filter(|s| !s.is_empty() && *s != "/")
    {
        let trimmed_home = home.trim_end_matches('/');
        // Replace `$HOME/...` or exact `$HOME` (with boundary check after `trimmed_home`)
        let mut out = String::with_capacity(text.len());
        let mut pos = 0_usize;
        while let Some(rel) = text[pos..].find(trimmed_home) {
            let abs = pos + rel;
            let end = abs + trimmed_home.len();
            let after_ok = text[end..]
                .chars()
                .next()
                .is_none_or(|c| {
                    c == '/' || !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.')
                });
            if after_ok {
                out.push_str(&text[pos..abs]);
                out.push('~');
                pos = end;
            } else {
                out.push_str(&text[pos..end]);
                pos = end;
            }
        }
        out.push_str(&text[pos..]);
        out
    } else {
        text.to_string()
    };

    // Also normalize any other `/home/<username>` path segments -> `/home/<user>`.
    let mut out = String::with_capacity(res.len());
    let mut pos = 0_usize;
    while let Some(rel) = res[pos..].find("/home/") {
        let abs = pos + rel;
        let user_start = abs + "/home/".len();
        let user_len = res[user_start..]
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
            .unwrap_or(res.len() - user_start);
        let seg = &res[user_start..user_start + user_len];
        if !seg.is_empty() && seg != "<user>" {
            out.push_str(&res[pos..user_start]);
            out.push_str("<user>");
            pos = user_start + user_len;
        } else {
            out.push_str(&res[pos..user_start + user_len]);
            pos = user_start + user_len;
        }
    }
    out.push_str(&res[pos..]);
    res = out;
    res
}

fn redact_serial_patterns(text: &str) -> String {
    let mut out_lines = Vec::new();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let mut handled = None;
        for marker in [
            "serialnumber:",
            "serialnumber=",
            "serial_number:",
            "serial_number=",
            "serial number:",
            "serial number=",
            "serial:",
            "serial=",
            "s/n:",
            "s/n=",
            "product_serial:",
            "product_serial=",
            "board_serial:",
            "board_serial=",
        ] {
            if let Some(idx) = lower.find(marker) {
                let prefix_end = idx + marker.len();
                let after = line[prefix_end..].trim_start();
                if !after.is_empty() && !after.starts_with("<redacted") {
                    handled = Some(format!(
                        "{} <redacted-serial>",
                        line[..prefix_end].trim_end()
                    ));
                    break;
                }
            }
        }
        out_lines.push(handled.unwrap_or_else(|| line.to_string()));
    }
    let mut joined = out_lines.join("\n");
    if text.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn is_mac_address_at(bytes: &[u8], i: usize) -> Option<usize> {
    // Standard 17-char 6-byte MAC: `XX:XX:XX:XX:XX:XX` or `XX-XX-XX-XX-XX-XX`
    if i + 17 > bytes.len() {
        return None;
    }
    let sep = bytes[i + 2];
    if sep != b':' && sep != b'-' {
        return None;
    }
    if i > 0 && (bytes[i - 1].is_ascii_hexdigit() || bytes[i - 1] == sep) {
        return None;
    }
    for g in 0..6 {
        let base = i + g * 3;
        if !bytes[base].is_ascii_hexdigit() || !bytes[base + 1].is_ascii_hexdigit() {
            return None;
        }
        if g < 5 && bytes[base + 2] != sep {
            return None;
        }
    }
    let end = i + 17;
    if end < bytes.len() && (bytes[end].is_ascii_hexdigit() || bytes[end] == sep) {
        return None;
    }
    Some(end)
}

fn redact_mac_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    let mut last_copied = 0_usize;
    while i < bytes.len() {
        if let Some(end) = is_mac_address_at(bytes, i) {
            out.push_str(&text[last_copied..i]);
            out.push_str("<redacted-mac>");
            last_copied = end;
            i = end;
        } else {
            let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out.push_str(&text[last_copied..]);
    out
}

fn parse_ipv4_at(bytes: &[u8], i: usize) -> Option<usize> {
    if !bytes[i].is_ascii_digit() {
        return None;
    }
    if i > 0
        && (bytes[i - 1].is_ascii_alphanumeric()
            || bytes[i - 1] == b'.'
            || bytes[i - 1] == b':'
            || bytes[i - 1] == b'_')
    {
        return None;
    }
    let mut cur = i;
    for oct in 0..4 {
        let start = cur;
        while cur < bytes.len() && bytes[cur].is_ascii_digit() && cur - start < 4 {
            cur += 1;
        }
        let seg = std::str::from_utf8(&bytes[start..cur]).ok()?;
        if seg.is_empty() || seg.len() > 3 || seg.parse::<u8>().is_err() {
            return None;
        }
        if oct < 3 {
            if cur >= bytes.len() || bytes[cur] != b'.' {
                return None;
            }
            cur += 1;
        }
    }
    // Optional `/prefix` CIDR suffix
    if cur + 1 < bytes.len() && bytes[cur] == b'/' && bytes[cur + 1].is_ascii_digit() {
        let p_start = cur + 1;
        let mut p_end = p_start;
        while p_end < bytes.len() && bytes[p_end].is_ascii_digit() && p_end - p_start < 3 {
            p_end += 1;
        }
        if let Ok(prefix) = std::str::from_utf8(&bytes[p_start..p_end])
            .unwrap_or("")
            .parse::<u8>()
            && prefix <= 32
        {
            cur = p_end;
        }
    }
    if cur < bytes.len()
        && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'.' || bytes[cur] == b':')
    {
        return None;
    }
    Some(cur)
}

fn redact_ipv4_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    let mut last_copied = 0_usize;
    while i < bytes.len() {
        if let Some(end) = parse_ipv4_at(bytes, i) {
            out.push_str(&text[last_copied..i]);
            out.push_str("<redacted-ipv4>");
            last_copied = end;
            i = end;
        } else {
            let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out.push_str(&text[last_copied..]);
    out
}

fn is_valid_ipv6_token(core: &str) -> bool {
    if core.len() < 3 || !core.contains(':') {
        return false;
    }
    // Never mistake PCI BDF (`0000:03:00.0`) or time (`11:50:04`) or `vid:did` (`8086:e20b`) for IPv6.
    let colon_count = core.bytes().filter(|&b| b == b':').count();
    let has_double_colon = core.contains("::");
    if !has_double_colon && colon_count != 7 {
        return false;
    }
    if core.split("::").count() > 2 {
        return false;
    }
    let groups: Vec<&str> = core.split(':').collect();
    if groups.len() > 8 {
        return false;
    }
    groups.iter().all(|g| {
        g.is_empty() || (g.len() <= 4 && g.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

fn parse_ipv6_at(bytes: &[u8], i: usize) -> Option<usize> {
    if !(bytes[i].is_ascii_hexdigit() || bytes[i] == b':') {
        return None;
    }
    if i > 0
        && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b':' || bytes[i - 1] == b'.')
    {
        return None;
    }
    let mut cur = i;
    while cur < bytes.len() && (bytes[cur].is_ascii_hexdigit() || bytes[cur] == b':') {
        cur += 1;
    }
    let core = std::str::from_utf8(&bytes[i..cur]).ok()?;
    if !is_valid_ipv6_token(core) {
        return None;
    }
    // Optional `%zone` (e.g. `%eth0`, `%wlan0`)
    if cur < bytes.len() && bytes[cur] == b'%' {
        let z_start = cur + 1;
        let mut z_end = z_start;
        while z_end < bytes.len()
            && (bytes[z_end].is_ascii_alphanumeric() || matches!(bytes[z_end], b'-' | b'_'))
        {
            z_end += 1;
        }
        if z_end > z_start {
            cur = z_end;
        }
    }
    // Optional `/prefix` CIDR suffix
    if cur + 1 < bytes.len() && bytes[cur] == b'/' && bytes[cur + 1].is_ascii_digit() {
        let p_start = cur + 1;
        let mut p_end = p_start;
        while p_end < bytes.len() && bytes[p_end].is_ascii_digit() && p_end - p_start < 4 {
            p_end += 1;
        }
        if let Ok(prefix) = std::str::from_utf8(&bytes[p_start..p_end])
            .unwrap_or("")
            .parse::<u8>()
            && prefix <= 128
        {
            cur = p_end;
        }
    }
    if cur < bytes.len() && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'.') {
        return None;
    }
    Some(cur)
}

fn redact_ipv6_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    let mut last_copied = 0_usize;
    while i < bytes.len() {
        if let Some(end) = parse_ipv6_at(bytes, i) {
            out.push_str(&text[last_copied..i]);
            out.push_str("<redacted-ipv6>");
            last_copied = end;
            i = end;
        } else {
            let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out.push_str(&text[last_copied..]);
    out
}

/// Sanitize a diagnostic report string by redacting `$HOME` (`~`), `$USER` (`<user>`),
/// `/home/<name>`, serial numbers, MAC addresses, IPv4 addresses, and IPv6 addresses
/// while leaving PCI BDFs (`0000:03:00.0`), USB VID:PIDs, and kernel versions intact.
pub fn sanitize_diagnostic_text(
    raw: &str,
    username: Option<&str>,
    home_dir: Option<&str>,
) -> String {
    let step1 = redact_home_paths(raw, home_dir);
    let step2 = if let Some(user) = username.map(str::trim).filter(|u| !u.is_empty()) {
        replace_token_exact(&step1, user, "<user>")
    } else {
        step1
    };
    let step3 = redact_serial_patterns(&step2);
    let step4 = redact_mac_addresses(&step3);
    let step5 = redact_ipv4_addresses(&step4);
    let step6 = redact_ipv6_addresses(&step5);
    super::sanitize_hw::strip_bidi_and_non_layout_controls(&step6)
}
