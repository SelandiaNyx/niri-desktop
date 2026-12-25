//! List-row rendering for `network_remote::remote_services` (`"net-remote"`).
//!
//! - **Owns**: Rebuilding the SSH, Tailscale, and Wayland XDG Desktop Portal rows inside the
//!   `"net-remote"` card container from probed state.
//! - **Does NOT own**: Async probing (`mod.rs`), pure copy/badge derivation (`copy.rs`), or
//!   button confirmation/mutation handlers (`actions.rs`).
//! - **Safety & boundaries**: Always clears existing children via `clear_box_children` before
//!   repopulating; degrades gracefully to `Checking…` or `Not installed` jump buttons when
//!   optional daemons are unavailable.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RemoteSecurityReport, RemoteServiceKind};

use crate::domains::{DomainCoordinator, build_list_row, clear_box_children, set_badge_state};
use crate::runtime::StudioRuntime;

use super::actions::{
    build_install_jump_button, build_portal_restart_button, build_remote_service_action_button,
};
use super::copy::{
    portal_badge_state, ssh_badge_state, ssh_subtitle, tailscale_badge_state, tailscale_subtitle,
};

/// Rebuild the three remote-service rows inside `container`.
pub(super) fn populate_remote_cards(
    container: &gtk4::Box,
    rep: &RemoteSecurityReport,
    sshd_installed: Option<bool>,
    portal_ok: Option<bool>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);

    let ssh_badge = ssh_badge_state(rep, sshd_installed, locale);
    let ts_badge = tailscale_badge_state(rep, locale);
    let portal_badge = portal_badge_state(portal_ok, locale);

    let ssh_action = match sshd_installed {
        Some(true) => Some(build_remote_service_action_button(
            RemoteServiceKind::Sshd,
            rep.sshd_active,
            container,
            rt,
            coord,
            locale,
        )),
        Some(false) => Some(build_install_jump_button(
            coord,
            tr(
                locale,
                "前往软件仓库搜索安装 openssh",
                "Open Package Repo Search to install openssh",
            ),
            locale,
        )),
        None => None,
    };

    let ts_action = if rep.tailscale_installed {
        Some(build_remote_service_action_button(
            RemoteServiceKind::Tailscaled,
            rep.tailscale_active,
            container,
            rt,
            coord,
            locale,
        ))
    } else {
        Some(build_install_jump_button(
            coord,
            tr(
                locale,
                "前往软件仓库搜索安装 tailscale",
                "Open Package Repo Search to install tailscale",
            ),
            locale,
        ))
    };

    let portal_btn = build_portal_restart_button(container, rt, coord, locale);

    let items = [
        (
            "network-server-symbolic",
            tr(locale, "SSH 安全远程服务与密钥代理", "SSH Daemon & Key Agent"),
            ssh_subtitle(rep, sshd_installed, locale),
            ssh_badge,
            ssh_action,
        ),
        (
            "network-vpn-symbolic",
            tr(locale, "Tailscale 零配置组网隧道", "Tailscale Mesh VPN"),
            tailscale_subtitle(rep, locale),
            ts_badge,
            ts_action,
        ),
        (
            "video-display-symbolic",
            tr(
                locale,
                "Wayland 远程桌面与屏幕共享 (XDG Portal)",
                "Wayland Remote Desktop & ScreenCast Portal",
            ),
            tr(
                locale,
                "通过 PipeWire 与 xdg-desktop-portal 提供窗口级安全屏幕共享授权。",
                "Provides per-window Wayland screen sharing via PipeWire and xdg-desktop-portal.",
            )
            .to_string(),
            portal_badge,
            Some(portal_btn),
        ),
    ];

    for (icon_name, title_txt, sub_txt, (badge_kind, badge_text), action_btn) in items {
        let row = build_list_row(Some(icon_name), title_txt, Some(&sub_txt), false);
        let badge = gtk4::Label::new(None);
        badge.set_valign(gtk4::Align::Center);
        set_badge_state(&badge, badge_kind, badge_text);

        row.trailing.append(&badge);
        if let Some(btn) = action_btn {
            row.trailing.append(&btn);
        }
        container.append(&row.root);
    }
}
