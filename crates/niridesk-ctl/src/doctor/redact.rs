//! Zero-PII text redaction and post-redaction leak auditing for `niridesk-ctl doctor`.
//!
//! - **Owns**: [`RedactionContext`] (trusted `getpwuid_r` username, `$HOME`, and hostname
//!   resolution), [`redact_text`] (home paths, usernames, hostnames, secrets/tokens, SSIDs,
//!   serial/machine-id/UUID labels, MACs, IPv4/IPv6 while preserving PCI BDFs and kernel/semver
//!   numbers), and [`audit_no_pii_leaks`].
//! - **Does NOT own**: System probing (`collect.rs`, `topology.rs`), archive writing (`archive.rs`), or CLI
//!   dispatch (`crate::cli`).
//! - **Safety & privacy boundaries**: Zero network/subprocess calls; `unsafe` is strictly scoped
//!   to `libc::getpwuid_r` with a `// SAFETY:` invariant proof; fails closed if PII leaks survive
//!   redaction.

use std::env;
use std::ffi::CStr;
use std::fs;
use std::ptr;

/// Host identity tokens dynamically resolved for deterministic PII redaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionContext {
    pub username: Option<String>,
    pub home_dir: Option<String>,
    pub hostname: Option<String>,
}

impl RedactionContext {
    /// Build a redaction context from the live host (`getpwuid_r`, `HOME`, `/proc/sys/kernel/hostname`).
    pub fn from_host() -> Self {
        let (pw_user, pw_home) = resolve_trusted_passwd_entry();
        let username = pw_user
            .or_else(|| env::var("USER").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| env::var("LOGNAME").ok().filter(|s| !s.trim().is_empty()))
            .map(|s| s.trim().to_string());
        let home_dir = env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or(pw_home)
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());
        let hostname = fs::read_to_string("/proc/sys/kernel/hostname")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| {
                s.len() >= 3
                    && !s.eq_ignore_ascii_case("localhost")
                    && !s.eq_ignore_ascii_case("archlinux")
            });
        Self {
            username,
            home_dir,
            hostname,
        }
    }
}

fn resolve_trusted_passwd_entry() -> (Option<String>, Option<String>) {
    // SAFETY: `getuid` takes no arguments and cannot fail or cause UB.
    let uid = unsafe { libc::getuid() };
    let mut buf_len = 1024_usize;
    for _ in 0..5 {
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut buf = vec![0_u8; buf_len];
        let mut result: *mut libc::passwd = ptr::null_mut();
        // SAFETY: `pwd` is valid stack storage, `buf` is a live writable buffer of `buf_len` bytes,
        // and `result` is a valid out-pointer; `getpwuid_r` only initializes `pwd` and writes
        // strings inside `buf` on success (`rc == 0 && !result.is_null()`).
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE {
            buf_len = buf_len.saturating_mul(2);
            continue;
        }
        if rc == 0 && !result.is_null() {
            // SAFETY: `getpwuid_r` succeeded with non-null `result`, so `pwd` is initialized and
            // its `pw_name` / `pw_dir` pointers point to NUL-terminated strings within `buf`.
            let pwd = unsafe { pwd.assume_init() };
            let name = (!pwd.pw_name.is_null())
                // SAFETY: `pw_name` was checked non-null and points to a NUL-terminated string in `buf`.
                .then(|| unsafe { CStr::from_ptr(pwd.pw_name).to_string_lossy().into_owned() })
                .filter(|s| !s.trim().is_empty());
            let dir = (!pwd.pw_dir.is_null())
                // SAFETY: `pw_dir` was checked non-null and points to a NUL-terminated string in `buf`.
                .then(|| unsafe { CStr::from_ptr(pwd.pw_dir).to_string_lossy().into_owned() })
                .filter(|s| !s.trim().is_empty());
            return (name, dir);
        }
        break;
    }
    (None, None)
}

fn is_word_boundary(text: &str, start: usize, len: usize) -> bool {
    let before_ok = if start == 0 {
        true
    } else {
        text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
    };
    let end = start + len;
    let after_ok = if end >= text.len() {
        true
    } else {
        text[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
    };
    before_ok && after_ok
}

fn replace_word_exact(text: &str, needle: &str, replacement: &str) -> (String, usize) {
    if needle.is_empty() {
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut cursor = 0_usize;
    while let Some(rel) = text[cursor..].find(needle) {
        let abs = cursor + rel;
        out.push_str(&text[cursor..abs]);
        if is_word_boundary(text, abs, needle.len()) {
            out.push_str(replacement);
            count += 1;
        } else {
            out.push_str(needle);
        }
        cursor = abs + needle.len();
    }
    out.push_str(&text[cursor..]);
    (out, count)
}

fn redact_home_paths(text: &str, home_dir: Option<&str>) -> (String, usize) {
    let mut count = 0_usize;
    let mut s = if let Some(home) = home_dir.map(|h| h.trim_end_matches('/')).filter(|h| h.len() > 1)
    {
        let mut out = String::with_capacity(text.len());
        let mut cursor = 0_usize;
        while let Some(rel) = text[cursor..].find(home) {
            let abs = cursor + rel;
            let after = abs + home.len();
            let valid_end = after >= text.len()
                || matches!(
                    text.as_bytes()[after],
                    b'/' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b')' | b']' | b':' | b',' | b';'
                );
            out.push_str(&text[cursor..abs]);
            if valid_end {
                out.push('~');
                count += 1;
            } else {
                out.push_str(home);
            }
            cursor = after;
        }
        out.push_str(&text[cursor..]);
        out
    } else {
        text.to_string()
    };

    // Also scrub arbitrary `/home/<name>` paths regardless of whether they match the current user.
    let marker = "/home/";
    let mut out = String::with_capacity(s.len());
    let mut cursor = 0_usize;
    while let Some(rel) = s[cursor..].find(marker) {
        let abs = cursor + rel;
        out.push_str(&s[cursor..abs]);
        let name_start = abs + marker.len();
        let name_len = s[name_start..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            .count();
        let seg = &s[name_start..name_start + name_len];
        if name_len > 0 && seg != "<user>" {
            out.push_str("/home/<user>");
            count += 1;
            cursor = name_start + name_len;
        } else {
            out.push_str(marker);
            cursor = name_start;
        }
    }
    out.push_str(&s[cursor..]);
    s = out;
    (s, count)
}

#[derive(Clone, Copy)]
enum RedactValueSpan {
    /// Stops at whitespace or structural punctuation (tokens, passwords, serials).
    Token,
    /// Allows spaces but stops at field separators `,`, `;`, `)`, `]`, `}`, CR/LF (SSIDs).
    Field,
    /// Scrubs through CR/LF end-of-line (HTTP Authorization, Cookie, Set-Cookie, API headers).
    Line,
}

fn redact_labeled_values(
    text: &str,
    labels: &[&str],
    replacement: &str,
    span: RedactValueSpan,
) -> (String, usize) {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        let mut matched: Option<&str> = None;
        for &lbl in labels {
            if lower[i..].starts_with(lbl) {
                let prev_ok = i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if prev_ok {
                    matched = Some(lbl);
                    break;
                }
            }
        }
        let Some(lbl) = matched else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
            continue;
        };
        let val_start = i + lbl.len();
        let mut val_idx = val_start;
        while val_idx < bytes.len() && bytes[val_idx] == b' ' {
            val_idx += 1;
        }
        if val_idx >= bytes.len() || bytes[val_idx] == b'\n' || bytes[val_idx] == b'\r' {
            i = val_start;
            continue;
        }
        let already_redacted = text[val_idx..].starts_with("<redacted-");
        if already_redacted {
            i = val_idx;
            continue;
        }
        let val_end = if bytes[val_idx] == b'"' {
            let inner = val_idx + 1;
            text[inner..]
                .find('"')
                .map_or(text.len(), |p| inner + p + 1)
        } else {
            let len = match span {
                RedactValueSpan::Token => bytes[val_idx..]
                    .iter()
                    .take_while(|b| {
                        !matches!(
                            b,
                            b' ' | b'\t'
                                | b'\r'
                                | b'\n'
                                | b','
                                | b';'
                                | b')'
                                | b']'
                                | b'}'
                                | b'"'
                                | b'\''
                        )
                    })
                    .count(),
                RedactValueSpan::Field => bytes[val_idx..]
                    .iter()
                    .take_while(|b| !matches!(b, b'\r' | b'\n' | b',' | b';' | b')' | b']' | b'}'))
                    .count(),
                RedactValueSpan::Line => bytes[val_idx..]
                    .iter()
                    .take_while(|b| !matches!(b, b'\r' | b'\n'))
                    .count(),
            };
            val_idx + len
        };
        if val_end > val_idx {
            out.push_str(&text[last..val_idx]);
            out.push_str(replacement);
            count += 1;
            last = val_end;
            i = val_end;
        } else {
            i = val_start;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}

const KNOWN_SECRET_PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "github_pat_",
    "sk-",
    "AIza",
    "xoxb-",
    "xoxp-",
];

fn redact_known_token_prefixes(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        let matched = KNOWN_SECRET_PREFIXES.iter().copied().find(|pfx| {
            text[i..].starts_with(pfx)
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        });
        let Some(pfx) = matched else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
            continue;
        };
        let tail_start = i + pfx.len();
        let tail_len = bytes[tail_start..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            .count();
        // Require a realistic token tail so ordinary English words like `sk-x` don't trigger noise.
        if tail_len >= 8 {
            out.push_str(&text[last..i]);
            out.push_str("<redacted-secret>");
            count += 1;
            last = tail_start + tail_len;
            i = last;
        } else {
            i = tail_start;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}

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

fn redact_mac_addresses(text: &str) -> (String, usize) {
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

fn redact_ipv4_addresses(text: &str) -> (String, usize) {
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
    // Preserve short ISO timestamps like `12:34:56` (no double colon, only 2 colons).
    let colon_count = core.bytes().filter(|&b| b == b':').count();
    let has_dc = core.contains("::");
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
    if parts.is_empty() || parts.len() > 8 {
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
    while end < bytes.len() && (bytes[end].is_ascii_hexdigit() || bytes[end] == b':' || bytes[end] == b'.') {
        end += 1;
    }
    let slice = std::str::from_utf8(&bytes[i..end]).ok()?;
    let trimmed = slice.trim_end_matches('.');
    if is_valid_ipv6_token(trimmed) {
        Some(i + trimmed.len())
    } else {
        None
    }
}

fn redact_ipv6_addresses(text: &str) -> (String, usize) {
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

/// Apply all zero-PII redaction passes to `raw`, returning `(sanitized_text, redaction_count)`.
///
/// Preserves PCI BDFs (`0000:03:00.0`), USB VID:PIDs (`1532:00c5`), ISO timestamps (`12:34:56`),
/// and 3-part kernel/semver versions (`6.14.2`, `0.2.0`).
pub fn redact_text(raw: &str, ctx: &RedactionContext) -> (String, usize) {
    let mut total = 0_usize;
    let (s, c) = redact_home_paths(raw, ctx.home_dir.as_deref());
    total += c;
    let (s, c) = match ctx.username.as_deref().filter(|u| u.len() >= 3) {
        Some(user) => replace_word_exact(&s, user, "<user>"),
        None => (s, 0),
    };
    total += c;
    let (s, c) = match ctx.hostname.as_deref().filter(|h| h.len() >= 3) {
        Some(host) => replace_word_exact(&s, host, "<host>"),
        None => (s, 0),
    };
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        &[
            "authorization:",
            "proxy-authorization:",
            "cookie:",
            "set-cookie:",
            "x-api-key:",
            "x-auth-token:",
        ],
        "<redacted-secret>",
        RedactValueSpan::Line,
    );
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        &[
            "bearer ",
            "api_key=",
            "apikey=",
            "api_key:",
            "password=",
            "passwd=",
            "password:",
            "secret=",
            "secret:",
            "token=",
            "token:",
        ],
        "<redacted-secret>",
        RedactValueSpan::Token,
    );
    total += c;
    let (s, c) = redact_known_token_prefixes(&s);
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        &["ssid=", "essid=", "ssid:"],
        "<redacted-ssid>",
        RedactValueSpan::Field,
    );
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        &["serial=", "serial:", "s/n:", "machine-id=", "product_uuid="],
        "<redacted-id>",
        RedactValueSpan::Token,
    );
    total += c;
    let (s, c) = redact_mac_addresses(&s);
    total += c;
    let (s, c) = redact_ipv4_addresses(&s);
    total += c;
    let (s, c) = redact_ipv6_addresses(&s);
    total += c;
    (s, total)
}

/// Fail-closed post-redaction safety gate verifying no obvious raw PII or secrets survive.
pub fn audit_no_pii_leaks(text: &str, ctx: &RedactionContext) -> Result<(), Vec<String>> {
    let mut leaks = Vec::new();
    if let Some(home) = ctx.home_dir.as_deref().filter(|h| h.len() > 2)
        && text.contains(home)
    {
        leaks.push("raw $HOME path survived redaction".to_string());
    }
    if let Some(user) = ctx.username.as_deref().filter(|u| u.len() >= 4) {
        let (_, hits) = replace_word_exact(text, user, "<user>");
        if hits > 0 {
            leaks.push("raw username survived redaction".to_string());
        }
    }
    for marker in ["ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-"] {
        if text.contains(marker) {
            leaks.push(format!("secret token prefix '{marker}' survived redaction"));
        }
    }
    let (_, bearer_hits) =
        redact_labeled_values(text, &["bearer "], "<redacted-secret>", RedactValueSpan::Token);
    if bearer_hits > 0 {
        leaks.push("unredacted Bearer token survived redaction".to_string());
    }
    let (_, header_hits) = redact_labeled_values(
        text,
        &[
            "authorization:",
            "proxy-authorization:",
            "cookie:",
            "set-cookie:",
        ],
        "<redacted-secret>",
        RedactValueSpan::Line,
    );
    if header_hits > 0 {
        leaks.push("unredacted sensitive HTTP header survived redaction".to_string());
    }
    if leaks.is_empty() {
        Ok(())
    } else {
        Err(leaks)
    }
}
