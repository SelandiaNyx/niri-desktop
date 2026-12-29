//! Shared widget state (`SecurityCardState`), pure probe/copy helpers, and row rendering for
//! `packages_security::firewall_ports::security_card`.
//!
//! - **Owns**:
//!   - `SecurityCardState`: Weak widget handles (`sec_body`, `refresh_btn`), monotonic `refresh_gen`
//!     guard, `fw_busy` lock flag, and domain references.
//!   - `probe_screencast_rules_present`: Bounded, symlink-safe KDL content check (always called in
//!     `spawn_blocking`).
//!   - `probe_polkit_agent_online`: Bounded async session-daemon ping probe for the embedded Polkit
//!     agent (never called synchronously on the GTK main thread).
//!   - `firewall_row_desc_and_badge`: Pure single-language copy helper for the firewall row.
//!   - `populate_security_rows`: Renders the 4 security status rows and attaches Polkit actions.
//! - **Does NOT own**: Polkit confirmation dialogs or async mutation execution (`polkit_actions.rs`).
//! - **Safety**: Weak widget references prevent reference cycles; no blocking I/O occurs inside
//!   `populate_security_rows`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{HostFirewallBackend, RemoteSecurityReport};

use super::polkit_actions::{append_firewall_actions, summary};
use crate::domains::packages_security::firewall_ports::helpers::format_keyring_security_summary;
use crate::domains::packages_security::shared::DomainSyncHooks;
use crate::domains::{DomainCoordinator, build_list, clear_box_children, safe_icon};
use crate::runtime::StudioRuntime;
use niridesk_sys::app_store_and_netsec::firewall_ports::{
    FirewallIssue, FirewallPanel, FirewallSwitch,
};

/// Weak-handle and generation-guarded state shared across `"pkg-security"` callbacks.
pub(super) struct SecurityCardState {
    pub(super) sec_body: glib::WeakRef<gtk4::Box>,
    pub(super) refresh_btn: glib::WeakRef<gtk4::Button>,
    pub(super) refresh_gen: Rc<Cell<u64>>,
    pub(super) fw_busy: Rc<Cell<bool>>,
    pub(super) remote_sec: Rc<RefCell<RemoteSecurityReport>>,
    pub(super) fw_panel: RefCell<Result<Option<FirewallPanel>, FirewallIssue>>,
    pub(super) fw_undo: RefCell<Option<FirewallSwitch>>,
    pub(super) fw_backend_loaded: Rc<Cell<bool>>,
    pub(super) polkit_ok: Rc<Cell<bool>>,
    pub(super) screencast_ok: Rc<Cell<bool>>,
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) hooks: DomainSyncHooks,
    pub(super) loc: UiLocale,
}

impl SecurityCardState {
    pub(super) fn accept_panel(&self, latest: Result<Option<FirewallPanel>, FirewallIssue>) {
        let valid = latest.as_ref().ok().and_then(Option::as_ref);
        let mut undo = self.fw_undo.borrow_mut();
        if !undo
            .as_ref()
            .is_some_and(|action| valid.is_some_and(|p| p.accepts(action)))
        {
            // A completed undo can itself leave a fresh systemd receipt.
            // Never silently retarget this card to that receipt, or to an
            // unrelated startup change after a live-protection transaction.
            *undo = if self.fw_backend_loaded.get() {
                None
            } else {
                valid.and_then(FirewallPanel::startup_undo)
            };
        }
        *self.fw_panel.borrow_mut() = latest;
        self.fw_backend_loaded.set(true);
    }
    pub(super) fn bump_refresh_gen(&self) -> u64 {
        let next = self.refresh_gen.get().wrapping_add(1);
        self.refresh_gen.set(next);
        next
    }

    pub(super) fn set_refresh_btn_sensitive(&self, sensitive: bool) {
        if let Some(btn) = self.refresh_btn.upgrade() {
            btn.set_sensitive(sensitive);
        }
    }
}

const MAX_SCREENCAST_KDL_BYTES: usize = 512 * 1024;
const POLKIT_PING_TIMEOUT: Duration = Duration::from_millis(250);
const BLOCK_OUT_FROM_TOKEN: &[u8] = b"block-out-from";

#[inline]
fn is_kdl_token_boundary(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b';')
}

/// Scans valid UTF-8 KDL text for a standalone `block-out-from` token outside `//` line comments,
/// nested `/* ... */` block comments, and double-quoted string literals.
fn kdl_has_block_out_from(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    let mut in_line_comment = false;
    let mut block_comment_depth = 0usize;
    let mut in_string = false;
    let mut prev_was_boundary = true;

    while i < bytes.len() {
        let b = bytes[i];
        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
                prev_was_boundary = true;
            }
            i += 1;
            continue;
        }
        if block_comment_depth > 0 {
            if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
                block_comment_depth = block_comment_depth.saturating_add(1);
                i += 2;
            } else if b == b'*' && bytes.get(i + 1) == Some(&b'/') {
                block_comment_depth -= 1;
                if block_comment_depth == 0 {
                    prev_was_boundary = true;
                }
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if in_string {
            if b == b'\\' {
                // Skip escaped character (bounded by loop guard).
                i = i.saturating_add(2);
            } else {
                if b == b'"' {
                    in_string = false;
                    prev_was_boundary = false;
                }
                i += 1;
            }
            continue;
        }

        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            in_line_comment = true;
            prev_was_boundary = true;
            i += 2;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            block_comment_depth = 1;
            prev_was_boundary = true;
            i += 2;
            continue;
        }
        if b == b'"' {
            in_string = true;
            prev_was_boundary = false;
            i += 1;
            continue;
        }

        if prev_was_boundary && bytes[i..].starts_with(BLOCK_OUT_FROM_TOKEN) {
            let end = i + BLOCK_OUT_FROM_TOKEN.len();
            let after_ok = match bytes.get(end) {
                None => true,
                Some(&next) if is_kdl_token_boundary(next) => true,
                Some(b'/') => matches!(bytes.get(end + 1), Some(b'/' | b'*')),
                _ => false,
            };
            if after_ok {
                return true;
            }
        }

        prev_was_boundary = is_kdl_token_boundary(b);
        i += 1;
    }
    false
}

fn file_has_screencast_block_out(path: &Path) -> bool {
    let Ok(content) =
        niridesk_sys::fs_safe::read_string_bounded_strict(path, MAX_SCREENCAST_KDL_BYTES, true)
    else {
        return false;
    };
    kdl_has_block_out_from(&content)
}

/// Checks whether a running Niri setup contains non-comment `block-out-from` rules inside
/// `conf/layer-rules.kdl` or `theme/theme.kdl` using bounded, symlink-safe reads.
/// Always invoke via `tokio::task::spawn_blocking`, never on the GTK main thread.
pub(super) fn probe_screencast_rules_present(niri_root_config: &Path, has_niri: bool) -> bool {
    if !has_niri {
        return false;
    }
    let Some(dir) = niri_root_config.parent() else {
        return false;
    };
    [
        dir.join("conf/layer-rules.kdl"),
        dir.join("theme/theme.kdl"),
    ]
    .iter()
    .any(|path| file_has_screencast_block_out(path))
}

/// Probes whether the NiriDesk shell daemon (hosting the embedded Polkit agent) responds to
/// `DaemonRequest::Ping` over the session IPC socket within a short timeout.
pub(super) async fn probe_polkit_agent_online(socket_path: &Path) -> bool {
    matches!(
        IpcClient::send_oneshot_with_timeout(
            socket_path,
            DaemonRequest::Ping,
            POLKIT_PING_TIMEOUT,
        )
        .await,
        Ok(DaemonResponse::Pong { .. })
    )
}

/// Computes the pure single-language description, badge text, and `ok` flag for the firewall row.
pub(super) fn firewall_row_desc_and_badge(
    fw_ok: bool,
    fw_backend: Option<HostFirewallBackend>,
    fw_backend_loaded: bool,
    loc: UiLocale,
) -> (&'static str, &'static str, bool) {
    let desc = if fw_ok {
        tr(
            loc,
            "防火墙服务正在运行。",
            "The firewall service is running.",
        )
    } else if !fw_backend_loaded {
        tr(
            loc,
            "正在后台检测本机防火墙组件…",
            "Detecting installed host firewall backend...",
        )
    } else if fw_backend.is_some() {
        tr(
            loc,
            "当前未启用主机防火墙服务。",
            "Host firewall service is currently inactive.",
        )
    } else {
        tr(
            loc,
            "未检测到 UFW 或 firewalld 防火墙组件。",
            "Neither UFW nor firewalld is installed.",
        )
    };
    let badge = if fw_ok {
        tr(loc, "运行中", "Running")
    } else {
        tr(loc, "待检查", "Review")
    };
    (desc, badge, fw_ok)
}

pub(super) fn populate_security_rows(state: &Rc<SecurityCardState>) {
    let Some(sec_body) = state.sec_body.upgrade() else {
        return;
    };
    clear_box_children(&sec_body);

    let loc = state.loc;
    let rs = state.remote_sec.borrow().clone();
    let polkit_ok = state.polkit_ok.get();
    let screencast_ok = state.screencast_ok.get();

    let (fw_desc, fw_badge, fw_ok) = summary(state);
    let (keyring_desc, keyring_badge, keyring_ok) =
        format_keyring_security_summary(&rs.keyring_audit, loc);

    let sec_rows: [(&str, &str, String, &'static str, bool); 4] = [
        (
            "security-high-symbolic",
            tr(loc, "主机网络防火墙 (UFW / firewalld)", "Host Firewall (UFW / firewalld)"),
            fw_desc.to_string(),
            fw_badge,
            fw_ok,
        ),
        (
            "dialog-password-symbolic",
            tr(loc, "Polkit 图形权限认证代理", "Polkit Authentication Agent"),
            if polkit_ok {
                tr(
                    loc,
                    "提权操作均通过原生会话鉴权弹窗验证当前用户身份。",
                    "Privileged actions authenticate cleanly via the session Polkit agent.",
                )
            } else {
                tr(
                    loc,
                    "桌面守护进程当前离线，Polkit 内嵌代理未在会话中运行。",
                    "Shell daemon is offline; embedded Polkit agent is currently inactive.",
                )
            }
            .to_string(),
            if polkit_ok {
                tr(loc, "已保护", "Protected")
            } else {
                tr(loc, "建议开启", "Recommended")
            },
            polkit_ok,
        ),
        (
            "channel-secure-symbolic",
            tr(loc, "会话加密密钥环服务", "Session Secret Keyring"),
            keyring_desc,
            keyring_badge,
            keyring_ok,
        ),
        (
            "view-conceal-symbolic",
            tr(loc, "录屏与投屏敏感弹窗自动屏蔽", "Screencast Privacy Protection"),
            if screencast_ok {
                tr(
                    loc,
                    "Niri 合成器自动对通知、剪贴板、AI 侧栏与鉴权弹窗开启投屏隐身保护。",
                    "Niri compositor automatically blocks notifications, clipboard, AI drawer, and Polkit from screencasts.",
                )
            } else {
                tr(
                    loc,
                    "未检测到运行中的 Niri 合成器或投屏屏蔽图层规则。",
                    "Running Niri compositor or screencast block-out layer rules not detected.",
                )
            }
            .to_string(),
            if screencast_ok {
                tr(loc, "已保护", "Protected")
            } else {
                tr(loc, "建议开启", "Recommended")
            },
            screencast_ok,
        ),
    ];

    let sec_list = build_list();
    for (idx, (icon_name, title_txt, desc_txt, badge_txt, ok)) in sec_rows.into_iter().enumerate() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        let icon = safe_icon(Some(icon_name), "emblem-system-symbolic");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nd-row-title");
        t.set_halign(gtk4::Align::Start);
        t.set_wrap(true);
        t.set_xalign(0.0);
        let d = gtk4::Label::new(Some(&desc_txt));
        d.add_css_class("nd-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_wrap(true);
        d.set_xalign(0.0);
        col.append(&t);
        col.append(&d);

        let badge = gtk4::Label::new(Some(badge_txt));
        badge.add_css_class("nd-badge");
        if ok {
            badge.add_css_class("nd-badge-ok");
        } else {
            badge.add_css_class("nd-badge-warn");
        }

        row.append(&icon);
        row.append(&col);
        row.append(&badge);

        if idx == 0 {
            append_firewall_actions(&col, state);
        }

        sec_list.append(&row);
        if idx == 2 {
            sec_list.append(&super::pam_details::build(&rs.keyring_audit.pam, loc));
        }
    }
    sec_body.append(&sec_list);
}
