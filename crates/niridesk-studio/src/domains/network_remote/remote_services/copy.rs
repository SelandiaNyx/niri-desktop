//! Pure localized copy, badge/subtitle derivation, and Bidi-safe error sanitization for
//! `network_remote::remote_services` (`"net-remote"`).
//!
//! - **Owns**: Tooltip, confirmation-dialog, and toast copy for `sshd.service` and
//!   `tailscaled.service`; badge/subtitle state mapping; Unicode invisible/Bidi and control
//!   sanitization for backend error strings surfaced in toast notifications.
//! - **Does NOT own**: GTK widgets (`rows.rs`, `actions.rs`), async probing (`mod.rs`), or
//!   systemd/Polkit mutations (`niridesk-sys`).
//! - **Safety & invariants**: Pure functions only (zero GTK init, zero `unsafe`, zero panicking
//!   paths). Whitespace runs including `\r`/`\n`/`\t` are collapsed *before* stripping control
//!   characters so embedded newlines separate words rather than gluing tokens together.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RemoteSecurityReport, RemoteServiceKind, SystemOpsError};

use crate::domains::BadgeKind;

/// Max visible Unicode scalar values for sanitized backend error messages in toasts.
pub(super) const REMOTE_ERROR_MAX_CHARS: usize = 240;

/// Returns `true` for Unicode invisible/Bidi format controls (ALM, ZWSP/ZWNJ/ZWJ/LRM/RLM,
/// embeddings/overrides, Word Joiner, isolates, and BOM) that can spoof visual order inside GTK
/// toast notifications or labels.
const fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize untrusted backend error text before surfacing it inside GTK toast notifications.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   before checking `char::is_control()`.
/// - Strips Unicode invisible/Bidi format controls (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and remaining C0/C1 control
///   characters.
/// - Trims leading/trailing spaces and caps length to `max_chars` scalar values with `'…'`.
pub(super) fn sanitize_remote_error(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for c in raw.chars() {
        // Collapse CR/LF/TAB before is_control() because Rust marks them as control chars.
        if c.is_whitespace() {
            if out_chars > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let needed = 1 + usize::from(pending_space);
        if out_chars + needed > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_chars += 1;
            pending_space = false;
        }
        out.push(c);
        out_chars += 1;
    }

    if !truncated {
        return out;
    }

    let keep = max_chars.saturating_sub(1);
    while out_chars > keep && out.pop().is_some() {
        out_chars -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Tooltip explaining the privileged Polkit action for a remote daemon toggle button.
pub(in crate::domains::network_remote) fn remote_service_tooltip(
    service: RemoteServiceKind,
    enable: bool,
    locale: UiLocale,
) -> &'static str {
    match (service, enable, locale) {
        (RemoteServiceKind::Sshd, true, UiLocale::ZhCn) => {
            "通过 Polkit 授权启用并立即启动 sshd.service"
        }
        (RemoteServiceKind::Sshd, false, UiLocale::ZhCn) => {
            "通过 Polkit 授权停用并关闭 sshd.service"
        }
        (RemoteServiceKind::Tailscaled, true, UiLocale::ZhCn) => {
            "通过 Polkit 授权启用并立即启动 tailscaled.service"
        }
        (RemoteServiceKind::Tailscaled, false, UiLocale::ZhCn) => {
            "通过 Polkit 授权停用并关闭 tailscaled.service"
        }
        (RemoteServiceKind::Sshd, true, UiLocale::EnUs) => {
            "Enable and start sshd.service via Polkit"
        }
        (RemoteServiceKind::Sshd, false, UiLocale::EnUs) => {
            "Disable and stop sshd.service via Polkit"
        }
        (RemoteServiceKind::Tailscaled, true, UiLocale::EnUs) => {
            "Enable and start tailscaled.service via Polkit"
        }
        (RemoteServiceKind::Tailscaled, false, UiLocale::EnUs) => {
            "Disable and stop tailscaled.service via Polkit"
        }
    }
}

/// Confirmation dialog `(heading, body, accept_label)` before toggling a remote daemon.
pub(in crate::domains::network_remote) fn remote_service_confirm_copy(
    service: RemoteServiceKind,
    enable: bool,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match (service, enable, locale) {
        (RemoteServiceKind::Sshd, true, UiLocale::ZhCn) => (
            "启用 SSH 远程登录服务？",
            "将通过 Polkit 授权执行启用 sshd.service，允许远程通过 SSH 访问本机。是否继续？",
            "授权启用",
        ),
        (RemoteServiceKind::Sshd, false, UiLocale::ZhCn) => (
            "停用 SSH 远程登录服务？",
            "将通过 Polkit 授权停用 sshd.service 并关闭入站 SSH 监听。是否继续？",
            "授权停用",
        ),
        (RemoteServiceKind::Tailscaled, true, UiLocale::ZhCn) => (
            "启用 Tailscale 组网守护？",
            "将通过 Polkit 授权启用并立即启动 tailscaled.service 守护进程。是否继续？",
            "授权启用",
        ),
        (RemoteServiceKind::Tailscaled, false, UiLocale::ZhCn) => (
            "停用 Tailscale 组网守护？",
            "将通过 Polkit 授权停用 tailscaled.service 并断开虚拟组网隧道。是否继续？",
            "授权停用",
        ),
        (RemoteServiceKind::Sshd, true, UiLocale::EnUs) => (
            "Enable SSH Server?",
            "Requests Polkit authorization to enable and start sshd.service for remote SSH login. Continue?",
            "Authorize & Enable",
        ),
        (RemoteServiceKind::Sshd, false, UiLocale::EnUs) => (
            "Disable SSH Server?",
            "Requests Polkit authorization to disable and stop sshd.service. Continue?",
            "Authorize & Disable",
        ),
        (RemoteServiceKind::Tailscaled, true, UiLocale::EnUs) => (
            "Enable Tailscale Daemon?",
            "Requests Polkit authorization to enable and start tailscaled.service. Continue?",
            "Authorize & Enable",
        ),
        (RemoteServiceKind::Tailscaled, false, UiLocale::EnUs) => (
            "Disable Tailscale Daemon?",
            "Requests Polkit authorization to disable and stop tailscaled.service. Continue?",
            "Authorize & Disable",
        ),
    }
}

/// Toast shown after a remote daemon toggle completes successfully.
pub(super) fn remote_service_toggled_toast(
    service: RemoteServiceKind,
    enable: bool,
    locale: UiLocale,
) -> &'static str {
    match (service, enable, locale) {
        (RemoteServiceKind::Sshd, true, UiLocale::ZhCn) => "已启用并启动 SSH 服务。",
        (RemoteServiceKind::Sshd, false, UiLocale::ZhCn) => "已停用 SSH 服务。",
        (RemoteServiceKind::Tailscaled, true, UiLocale::ZhCn) => "已启用并启动 Tailscale 服务。",
        (RemoteServiceKind::Tailscaled, false, UiLocale::ZhCn) => "已停用 Tailscale 服务。",
        (RemoteServiceKind::Sshd, true, UiLocale::EnUs) => "SSH service enabled and started.",
        (RemoteServiceKind::Sshd, false, UiLocale::EnUs) => "SSH service disabled.",
        (RemoteServiceKind::Tailscaled, true, UiLocale::EnUs) => {
            "Tailscale service enabled and started."
        }
        (RemoteServiceKind::Tailscaled, false, UiLocale::EnUs) => "Tailscale service disabled.",
    }
}

/// Format a sanitized error message with a localized fallback when nothing printable remains.
pub(super) fn sanitize_error_or_unknown(raw: &str, locale: UiLocale) -> String {
    let safe = sanitize_remote_error(raw, REMOTE_ERROR_MAX_CHARS);
    if safe.is_empty() {
        tr(locale, "未知错误", "unknown error").to_string()
    } else {
        safe
    }
}

/// Format a sanitized error toast for failed `sshd` / `tailscaled` Polkit toggles.
pub(super) fn format_remote_toggle_error(err: &SystemOpsError, locale: UiLocale) -> String {
    let msg = sanitize_error_or_unknown(&err.to_string(), locale);
    match locale {
        UiLocale::ZhCn => format!("切换远程服务失败：{msg}"),
        UiLocale::EnUs => format!("Failed toggling remote service: {msg}"),
    }
}

/// Format a sanitized error toast for failed user `xdg-desktop-portal` restarts.
pub(super) fn format_portal_restart_error(err: &SystemOpsError, locale: UiLocale) -> String {
    let msg = sanitize_error_or_unknown(&err.to_string(), locale);
    match locale {
        UiLocale::ZhCn => format!("重启桌面共享门户失败：{msg}"),
        UiLocale::EnUs => format!("Failed restarting desktop portal: {msg}"),
    }
}

/// Compute the status badge kind and label for the SSH row.
pub(super) fn ssh_badge_state(
    rep: &RemoteSecurityReport,
    sshd_installed: Option<bool>,
    locale: UiLocale,
) -> (BadgeKind, &'static str) {
    match sshd_installed {
        None => (BadgeKind::Neutral, tr(locale, "检测中…", "Checking…")),
        Some(false) => (BadgeKind::Warn, tr(locale, "未安装", "Not installed")),
        Some(true) if rep.sshd_active => (BadgeKind::Ok, tr(locale, "运行中", "Active")),
        Some(true) if rep.ssh_agent_socket_present => {
            (BadgeKind::Neutral, tr(locale, "仅密钥代理", "Agent Only"))
        }
        Some(true) => (BadgeKind::Neutral, tr(locale, "待机", "Standby")),
    }
}

/// Compute the status badge kind and label for the Tailscale row.
pub(super) fn tailscale_badge_state(
    rep: &RemoteSecurityReport,
    locale: UiLocale,
) -> (BadgeKind, &'static str) {
    if rep.tailscale_active {
        (BadgeKind::Ok, tr(locale, "已在线", "Active"))
    } else if !rep.tailscale_installed {
        (BadgeKind::Warn, tr(locale, "未安装", "Not installed"))
    } else {
        (BadgeKind::Neutral, tr(locale, "待机", "Standby"))
    }
}

/// Compute the status badge kind and label for the Wayland XDG portal row.
pub(super) fn portal_badge_state(
    portal_ok: Option<bool>,
    locale: UiLocale,
) -> (BadgeKind, &'static str) {
    match portal_ok {
        Some(true) => (BadgeKind::Ok, tr(locale, "运行中", "Active")),
        Some(false) => (BadgeKind::Warn, tr(locale, "未激活", "Inactive")),
        None => (BadgeKind::Neutral, tr(locale, "检测中…", "Checking…")),
    }
}

/// Format the descriptive subtitle for the SSH row.
pub(super) fn ssh_subtitle(
    rep: &RemoteSecurityReport,
    sshd_installed: Option<bool>,
    locale: UiLocale,
) -> String {
    match sshd_installed {
        None => tr(
            locale,
            "正在异步探测 SSH 服务端与密钥代理状态…",
            "Checking SSH daemon (sshd.service) and agent status...",
        )
        .to_string(),
        Some(false) => tr(
            locale,
            "未安装 SSH 服务端 (sshd.service)，可通过软件仓库搜索安装 openssh 后在此直接启停管理。",
            "SSH server (sshd.service) is not installed; install openssh from Repo Search to manage it here.",
        )
        .to_string(),
        Some(true) => match locale {
            UiLocale::ZhCn => format!(
                "sshd.service：{} · 密钥代理套接字：{}",
                if rep.sshd_active { "运行中" } else { "未启用" },
                if rep.ssh_agent_socket_present {
                    "已挂载"
                } else {
                    "未激活"
                }
            ),
            UiLocale::EnUs => format!(
                "sshd.service: {} · SSH Agent Socket: {}",
                if rep.sshd_active {
                    "Active"
                } else {
                    "Inactive"
                },
                if rep.ssh_agent_socket_present {
                    "Present"
                } else {
                    "Inactive"
                }
            ),
        },
    }
}

/// Format the descriptive subtitle for the Tailscale row.
pub(super) fn tailscale_subtitle(rep: &RemoteSecurityReport, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "客户端：{} · 隧道状态：{}",
            if rep.tailscale_installed {
                "已安装"
            } else {
                "未安装"
            },
            if rep.tailscale_active {
                "已在线"
            } else {
                "未连接"
            }
        ),
        UiLocale::EnUs => format!(
            "Client: {} · Tunnel: {}",
            if rep.tailscale_installed {
                "Installed"
            } else {
                "Not Installed"
            },
            if rep.tailscale_active {
                "Online"
            } else {
                "Standby"
            }
        ),
    }
}
