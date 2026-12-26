//! Credential masking, Bidi/control display sanitization, and single-language error formatters
//! for Card `"net-proxy"` (`network_remote::vpn_proxy_hosts::proxy_card`).
//!
//! - **Owns**: [`mask_proxy_credentials`], [`sanitize_proxy_display_text`],
//!   [`sanitize_proxy_error`], and localized error message formatters for probe, validation,
//!   save, disable, and switch toggle paths.
//! - **Does NOT own**: GTK widgets, async I/O, or config mutation. Raw proxy URLs MUST stay
//!   unmodified in `gtk4::Entry` fields and `SystemProxyConfig` payloads written to disk;
//!   sanitization and credential masking apply strictly at the display/feedback boundary.
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths, bounded outputs.

use std::net::{Ipv4Addr, Ipv6Addr};

use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for proxy error messages.
pub(super) const PROXY_ERROR_MAX_CHARS: usize = 200;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_proxy_display_text;

const fn is_scheme_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
}

const fn is_unquoted_delim(ch: char) -> bool {
    matches!(ch, ',' | ';' | ')' | '>')
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}

fn is_valid_host_label(host: &str) -> bool {
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn is_valid_host_no_port(host: &str) -> bool {
    if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner.parse::<Ipv6Addr>().is_ok();
    }
    is_valid_host_label(host)
}

fn is_valid_host_or_host_port(seg: &str) -> bool {
    if seg.is_empty() {
        return false;
    }
    if let Some(after_open) = seg.strip_prefix('[') {
        let Some((v6, tail)) = after_open.split_once(']') else {
            return false;
        };
        if v6.parse::<Ipv6Addr>().is_err() {
            return false;
        }
        return tail.is_empty() || tail.strip_prefix(':').is_some_and(is_valid_port);
    }
    match seg.rsplit_once(':') {
        Some((h, p)) => is_valid_host_label(h) && is_valid_port(p),
        None => is_valid_host_label(seg),
    }
}

/// If `s` (positioned immediately after `'@'`) begins with a valid `host:port` followed by
/// end-of-span or a host terminator, return the byte length of that `host:port`.
fn extract_host_port_len(s: &str, quote_char: Option<char>) -> Option<usize> {
    let end = s
        .char_indices()
        .find_map(|(off, ch)| {
            let stop = matches!(ch, '/' | '?' | '#')
                || ch.is_control()
                || (quote_char.is_none() && (ch.is_whitespace() || is_unquoted_delim(ch)));
            stop.then_some(off)
        })
        .unwrap_or(s.len());
    let candidate = &s[..end];
    let valid = if let Some(after_open) = candidate.strip_prefix('[') {
        after_open
            .split_once(']')
            .and_then(|(v6, tail)| {
                v6.parse::<Ipv6Addr>()
                    .ok()
                    .and(tail.strip_prefix(':'))
                    .map(is_valid_port)
            })
            .unwrap_or(false)
    } else {
        candidate
            .rsplit_once(':')
            .is_some_and(|(h, p)| is_valid_host_label(h) && is_valid_port(p))
    };
    valid.then_some(end)
}

/// Find the end byte offset of the outer quoted literal (skipping `\"`, `\'`, `\\` escapes)
/// or unquoted token (stopping at control chars, whitespace, or quotes).
///
/// Unquoted raw `\n` and NBSP intentionally terminate the token so multi-line or prose errors
/// (e.g. `"http://127.0.0.1:7890\nowner: ops@example.com"`) never swallow subsequent tokens.
fn find_span_end(raw: &str, auth_start: usize, quote_char: Option<char>) -> usize {
    let tail = &raw[auth_start..];
    let mut chars = tail.char_indices();
    while let Some((off, ch)) = chars.next() {
        if let Some(q) = quote_char {
            if ch == '\\' {
                // Skip escaped characters (e.g. `\"`, `\'`, `\\`) inside quoted strings.
                let _ = chars.next();
                continue;
            }
            if ch == q || ch.is_control() {
                return auth_start + off;
            }
        } else if ch.is_control() || ch.is_whitespace() || matches!(ch, '"' | '\'') {
            return auth_start + off;
        }
    }
    raw.len()
}

/// Find the classic authority end inside `span` (first `/`, `?`, `#`, `://`, or unquoted
/// `,`/`;`/`)`/`>` delimiter).
fn find_basic_authority_end(span: &str, quote_char: Option<char>) -> usize {
    for (off, ch) in span.char_indices() {
        if matches!(ch, '/' | '?' | '#')
            || (quote_char.is_none() && is_unquoted_delim(ch))
            || span[off..].starts_with("://")
        {
            return off;
        }
    }
    span.len()
}

/// In unquoted spans containing a sibling URL (`... ,http://bob:pw@...`), cap the extended
/// `@` search before the delimiter preceding the next `://` so sibling URLs stay separated.
/// When no delimiter precedes `://` (e.g. `http://alice:http://pass@127.0.0.1:7890`), allow
/// scanning past the nested `://` to the real `@host:port`.
fn unquoted_scan_limit(span: &str) -> usize {
    let Some(next_sep) = span.find("://") else {
        return span.len();
    };
    span[..next_sep]
        .char_indices()
        .rev()
        .find_map(|(off, ch)| is_unquoted_delim(ch).then_some(off))
        .unwrap_or(span.len())
}

/// Find the byte offset where the authority ends for a URL starting at `auth_start`.
///
/// Passwords in `validate_proxy_url` Debug errors (and raw strings) may contain `/`, `?`, `#`,
/// nested `://`, or unquoted `,`/`;`/`)`/`>` before the real `@host:port`. We anchor on the
/// rightmost `@` followed by a valid `host:port` within the safe token span so credentials are
/// redacted completely without corrupting query emails (`?email=a@b.com`) or sibling URLs.
fn find_authority_end(raw: &str, auth_start: usize, quote_char: Option<char>) -> usize {
    let span_end = find_span_end(raw, auth_start, quote_char);
    let span = &raw[auth_start..span_end];
    let basic_end = find_basic_authority_end(span, quote_char);

    if basic_end == span.len() {
        return span_end;
    }

    let scan_limit = if quote_char.is_some() {
        span.len()
    } else {
        unquoted_scan_limit(span)
    };
    let search_span = &span[..scan_limit];

    // Step 1: Prefer the rightmost `@` followed by a valid `host:port` (handles `/`, `?`, `#`,
    // nested `://`, unquoted `,`/`;`/`)`/`>`, and multiple `@` inside passwords while preserving
    // trailing `/path?email=a@b.com`).
    let mut best_hp_end = None;
    for (rel_at, ch) in search_span.char_indices() {
        if ch == '@' {
            let after_at = rel_at + 1;
            if let Some(hp_len) = extract_host_port_len(&search_span[after_at..], quote_char) {
                best_hp_end = Some(after_at + hp_len);
            }
        }
    }
    if let Some(end) = best_hp_end {
        return auth_start + end;
    }

    // Step 2: If the basic authority already carries `@` (e.g. portless `http://u:p@host/path`),
    // keep the classic boundary so the trailing path stays untouched.
    let basic_span = &span[..basic_end];
    if basic_span.contains('@') {
        return auth_start + basic_end;
    }

    // Step 3: Fail-closed fallback for portless hosts with delimiters inside passwords (e.g.
    // `"http://alice:pa/ss@proxy.local"`). Only fire when `basic_span` is NOT itself a valid
    // host/host:port so `"http://127.0.0.1:7890/sub?email=a@b.com"` stays untouched.
    if !is_valid_host_or_host_port(basic_span)
        && let Some(last_at) = search_span.rfind('@')
    {
        let tail = &search_span[last_at + 1..];
        let host_end = tail
            .char_indices()
            .find_map(|(off, ch)| {
                let stop = matches!(ch, '/' | '?' | '#')
                    || ch.is_control()
                    || (quote_char.is_none() && (ch.is_whitespace() || is_unquoted_delim(ch)));
                stop.then_some(off)
            })
            .unwrap_or(tail.len());
        if is_valid_host_no_port(&tail[..host_end]) {
            return auth_start + last_at + 1 + host_end;
        }
    }

    auth_start + basic_end
}

/// Mask `userinfo@` credentials inside every `scheme://...` URL occurrence in `raw` while
/// leaving credential-free URLs, non-URL text (e.g. email addresses), and host/port untouched.
///
/// Uses `rfind('@')` within each authority segment so passwords containing literal `'@'`
/// characters are masked completely (`http://alice:p@ss@host:7890` -> `http://***@host:7890`).
pub(super) fn mask_proxy_credentials(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut cursor = 0_usize;
    let mut search_from = 0_usize;

    while let Some(rel_sep) = raw[search_from..].find("://") {
        let sep = search_from + rel_sep;
        let mut scheme_start = sep;
        while scheme_start > cursor && is_scheme_byte(bytes[scheme_start - 1]) {
            scheme_start -= 1;
        }
        // RFC 3986 §3.1: schemes begin with an ASCII letter, so trim leading digits or
        // punctuation (e.g. `1http://user:pass@host:7890`) rather than rejecting the URL.
        while scheme_start < sep && !bytes[scheme_start].is_ascii_alphabetic() {
            scheme_start += 1;
        }
        let valid_scheme = scheme_start < sep;
        let auth_start = sep + 3;
        if !valid_scheme {
            search_from = auth_start;
            continue;
        }

        let quote_char = match raw[..scheme_start].chars().next_back() {
            Some(q @ ('"' | '\'')) => Some(q),
            _ => None,
        };
        let auth_end = find_authority_end(raw, auth_start, quote_char);
        let auth = &raw[auth_start..auth_end];

        out.push_str(&raw[cursor..auth_start]);
        if let Some(at_rel) = auth.rfind('@') {
            out.push_str("***");
            out.push_str(&auth[at_rel..]);
        } else {
            out.push_str(auth);
        }
        cursor = auth_end;
        search_from = auth_end;
    }

    if cursor == 0 {
        return raw.to_string();
    }
    out.push_str(&raw[cursor..]);
    out
}

/// Mask any URL credentials first (preserving exact quote/whitespace boundaries), then apply
/// whitespace-first Bidi/control sanitization and truncation for safe UI display.
pub(super) fn sanitize_proxy_error(raw: &str, max_chars: usize) -> String {
    let masked = mask_proxy_credentials(raw);
    sanitize_proxy_display_text(&masked, max_chars)
}

fn format_error_with_prefix(
    prefix_zh: &str,
    prefix_en: &str,
    err: &str,
    loc: UiLocale,
) -> String {
    let safe = sanitize_proxy_error(err, PROXY_ERROR_MAX_CHARS);
    match (loc, safe.is_empty()) {
        (UiLocale::ZhCn, true) => format!("{prefix_zh}未知错误"),
        (UiLocale::ZhCn, false) => format!("{prefix_zh}{safe}"),
        (UiLocale::EnUs, true) => format!("{prefix_en}unknown error"),
        (UiLocale::EnUs, false) => format!("{prefix_en}{safe}"),
    }
}

pub(super) fn format_proxy_probe_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix(
        "读取系统代理配置失败：",
        "Failed reading system proxy config: ",
        err,
        loc,
    )
}

pub(super) fn format_proxy_validation_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix("代理参数校验失败：", "Invalid proxy settings: ", err, loc)
}

pub(super) fn format_proxy_save_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix(
        "保存代理配置失败：",
        "Failed saving proxy drop-in: ",
        err,
        loc,
    )
}

pub(super) fn format_proxy_disable_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix("停用代理失败：", "Failed disabling proxy: ", err, loc)
}

pub(super) fn format_proxy_enable_validation_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix("无法启用代理：", "Cannot enable proxy: ", err, loc)
}

pub(super) fn format_proxy_toggle_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix("切换代理状态失败：", "Failed toggling proxy: ", err, loc)
}
