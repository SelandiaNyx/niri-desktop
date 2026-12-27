//! Whitespace-first bounded Bidi/control sanitization and pure display/copy helpers for
//! `packages_security::firewall_ports::ports_card`.
//!
//! - **Owns**:
//!   - `sanitize_display_text`: Re-export of canonical `domains::sanitize::sanitize_single_line`
//!     so CR/LF/TAB/VT/FF/NEL and Unicode whitespace collapse to `' '` before stripping remaining
//!     C0/C1 controls and Bidi/zero-width format characters, bounded in-loop with `'…'`.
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

/// Sanitize untrusted text strictly for single-line GTK display (canonical whitespace-first
/// Bidi/control stripper with scalar-bounded `'…'` truncation).
///
/// **Never** pass the returned string to Polkit or shell helpers.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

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
