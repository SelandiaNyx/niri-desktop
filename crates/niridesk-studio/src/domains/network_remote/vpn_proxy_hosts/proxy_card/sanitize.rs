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

use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for proxy error messages.
pub(super) const PROXY_ERROR_MAX_CHARS: usize = 200;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_proxy_display_text;

const fn is_scheme_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
}

/// Find the byte offset where the authority ends for a URL starting at `auth_start`.
///
/// When the URL is immediately preceded by a quote (`"` or `'`), such as Rust `{trimmed:?}`
/// formatting inside `niridesk_sys::validate_proxy_url`, whitespace is allowed inside the
/// authority so passwords containing spaces (e.g. `"http://alice:my pass@host:7890"`) are still
/// masked; escaped sequences like `\"` and `\\` are skipped inside double-quoted strings.
fn find_authority_end(raw: &str, auth_start: usize, quote_char: Option<char>) -> usize {
    let tail = &raw[auth_start..];
    let mut chars = tail.char_indices();
    while let Some((off, ch)) = chars.next() {
        if let Some(q) = quote_char {
            if q == '"' && ch == '\\' {
                // Skip the escaped character (e.g. `\"` or `\\`) emitted by Debug formatting.
                let _ = chars.next();
                continue;
            }
            if ch == q || ch.is_control() || matches!(ch, '/' | '?' | '#') {
                return auth_start + off;
            }
            if tail[off..].starts_with("://") {
                return auth_start + off;
            }
        } else if ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '/' | '?' | '#' | '"' | '\'' | ',' | ';' | ')' | '>')
        {
            return auth_start + off;
        }
    }
    raw.len()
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
        let valid_scheme = scheme_start < sep && bytes[scheme_start].is_ascii_alphabetic();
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
