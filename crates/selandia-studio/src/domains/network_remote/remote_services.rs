//! Domain 5 Sub-tab 4 (`"remote"`) — SSH, Tailscale Mesh VPN & Wayland Desktop Portal
//! Controls (`"net-remote"`).
//!
//! - **Owns**:
//!   - Live status & Polkit start/stop governance for allowlisted remote units (`sshd.service`,
//!     `tailscaled.service`) via `control_remote_service_via_polkit` with `confirm_destructive`
//!     guards, SSH key-agent socket visibility, and one-click user `xdg-desktop-portal.service`
//!     restart (`restart_xdg_portal_user`) for Wayland screen sharing recovery.
//! - **Does NOT own**: Wi-Fi/NICs (`wifi_interfaces.rs`), VPN/Proxy/Hosts (`vpn_proxy_hosts.rs`),
//!   or Bluetooth peripherals (`bluetooth_devices.rs`).
//! - **Fault-isolation & safety boundaries**: Never invokes `pkexec` or systemd mutations during
//!   `read_only_mode` or unit tests; gracefully displays `Not installed` badges on Arch hosts
//!   without `openssh` or `tailscale`.

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{StudioTab, UiLocale};
use selandia_sys::{
    RemoteSecurityReport, RemoteServiceKind, SystemOpsError, control_remote_service_via_polkit,
    is_remote_service_installed, probe_remote_and_security, restart_xdg_portal_user,
    systemctl_is_active,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, confirm_destructive,
    safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build the `"net-remote"` card inside Domain 5 Sub-tab 4 (`"remote"`).
pub(super) fn build_remote_services_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (rem_card, rem_actions, rem_body) = build_section_card(
        tr(loc, "远程访问与屏幕共享", "Remote Access & Screen Sharing"),
        Some(tr(
            loc,
            "检视 SSH 服务与密钥代理、Tailscale 虚拟组网以及 Wayland 远程桌面共享门户运行状态。",
            "Inspect SSH daemon and key agent, Tailscale mesh networking, and Wayland remote desktop portal status.",
        )),
    );

    let refresh_rem_btn = gtk4::Button::with_label(tr(loc, "刷新状态", "Refresh"));
    refresh_rem_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_rem_btn);
    rem_actions.append(&refresh_rem_btn);

    let rem_cards_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    rem_body.append(&rem_cards_box);

    // Avoid blocking the GTK main thread with synchronous PATH/unit-file probing on card build.
    populate_remote_cards(
        &rem_cards_box,
        &initial.remote_security,
        None,
        None,
        runtime,
        coord,
        loc,
    );
    {
        let rt_init = runtime.clone();
        let coord_init = coord.clone();
        let box_init = rem_cards_box.clone();
        coord.spawn_scoped(
            &rt_init.clone(),
            probe_remote_panel_state(),
            move |(rep, sshd_inst, portal_ok)| {
                populate_remote_cards(
                    &box_init,
                    &rep,
                    Some(sshd_inst),
                    Some(portal_ok),
                    &rt_init,
                    &coord_init,
                    loc,
                );
            },
        );
    }

    {
        let rt = runtime.clone();
        let box_c = rem_cards_box;
        let coord_c = coord.clone();
        refresh_rem_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let box_done = box_c.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                probe_remote_panel_state(),
                move |(rep, sshd_inst, portal_ok)| {
                    btn_done.set_sensitive(true);
                    populate_remote_cards(
                        &box_done,
                        &rep,
                        Some(sshd_inst),
                        Some(portal_ok),
                        &rt_done,
                        &coord_done,
                        loc,
                    );
                },
            );
        });
    }

    rem_card
}

async fn probe_remote_panel_state() -> (RemoteSecurityReport, bool, bool) {
    let (rep, sshd_inst, portal_ok) = tokio::join!(
        probe_remote_and_security(),
        tokio::task::spawn_blocking(|| is_remote_service_installed(RemoteServiceKind::Sshd)),
        systemctl_is_active("xdg-desktop-portal.service", true)
    );
    (rep, sshd_inst.unwrap_or(false), portal_ok)
}

pub(super) fn remote_service_tooltip(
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

pub(super) fn remote_service_confirm_copy(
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

fn build_remote_service_action_button(
    service: RemoteServiceKind,
    active: bool,
    container: &gtk4::Box,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) -> gtk4::Button {
    let want_enable = !active;
    let btn = gtk4::Button::with_label(if active {
        tr(locale, "停用服务", "Disable")
    } else {
        tr(locale, "启用服务", "Enable")
    });
    if active {
        btn.add_css_class("nyx-action-danger");
    } else {
        btn.add_css_class("nyx-pill-btn");
    }
    btn.set_valign(gtk4::Align::Center);
    btn.set_sensitive(!rt.read_only_mode);
    if rt.read_only_mode {
        btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        btn.set_tooltip_text(Some(remote_service_tooltip(service, want_enable, locale)));
    }
    set_pointer(&btn);

    let box_c = container.clone();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    btn.connect_clicked(move |clicked| {
        if rt_c.read_only_mode {
            return;
        }
        let (heading, body, accept) = remote_service_confirm_copy(service, want_enable, locale);

        let btn_run = clicked.clone();
        let box_run = box_c.clone();
        let rt_run = rt_c.clone();
        let coord_run = coord_c.clone();

        confirm_destructive(Some(clicked), heading, body, accept, move || {
            btn_run.set_sensitive(false);
            let btn_done = btn_run.clone();
            let box_done = box_run.clone();
            let rt_done = rt_run.clone();
            let coord_done = coord_run.clone();

            coord_run.spawn_scoped(
                &rt_run,
                async move {
                    control_remote_service_via_polkit(service, want_enable).await?;
                    Ok::<_, SystemOpsError>(probe_remote_panel_state().await)
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((rep, sshd_inst, portal_ok)) => {
                            populate_remote_cards(
                                &box_done,
                                &rep,
                                Some(sshd_inst),
                                Some(portal_ok),
                                &rt_done,
                                &coord_done,
                                locale,
                            );
                            let msg = match (service, want_enable, locale) {
                                (RemoteServiceKind::Sshd, true, UiLocale::ZhCn) => {
                                    "已启用并启动 SSH 服务。"
                                }
                                (RemoteServiceKind::Sshd, false, UiLocale::ZhCn) => {
                                    "已停用 SSH 服务。"
                                }
                                (RemoteServiceKind::Tailscaled, true, UiLocale::ZhCn) => {
                                    "已启用并启动 Tailscale 服务。"
                                }
                                (RemoteServiceKind::Tailscaled, false, UiLocale::ZhCn) => {
                                    "已停用 Tailscale 服务。"
                                }
                                (RemoteServiceKind::Sshd, true, UiLocale::EnUs) => {
                                    "SSH service enabled and started."
                                }
                                (RemoteServiceKind::Sshd, false, UiLocale::EnUs) => {
                                    "SSH service disabled."
                                }
                                (RemoteServiceKind::Tailscaled, true, UiLocale::EnUs) => {
                                    "Tailscale service enabled and started."
                                }
                                (RemoteServiceKind::Tailscaled, false, UiLocale::EnUs) => {
                                    "Tailscale service disabled."
                                }
                            };
                            coord_done.toast(msg);
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            coord_done.toast(tr(
                                locale,
                                "已取消 Polkit 授权，远程服务状态未变更。",
                                "Polkit authentication cancelled; service state unchanged.",
                            ));
                        }
                        Err(err) => {
                            let msg = match locale {
                                UiLocale::ZhCn => format!("切换远程服务失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling remote service: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    });

    btn
}

fn build_install_jump_button(
    coord: &DomainCoordinator,
    tooltip: &str,
    locale: UiLocale,
) -> gtk4::Button {
    let btn = gtk4::Button::with_label(tr(locale, "前往安装", "Find Package"));
    btn.add_css_class("nyx-pill-btn");
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    set_pointer(&btn);
    let coord_jump = coord.clone();
    btn.connect_clicked(move |_| {
        coord_jump.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
    });
    btn
}

fn populate_remote_cards(
    container: &gtk4::Box,
    rep: &RemoteSecurityReport,
    sshd_installed: Option<bool>,
    portal_ok: Option<bool>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);

    let ssh_badge = match sshd_installed {
        None => (BadgeKind::Neutral, tr(locale, "检测中…", "Checking…")),
        Some(false) => (BadgeKind::Warn, tr(locale, "未安装", "Not installed")),
        Some(true) if rep.sshd_active => (BadgeKind::Ok, tr(locale, "运行中", "Active")),
        Some(true) if rep.ssh_agent_socket_present => {
            (BadgeKind::Neutral, tr(locale, "仅密钥代理", "Agent Only"))
        }
        Some(true) => (BadgeKind::Neutral, tr(locale, "待机", "Standby")),
    };

    let ts_badge = if rep.tailscale_active {
        (BadgeKind::Ok, tr(locale, "已在线", "Active"))
    } else if !rep.tailscale_installed {
        (BadgeKind::Warn, tr(locale, "未安装", "Not installed"))
    } else {
        (BadgeKind::Neutral, tr(locale, "待机", "Standby"))
    };

    let portal_badge = match portal_ok {
        Some(true) => (BadgeKind::Ok, tr(locale, "运行中", "Active")),
        Some(false) => (BadgeKind::Warn, tr(locale, "未激活", "Inactive")),
        None => (BadgeKind::Neutral, tr(locale, "检测中…", "Checking…")),
    };

    let ssh_sub = match sshd_installed {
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
                if rep.ssh_agent_socket_present { "已挂载" } else { "未激活" }
            ),
            UiLocale::EnUs => format!(
                "sshd.service: {} · SSH Agent Socket: {}",
                if rep.sshd_active { "Active" } else { "Inactive" },
                if rep.ssh_agent_socket_present { "Present" } else { "Inactive" }
            ),
        },
    };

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

    let portal_btn = gtk4::Button::with_label(tr(locale, "重启门户", "Restart Portal"));
    portal_btn.add_css_class("nyx-pill-btn");
    portal_btn.set_valign(gtk4::Align::Center);
    portal_btn.set_sensitive(!rt.read_only_mode);
    if rt.read_only_mode {
        portal_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        portal_btn.set_tooltip_text(Some(tr(
            locale,
            "重启用户态 xdg-desktop-portal.service 以恢复屏幕共享",
            "Restart user xdg-desktop-portal.service to recover screen sharing",
        )));
    }
    set_pointer(&portal_btn);
    {
        let box_c = container.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        portal_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let box_done = box_c.clone();
            let rt_done = rt_c.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    restart_xdg_portal_user().await?;
                    Ok::<_, SystemOpsError>(probe_remote_panel_state().await)
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((rep, sshd_inst, portal_ok)) => {
                            populate_remote_cards(
                                &box_done,
                                &rep,
                                Some(sshd_inst),
                                Some(portal_ok),
                                &rt_done,
                                &coord_done,
                                locale,
                            );
                            coord_done.toast(tr(
                                locale,
                                "桌面共享门户已重启。",
                                "Desktop sharing portal restarted.",
                            ));
                        }
                        Err(err) => {
                            let msg = match locale {
                                UiLocale::ZhCn => format!("重启桌面共享门户失败：{err}"),
                                UiLocale::EnUs => format!("Failed restarting desktop portal: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    let items = [
        (
            "network-server-symbolic",
            tr(locale, "SSH 安全远程服务与密钥代理", "SSH Daemon & Key Agent"),
            ssh_sub,
            ssh_badge,
            ssh_action,
        ),
        (
            "network-vpn-symbolic",
            tr(locale, "Tailscale 零配置组网隧道", "Tailscale Mesh VPN"),
            match locale {
                UiLocale::ZhCn => format!(
                    "客户端：{} · 隧道状态：{}",
                    if rep.tailscale_installed { "已安装" } else { "未安装" },
                    if rep.tailscale_active { "已在线" } else { "未连接" }
                ),
                UiLocale::EnUs => format!(
                    "Client: {} · Tunnel: {}",
                    if rep.tailscale_installed { "Installed" } else { "Not Installed" },
                    if rep.tailscale_active { "Online" } else { "Standby" }
                ),
            },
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
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        let icon = safe_icon(Some(icon_name), "network-wired-activated-symbolic");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nyx-nav-title");
        t.set_halign(gtk4::Align::Start);
        let s = gtk4::Label::new(Some(&sub_txt));
        s.add_css_class("nyx-caption");
        s.set_halign(gtk4::Align::Start);
        s.set_wrap(true);
        s.set_xalign(0.0);
        col.append(&t);
        col.append(&s);

        let badge = gtk4::Label::new(None);
        badge.set_valign(gtk4::Align::Center);
        set_badge_state(&badge, badge_kind, badge_text);

        row.append(&icon);
        row.append(&col);
        row.append(&badge);
        if let Some(btn) = action_btn {
            row.append(&btn);
        }
        container.append(&row);
    }
}
