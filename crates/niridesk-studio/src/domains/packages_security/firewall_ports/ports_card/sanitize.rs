//! Whitespace-first bounded Bidi/control sanitization and pure display/copy helpers for
//! `packages_security::firewall_ports::ports_card`.
//!
//! - **Owns**:
//!   - `sanitize_display_text`: Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace
//!     before stripping C0/C1 controls and Bidi/zero-width format characters, bounded in-loop so
//!     untrusted `ss`/Polkit strings never exceed `max_chars` scalar values or spoof layout.
//!   - Pure badge/confirmation/toast copy formatters (`format_proto_badge`,
//!     `format_exposure_badge_text`, `rule_confirm_copy`, `rule_apply_success_toast`,
//!     `rule_apply_error_toast`).
//! - **Does NOT own**: GTK widgets, Polkit execution, or port validation (`helpers.rs`).
//! - **Safety invariant**: Never pass sanitized output into Polkit mutation helpers; raw parsed
//!   `port: u16` and static `proto` strings are sent verbatim.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FirewallBackendKind, SystemOpsError};

/// Maximum Unicode scalar values displayed for a listening endpoint (`addr:port`).
pub(super) const MAX_ENDPOINT_DISPLAY_CHARS: usize = 80;
/// Maximum Unicode scalar values displayed for an owning process label.
pub(super) const MAX_OWNER_DISPLAY_CHARS: usize = 96;
/// Maximum Unicode scalar values displayed for a Polkit/firewall error toast.
pub(super) const MAX_ERROR_DISPLAY_CHARS: usize = 200;

/// Return `true` for Unicode Bidi overrides, isolates, directional marks, and invisible
/// zero-width format characters that can spoof visual order in UI labels or toasts.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted text strictly for single-line GTK display.
///
/// Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace into a single `' '` **before**
/// filtering `char::is_control()` so line breaks separate tokens instead of gluing them together,
/// strips Unicode Bidi/zero-width format controls, and bounds length in-loop (reserving one scalar
/// slot for `'…'` and trimming trailing spaces before `'…'`).
///
/// **Never** pass the returned string to Polkit or shell helpers.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_ws = true;
    let mut count = 0_usize;
    let mut truncated = false;

    for ch in raw.chars() {
        if is_bidi_or_invisible_format(ch) {
            continue;
        }
        // Collapse CR/LF/TAB and non-control Unicode whitespace BEFORE `is_control()` so line
        // breaks and tabs act as word separators while C0/C1 controls like `\x0B`/`\x0C`/`\u{0085}`
        // are stripped cleanly.
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !prev_ws {
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        let need_space = prev_ws && !out.is_empty();
        let need = usize::from(need_space) + 1;
        if count.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            out.push(' ');
            count += 1;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if truncated {
        // Reserve one scalar slot for the ellipsis so output never exceeds `max_chars`.
        while count >= max_chars && out.pop().is_some() {
            count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    } else if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn format_proto_badge(proto: &str) -> &'static str {
    if proto.eq_ignore_ascii_case("tcp") {
        "TCP"
    } else {
        "UDP"
    }
}

pub(super) fn format_exposure_badge_text(is_public_bind: bool, loc: UiLocale) -> &'static str {
    if is_public_bind {
        tr(loc, "公网监听", "Public")
    } else {
        tr(loc, "仅本机", "Loopback")
    }
}

pub(super) fn rule_confirm_copy(
    allow: bool,
    backend: FirewallBackendKind,
    port: u16,
    proto_upper: &str,
    loc: UiLocale,
) -> (String, &'static str, &'static str) {
    let heading = match (allow, backend, loc) {
        (true, _, UiLocale::ZhCn) => format!("添加放行规则 {port}/{proto_upper}？"),
        (true, _, UiLocale::EnUs) => format!("Allow port {port}/{proto_upper}?"),
        (false, FirewallBackendKind::Firewalld, UiLocale::ZhCn) => {
            format!("从 firewalld 移除规则 {port}/{proto_upper}？")
        }
        (false, FirewallBackendKind::Firewalld, UiLocale::EnUs) => {
            format!("Remove firewalld rule {port}/{proto_upper}?")
        }
        (false, _, UiLocale::ZhCn) => format!("添加拒绝规则 {port}/{proto_upper}？"),
        (false, _, UiLocale::EnUs) => format!("Deny port {port}/{proto_upper}?"),
    };
    let body = match (allow, backend, loc) {
        (true, _, UiLocale::ZhCn) => {
            "将通过 Polkit 请求管理员权限放行该端口的入站流量，并立即重载防火墙规则。"
        }
        (true, _, UiLocale::EnUs) => {
            "Requests Polkit authorization to allow inbound traffic on this port immediately."
        }
        (false, FirewallBackendKind::Firewalld, UiLocale::ZhCn) => {
            "在 firewalld 下选择「拒绝」会通过 Polkit 移除该端口的永久放行规则并重载。"
        }
        (false, FirewallBackendKind::Firewalld, UiLocale::EnUs) => {
            "On firewalld, Deny requests Polkit authorization to remove the permanent port rule and reload."
        }
        (false, _, UiLocale::ZhCn) => {
            "将通过 Polkit 请求管理员权限拒绝该端口的入站流量，并立即生效。"
        }
        (false, _, UiLocale::EnUs) => {
            "Requests Polkit authorization to deny inbound traffic on this port immediately."
        }
    };
    let accept = if allow {
        tr(loc, "授权放行", "Allow Port")
    } else {
        tr(loc, "授权应用", "Apply Rule")
    };
    (heading, body, accept)
}

pub(super) fn rule_apply_success_toast(
    allow: bool,
    port: u16,
    proto_upper: &str,
    loc: UiLocale,
) -> String {
    match (allow, loc) {
        (true, UiLocale::ZhCn) => format!("已添加放行规则：{port}/{proto_upper}"),
        (false, UiLocale::ZhCn) => format!("已应用拒绝/移除规则：{port}/{proto_upper}"),
        (true, UiLocale::EnUs) => format!("Applied allow rule: {port}/{proto_upper}"),
        (false, UiLocale::EnUs) => format!("Applied deny/remove rule: {port}/{proto_upper}"),
    }
}

pub(super) fn rule_apply_error_toast(err: &SystemOpsError, loc: UiLocale) -> String {
    if matches!(err, SystemOpsError::PermissionDenied(_)) {
        return tr(
            loc,
            "已取消 Polkit 授权，防火墙规则未变更。",
            "Polkit authentication cancelled; firewall rules unchanged.",
        )
        .to_string();
    }
    let clean_err = sanitize_display_text(&err.to_string(), MAX_ERROR_DISPLAY_CHARS);
    match loc {
        UiLocale::ZhCn => format!("添加端口规则失败：{clean_err}"),
        UiLocale::EnUs => format!("Failed applying port rule: {clean_err}"),
    }
}
