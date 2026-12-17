//! Sub-tab 4 (`"firewall"`) — Host Firewall Toggle & Security Shield (`"pkg-security"`), plus
//! Live Listening Ports & Visual Firewall Port Rules Manager (`"pkg-ports-rules"`).
//!
//! - **Owns**:
//!   - `"pkg-security"`: `UFW` / `firewalld` Polkit toggle, Polkit agent check, secret keyring
//!     check, and Niri screencast privacy shield check.
//!   - `"pkg-ports-rules"`: Live `ss -H -tulpn` listening sockets (`probe_listening_ports`) sorted
//!     by public vs loopback exposure with owning process/PID, and visual firewall port rule builder
//!     + active rules list (`probe_firewall_rules`, `apply_firewall_port_rule_via_polkit`,
//!       `delete_ufw_rule_via_polkit`).
//! - **Does NOT own**: App store (`app_store.rs`), Arch repos (`repo_upgrade.rs`), or container
//!   engines (`containers.rs`).
//! - **Degradation**: Read-only probes never trigger `pkexec`; gracefully degrades when `ss`,
//!   `ufw`, or `firewalld` are absent or inactive on any `x86_64` Arch derivative.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    FirewallBackendKind, FirewallRulesSnapshot, HostFirewallBackend, ListeningPortInfo,
    RemoteSecurityReport, SystemOpsError, apply_firewall_port_rule_via_polkit,
    delete_ufw_rule_via_polkit, detect_installed_host_firewall, probe_firewall_rules,
    probe_listening_ports, probe_remote_and_security, toggle_host_firewall_via_polkit,
};

use super::shared::DomainSyncHooks;
use crate::domains::{
    DomainCoordinator, build_section_card, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button, safe_icon, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FirewallPortInputError {
    Empty,
    RangeNotSupported,
    OutOfRange,
    InvalidSyntax,
}

impl FirewallPortInputError {
    pub fn localized_message(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Empty, UiLocale::ZhCn) => "请输入端口号（1-65535，例如 8080）。",
            (Self::Empty, UiLocale::EnUs) => "Enter a port number (1-65535, e.g. 8080).",
            (Self::RangeNotSupported, UiLocale::ZhCn) => {
                "当前 Polkit 端口规则仅支持单个端口号（1-65535，例如 8080）。"
            }
            (Self::RangeNotSupported, UiLocale::EnUs) => {
                "Single port number required (1-65535, e.g. 8080); port ranges are not supported by this backend."
            }
            (Self::OutOfRange, UiLocale::ZhCn) => "端口号必须位于 1 到 65535 之间。",
            (Self::OutOfRange, UiLocale::EnUs) => "Port number must be between 1 and 65535.",
            (Self::InvalidSyntax, UiLocale::ZhCn) => "端口号格式无效，请输入 1-65535 的纯数字。",
            (Self::InvalidSyntax, UiLocale::EnUs) => {
                "Invalid port syntax; enter digits between 1 and 65535."
            }
        }
    }
}

pub(super) fn parse_firewall_port_input(raw: &str) -> Result<u16, FirewallPortInputError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FirewallPortInputError::Empty);
    }
    if trimmed.contains(':') || trimmed.contains('-') {
        return Err(FirewallPortInputError::RangeNotSupported);
    }
    let val = trimmed
        .parse::<u32>()
        .map_err(|_| FirewallPortInputError::InvalidSyntax)?;
    if !(1..=65535).contains(&val) {
        return Err(FirewallPortInputError::OutOfRange);
    }
    Ok(val as u16)
}

pub(super) fn sort_listening_ports(ports: &mut [ListeningPortInfo]) {
    ports.sort_by(|a, b| {
        b.is_public_bind
            .cmp(&a.is_public_bind)
            .then_with(|| a.port.cmp(&b.port))
            .then_with(|| a.proto.cmp(&b.proto))
            .then_with(|| a.local_addr.cmp(&b.local_addr))
    });
}

pub(super) fn format_listening_endpoint(info: &ListeningPortInfo) -> String {
    format!("{}:{}", info.local_addr, info.port)
}

pub(super) fn format_process_owner(info: &ListeningPortInfo, loc: UiLocale) -> (String, bool) {
    let pname = info.process_name.trim();
    match (pname.is_empty(), info.pid) {
        (true, None) => (
            tr(loc, "系统内核或特权套接字", "System or privileged socket").to_string(),
            false,
        ),
        (true, Some(pid)) => (format!("PID {pid}"), true),
        (false, Some(pid)) => (format!("{pname} · PID {pid}"), true),
        (false, None) => (pname.to_string(), true),
    }
}

pub(super) fn format_ports_exposure_badges(
    public_cnt: usize,
    loopback_cnt: usize,
    loc: UiLocale,
) -> (String, String) {
    let pub_txt = match loc {
        UiLocale::ZhCn => format!("公网暴露 {public_cnt}"),
        UiLocale::EnUs => format!("{public_cnt} Public"),
    };
    let loop_txt = match loc {
        UiLocale::ZhCn => format!("仅本机 {loopback_cnt}"),
        UiLocale::EnUs => format!("{loopback_cnt} Loopback"),
    };
    (pub_txt, loop_txt)
}

pub(super) fn firewall_backend_badge_text(
    backend: FirewallBackendKind,
    loc: UiLocale,
) -> &'static str {
    match backend {
        FirewallBackendKind::Ufw => "UFW",
        FirewallBackendKind::Firewalld => "firewalld",
        FirewallBackendKind::None => tr(loc, "未安装防火墙", "No Firewall"),
    }
}

pub(super) fn build_security_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (sec_card, sec_actions, sec_body) = build_section_card(
        tr(loc, "系统安全与隐私保护", "System Security & Privacy"),
        Some(tr(
            loc,
            "核验并一键启停主机防火墙，检查 Polkit 权限认证、加密密钥环与屏幕共享敏感图层自动隐身机制。",
            "Inspect and toggle host firewall via Polkit, and verify secret keyring and screencast privacy block-out.",
        )),
    );

    let sec_refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    sec_refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新核验防火墙、密钥环与隐私防护状态",
        "Re-check firewall, keyring, and privacy status",
    )));
    sec_actions.append(&sec_refresh_btn);

    let polkit_ok = initial.daemon_online || initial.daemon_pid.is_some();
    let screencast_ok = initial.niri_version.is_some()
        && runtime.niri_root_config.parent().is_some_and(|dir| {
            dir.join("theme/theme.kdl").is_file() || dir.join("conf/layer-rules.kdl").is_file()
        });
    let fw_backend = detect_installed_host_firewall();
    let remote_sec_rc = Rc::new(RefCell::new(initial.remote_security.clone()));

    let refresh_sec_rows: Rc<dyn Fn()> = {
        let sb = sec_body;
        let rs_ref = Rc::clone(&remote_sec_rc);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        Rc::new(move || {
            let rs = rs_ref.borrow().clone();
            populate_security_rows(
                &sb,
                &rs,
                fw_backend,
                polkit_ok,
                screencast_ok,
                &rt_c,
                &coord_c,
                &rs_ref,
                &hooks_c,
                loc,
            );
        })
    };

    refresh_sec_rows();
    {
        let rt = runtime.clone();
        let rs_ref = Rc::clone(&remote_sec_rc);
        let reb = Rc::clone(&refresh_sec_rows);
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        sec_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let rs_done = Rc::clone(&rs_ref);
            let reb_done = Rc::clone(&reb);
            let coord_done = coord_c.clone();
            let hooks_done = hooks_c.clone();
            coord_c.spawn_scoped(&rt, probe_remote_and_security(), move |rs| {
                btn_done.set_sensitive(true);
                *rs_done.borrow_mut() = rs;
                reb_done();
                hooks_done.trigger_ports_rules();
                coord_done.toast(tr(
                    loc,
                    "已刷新系统安全与隐私防护状态。",
                    "Refreshed system security and privacy checks.",
                ));
            });
        });
    }

    sec_card
}

#[allow(clippy::too_many_arguments)]
fn populate_security_rows(
    sec_body: &gtk4::Box,
    rs: &RemoteSecurityReport,
    fw_backend: Option<HostFirewallBackend>,
    polkit_ok: bool,
    screencast_ok: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    rs_ref: &Rc<RefCell<RemoteSecurityReport>>,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    clear_box_children(sec_body);
    let fw_ok =
        (rs.ufw_service_active && rs.ufw_conf_enabled == Some(true)) || rs.firewalld_active;

    let fw_desc = if fw_ok {
        tr(loc, "入站流量过滤保护已启用。", "Inbound packet filtering is active.")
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

    let sec_rows = [
        (
            "security-high-symbolic",
            tr(loc, "主机网络防火墙 (UFW / firewalld)", "Host Firewall (UFW / firewalld)"),
            fw_desc,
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
            },
            polkit_ok,
        ),
        (
            "channel-secure-symbolic",
            tr(loc, "会话加密密钥环服务", "Session Secret Keyring"),
            if rs.keyring_active {
                tr(loc, "D-Bus 机密存储服务已在线。", "Secret Service keyring is active on session D-Bus.")
            } else {
                tr(loc, "密钥环待登录会话按需唤醒。", "Secret keyring activates on demand.")
            },
            rs.keyring_active,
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
            },
            screencast_ok,
        ),
    ];

    for (idx, (icon_name, title_txt, desc_txt, ok)) in sec_rows.into_iter().enumerate() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        let icon = safe_icon(Some(icon_name), "emblem-system-symbolic");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nyx-nav-title");
        t.set_halign(gtk4::Align::Start);
        let d = gtk4::Label::new(Some(desc_txt));
        d.add_css_class("nyx-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_wrap(true);
        d.set_xalign(0.0);
        col.append(&t);
        col.append(&d);

        let badge = gtk4::Label::new(Some(if ok {
            tr(loc, "已保护", "Protected")
        } else {
            tr(loc, "建议开启", "Recommended")
        }));
        badge.add_css_class("nyx-badge");
        if ok {
            badge.add_css_class("nyx-badge-ok");
        } else {
            badge.add_css_class("nyx-badge-warn");
        }

        row.append(&icon);
        row.append(&col);
        row.append(&badge);

        if idx == 0 && fw_backend.is_some() {
            let want_enable = !fw_ok;
            let fw_btn = make_pill_button(
                if want_enable {
                    tr(loc, "启用防火墙", "Enable Firewall")
                } else {
                    tr(loc, "停用防火墙", "Disable Firewall")
                },
                false,
            );
            if rt.read_only_mode {
                fw_btn.set_sensitive(false);
                fw_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                fw_btn.set_tooltip_text(Some(if want_enable {
                    tr(
                        loc,
                        "通过 Polkit 授权启用系统网络防火墙",
                        "Enable host firewall protection via Polkit",
                    )
                } else {
                    tr(
                        loc,
                        "通过 Polkit 授权停用系统网络防火墙",
                        "Disable host firewall protection via Polkit",
                    )
                }));
            }

            let sb_c = sec_body.clone();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let rs_c = Rc::clone(rs_ref);
            let hooks_c = hooks.clone();
            fw_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let heading = if want_enable {
                    tr(loc, "启用主机网络防火墙？", "Enable Host Firewall?")
                } else {
                    tr(loc, "停用主机网络防火墙？", "Disable Host Firewall?")
                };
                let body = if want_enable {
                    tr(
                        loc,
                        "将通过 Polkit 弹窗请求管理员权限，启用本机入站网络防火墙保护。",
                        "Requests Polkit authorization to enable host inbound packet filtering.",
                    )
                } else {
                    tr(
                        loc,
                        "将通过 Polkit 弹窗请求管理员权限，停用本机网络防火墙保护。",
                        "Requests Polkit authorization to disable host firewall protection.",
                    )
                };
                let accept = if want_enable {
                    tr(loc, "授权启用", "Enable Firewall")
                } else {
                    tr(loc, "授权停用", "Disable Firewall")
                };

                let btn_run = btn.clone();
                let sb_run = sb_c.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let rs_run = Rc::clone(&rs_c);
                let hooks_run = hooks_c.clone();

                confirm_destructive(Some(btn), heading, body, accept, move || {
                    btn_run.set_sensitive(false);
                    let btn_done = btn_run.clone();
                    let sb_done = sb_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let rs_done = Rc::clone(&rs_run);
                    let hooks_done = hooks_run.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = tokio::task::spawn_blocking(move || {
                                toggle_host_firewall_via_polkit(want_enable)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?;
                            res?;
                            Ok::<RemoteSecurityReport, SystemOpsError>(
                                probe_remote_and_security().await,
                            )
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(new_rs) => {
                                    *rs_done.borrow_mut() = new_rs.clone();
                                    populate_security_rows(
                                        &sb_done,
                                        &new_rs,
                                        fw_backend,
                                        polkit_ok,
                                        screencast_ok,
                                        &rt_done,
                                        &coord_done,
                                        &rs_done,
                                        &hooks_done,
                                        loc,
                                    );
                                    hooks_done.trigger_ports_rules();
                                    coord_done.toast(if want_enable {
                                        tr(
                                            loc,
                                            "已启用主机网络防火墙。",
                                            "Host firewall enabled.",
                                        )
                                    } else {
                                        tr(
                                            loc,
                                            "已停用主机网络防火墙。",
                                            "Host firewall disabled.",
                                        )
                                    });
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    coord_done.toast(tr(
                                        loc,
                                        "已取消 Polkit 授权，防火墙状态未变更。",
                                        "Polkit authentication cancelled; firewall unchanged.",
                                    ));
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("防火墙切换失败：{err}"),
                                        UiLocale::EnUs => format!("Firewall toggle failed: {err}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                });
            });
            row.append(&fw_btn);
        }

        sec_body.append(&row);
    }
}

pub(super) fn build_ports_rules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (ports_card, ports_actions, ports_body) = build_section_card(
        tr(loc, "监听端口与防火墙规则", "Listening Ports & Firewall Rules"),
        Some(tr(
            loc,
            "实时检视当前开放的 TCP/UDP 监听套接字与所属进程，并可视化添加或删除主机防火墙端口规则。",
            "Inspect live TCP/UDP listening sockets and owning processes, and manage UFW or firewalld port rules visually.",
        )),
    );

    let pub_badge = gtk4::Label::new(Some(tr(loc, "公网暴露 0", "0 Public")));
    pub_badge.add_css_class("nyx-badge");
    pub_badge.add_css_class("nyx-tabular");

    let loop_badge = gtk4::Label::new(Some(tr(loc, "仅本机 0", "0 Loopback")));
    loop_badge.add_css_class("nyx-badge");
    loop_badge.add_css_class("nyx-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新探测本机 TCP/UDP 监听端口与防火墙端口规则",
        "Re-probe active TCP/UDP listening sockets and firewall rules",
    )));

    ports_actions.append(&pub_badge);
    ports_actions.append(&loop_badge);
    ports_actions.append(&refresh_btn);

    // ========================================================================
    // Section A: Live Listening Ports & Owning Processes
    // ========================================================================
    let ports_hdr = gtk4::Label::new(Some(tr(
        loc,
        "实时监听端口与所属进程",
        "Live Listening Sockets & Processes",
    )));
    ports_hdr.add_css_class("nyx-nav-title");
    ports_hdr.set_halign(gtk4::Align::Start);
    ports_body.append(&ports_hdr);

    let ports_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nyx-subcard");
        let probe_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在探测监听中的 TCP/UDP 端口…",
            "Probing active TCP/UDP listening ports...",
        )));
        probe_lbl.add_css_class("nyx-caption");
        probe_lbl.set_halign(gtk4::Align::Start);
        probe_row.append(&probe_lbl);
        ports_list_box.append(&probe_row);
    }

    let ports_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(130)
        .max_content_height(260)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&ports_list_box)
        .build();
    ports_body.append(&ports_scroller);

    // ========================================================================
    // Section B: Visual Firewall Port Rules Manager
    // ========================================================================
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.set_margin_top(2);
    sep.set_margin_bottom(2);
    ports_body.append(&sep);

    let fw_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let fw_hdr_title = gtk4::Label::new(Some(tr(
        loc,
        "防火墙端口规则管理",
        "Firewall Port Rules Manager",
    )));
    fw_hdr_title.add_css_class("nyx-nav-title");
    fw_hdr_title.set_halign(gtk4::Align::Start);
    fw_hdr_title.set_hexpand(true);

    let fw_backend_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    fw_backend_badge.add_css_class("nyx-badge");
    fw_backend_badge.add_css_class("nyx-badge-accent");

    let fw_state_badge = gtk4::Label::new(Some(tr(loc, "未知", "Unknown")));
    fw_state_badge.add_css_class("nyx-badge");

    fw_hdr_row.append(&fw_hdr_title);
    fw_hdr_row.append(&fw_backend_badge);
    fw_hdr_row.append(&fw_state_badge);
    ports_body.append(&fw_hdr_row);

    // Inline rule builder row
    let builder_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    builder_row.add_css_class("nyx-subcard");

    let port_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "端口（如 8080）", "Port (e.g. 8080)"))
        .width_chars(14)
        .hexpand(true)
        .build();
    port_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "目标端口号",
        "Target port number",
    ))]);

    let proto_dd = gtk4::DropDown::from_strings(&["TCP", "UDP"]);
    proto_dd.set_selected(0);
    proto_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "网络协议",
        "Protocol",
    ))]);
    set_pointer(&proto_dd);

    let action_choices = [tr(loc, "允许", "Allow"), tr(loc, "拒绝", "Deny")];
    let action_dd = gtk4::DropDown::from_strings(&action_choices);
    action_dd.set_selected(0);
    action_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "规则动作",
        "Rule action",
    ))]);
    set_pointer(&action_dd);

    let add_rule_btn = gtk4::Button::with_label(tr(loc, "添加规则", "Add Rule"));
    add_rule_btn.add_css_class("nyx-action-primary");
    set_pointer(&add_rule_btn);

    if runtime.read_only_mode {
        let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
        port_entry.set_sensitive(false);
        proto_dd.set_sensitive(false);
        action_dd.set_sensitive(false);
        add_rule_btn.set_sensitive(false);
        port_entry.set_tooltip_text(Some(ro_tip));
        proto_dd.set_tooltip_text(Some(ro_tip));
        action_dd.set_tooltip_text(Some(ro_tip));
        add_rule_btn.set_tooltip_text(Some(ro_tip));
    }

    builder_row.append(&port_entry);
    builder_row.append(&proto_dd);
    builder_row.append(&action_dd);
    builder_row.append(&add_rule_btn);
    ports_body.append(&builder_row);

    let rules_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    {
        let loading_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        loading_row.add_css_class("nyx-subcard");
        let loading_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取防火墙端口规则…",
            "Reading firewall port rules...",
        )));
        loading_lbl.add_css_class("nyx-caption");
        loading_lbl.set_halign(gtk4::Align::Start);
        loading_row.append(&loading_lbl);
        rules_list_box.append(&loading_row);
    }
    ports_body.append(&rules_list_box);

    let current_backend: Rc<RefCell<FirewallBackendKind>> =
        Rc::new(RefCell::new(FirewallBackendKind::None));

    let render_ports: Rc<dyn Fn(Vec<ListeningPortInfo>)> = {
        let list_w = ports_list_box;
        let pub_b = pub_badge;
        let loop_b = loop_badge;
        Rc::new(move |mut ports| {
            sort_listening_ports(&mut ports);
            clear_box_children(&list_w);

            let public_cnt = ports.iter().filter(|p| p.is_public_bind).count();
            let loopback_cnt = ports.len().saturating_sub(public_cnt);
            let (pub_txt, loop_txt) = format_ports_exposure_badges(public_cnt, loopback_cnt, loc);

            pub_b.set_text(&pub_txt);
            pub_b.remove_css_class("nyx-badge-warn");
            pub_b.remove_css_class("nyx-badge-ok");
            pub_b.add_css_class(if public_cnt > 0 {
                "nyx-badge-warn"
            } else {
                "nyx-badge-ok"
            });

            loop_b.set_text(&loop_txt);
            loop_b.add_css_class("nyx-badge-ok");

            if ports.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty_row.add_css_class("nyx-subcard");
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到正在监听的 TCP/UDP 端口。",
                    "No active TCP/UDP listening sockets detected.",
                )));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_row.append(&empty_lbl);
                list_w.append(&empty_row);
                return;
            }

            for info in ports {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");

                let proto_upper = if info.proto.eq_ignore_ascii_case("tcp") {
                    "TCP"
                } else {
                    "UDP"
                };
                let proto_badge = gtk4::Label::new(Some(proto_upper));
                proto_badge.add_css_class("nyx-badge");
                if proto_upper == "TCP" {
                    proto_badge.add_css_class("nyx-badge-accent");
                }
                row.append(&proto_badge);

                let ep_txt = format_listening_endpoint(&info);
                let ep_lbl = gtk4::Label::new(Some(&ep_txt));
                ep_lbl.add_css_class("nyx-nav-title");
                ep_lbl.add_css_class("nyx-tabular");
                ep_lbl.add_css_class("nyx-user-content");
                ep_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&ep_lbl, 28);
                row.append(&ep_lbl);

                let exp_badge = gtk4::Label::new(Some(if info.is_public_bind {
                    tr(loc, "公网监听", "Public")
                } else {
                    tr(loc, "仅本机", "Loopback")
                }));
                exp_badge.add_css_class("nyx-badge");
                exp_badge.add_css_class(if info.is_public_bind {
                    "nyx-badge-warn"
                } else {
                    "nyx-badge-ok"
                });
                row.append(&exp_badge);

                let (owner_txt, owner_is_user_content) = format_process_owner(&info, loc);
                let owner_lbl = gtk4::Label::new(Some(&owner_txt));
                owner_lbl.add_css_class("nyx-caption");
                owner_lbl.add_css_class("nyx-tabular");
                if owner_is_user_content {
                    owner_lbl.add_css_class("nyx-user-content");
                }
                owner_lbl.set_halign(gtk4::Align::End);
                owner_lbl.set_hexpand(true);
                configure_ellipsize(&owner_lbl, 30);
                row.append(&owner_lbl);

                list_w.append(&row);
            }
        })
    };

    type RulesRenderSlot = Rc<RefCell<Option<Rc<dyn Fn(FirewallRulesSnapshot)>>>>;
    let render_rules_slot: RulesRenderSlot = Rc::new(RefCell::new(None));

    let refresh_all_fn: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let btn_w = refresh_btn.clone();
        let rp = Rc::clone(&render_ports);
        let rr_slot = Rc::clone(&render_rules_slot);

        Rc::new(move |show_toast: bool| {
            btn_w.set_sensitive(false);
            let btn_done = btn_w.clone();
            let rp_done = Rc::clone(&rp);
            let rr_done = Rc::clone(&rr_slot);
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move { tokio::join!(probe_listening_ports(), probe_firewall_rules()) },
                move |(ports, rules_snap)| {
                    btn_done.set_sensitive(true);
                    rp_done(ports);
                    if let Some(ref rr) = *rr_done.borrow() {
                        rr(rules_snap);
                    }
                    if show_toast {
                        coord_done.toast(tr(
                            loc,
                            "已刷新监听端口与防火墙规则列表。",
                            "Refreshed listening ports and firewall rules.",
                        ));
                    }
                },
            );
        })
    };

    {
        let rules_w = rules_list_box;
        let bk_badge = fw_backend_badge;
        let st_badge = fw_state_badge;
        let bk_slot = Rc::clone(&current_backend);
        let p_entry = port_entry.clone();
        let pr_dd = proto_dd.clone();
        let ac_dd = action_dd.clone();
        let add_b = add_rule_btn.clone();
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let ref_all = Rc::clone(&refresh_all_fn);

        *render_rules_slot.borrow_mut() = Some(Rc::new(move |snap: FirewallRulesSnapshot| {
            *bk_slot.borrow_mut() = snap.backend;
            bk_badge.set_text(firewall_backend_badge_text(snap.backend, loc));

            st_badge.remove_css_class("nyx-badge-ok");
            st_badge.remove_css_class("nyx-badge-warn");
            if snap.backend == FirewallBackendKind::None {
                st_badge.set_text(tr(loc, "不可用", "Unavailable"));
            } else if snap.active {
                st_badge.set_text(tr(loc, "已启用", "Active"));
                st_badge.add_css_class("nyx-badge-ok");
            } else {
                st_badge.set_text(tr(loc, "未启用", "Inactive"));
                st_badge.add_css_class("nyx-badge-warn");
            }

            let controls_ok = !rt_c.read_only_mode && snap.backend != FirewallBackendKind::None;
            p_entry.set_sensitive(controls_ok);
            pr_dd.set_sensitive(controls_ok);
            ac_dd.set_sensitive(controls_ok);
            add_b.set_sensitive(controls_ok);

            clear_box_children(&rules_w);

            if snap.backend == FirewallBackendKind::None {
                let none_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                none_row.add_css_class("nyx-subcard");
                let none_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到 UFW 或 firewalld 防火墙组件；可在精选软件商店安装 ufw 后管理端口规则。",
                    "Neither UFW nor firewalld is installed; install ufw from the App Store to manage port rules.",
                )));
                none_lbl.add_css_class("nyx-caption");
                none_lbl.set_halign(gtk4::Align::Start);
                none_lbl.set_wrap(true);
                none_lbl.set_xalign(0.0);
                none_row.append(&none_lbl);
                rules_w.append(&none_row);
                return;
            }

            if snap.rules.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty_row.add_css_class("nyx-subcard");
                let empty_msg = if snap.backend == FirewallBackendKind::Firewalld && !snap.active {
                    tr(
                        loc,
                        "firewalld 服务当前未运行；启用防火墙后可在此读取并管理放行端口。",
                        "firewalld is currently inactive; enable the host firewall above to inspect and manage open ports.",
                    )
                } else {
                    tr(
                        loc,
                        "当前暂未配置自定义端口规则。",
                        "No custom port rules configured.",
                    )
                };
                let empty_lbl = gtk4::Label::new(Some(empty_msg));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                empty_lbl.set_xalign(0.0);
                empty_row.append(&empty_lbl);
                rules_w.append(&empty_row);
                return;
            }

            for rule in snap.rules {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");

                if let Some(num) = rule.rule_num {
                    let num_txt = format!("#{num}");
                    let num_badge = gtk4::Label::new(Some(&num_txt));
                    num_badge.add_css_class("nyx-badge");
                    num_badge.add_css_class("nyx-tabular");
                    num_badge.add_css_class("nyx-user-content");
                    row.append(&num_badge);
                }

                let target_lbl = gtk4::Label::new(Some(&rule.target));
                target_lbl.add_css_class("nyx-nav-title");
                target_lbl.add_css_class("nyx-tabular");
                target_lbl.add_css_class("nyx-user-content");
                target_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&target_lbl, 28);
                row.append(&target_lbl);

                let act_badge = gtk4::Label::new(Some(&rule.action));
                act_badge.add_css_class("nyx-badge");
                act_badge.add_css_class("nyx-user-content");
                let act_upper = rule.action.to_ascii_uppercase();
                if act_upper.contains("ALLOW") {
                    act_badge.add_css_class("nyx-badge-ok");
                } else if act_upper.contains("DENY") || act_upper.contains("REJECT") {
                    act_badge.add_css_class("nyx-badge-err");
                } else if act_upper.contains("LIMIT") {
                    act_badge.add_css_class("nyx-badge-warn");
                }
                row.append(&act_badge);

                let from_lbl = gtk4::Label::new(Some(&rule.from));
                from_lbl.add_css_class("nyx-caption");
                from_lbl.add_css_class("nyx-user-content");
                from_lbl.set_halign(gtk4::Align::Start);
                from_lbl.set_hexpand(true);
                configure_ellipsize(&from_lbl, 26);
                row.append(&from_lbl);

                if let Some(rule_num) = rule.rule_num {
                    let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                    del_btn.add_css_class("nyx-action-danger");
                    set_pointer(&del_btn);
                    if rt_c.read_only_mode {
                        del_btn.set_sensitive(false);
                        del_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    } else {
                        let target_owned = rule.target.clone();
                        let rt_d = rt_c.clone();
                        let coord_d = coord_c.clone();
                        let ref_d = Rc::clone(&ref_all);
                        del_btn.connect_clicked(move |btn| {
                            if rt_d.read_only_mode {
                                return;
                            }
                            let heading = match loc {
                                UiLocale::ZhCn => {
                                    format!("删除 UFW 规则 #{rule_num} ({target_owned})？")
                                }
                                UiLocale::EnUs => {
                                    format!("Delete UFW rule #{rule_num} ({target_owned})?")
                                }
                            };
                            let body = tr(
                                loc,
                                "将通过 Polkit 请求管理员权限删除该条防火墙端口规则，并立即生效。",
                                "Requests Polkit authorization to delete this UFW port rule immediately.",
                            );
                            let btn_run = btn.clone();
                            let rt_run = rt_d.clone();
                            let coord_run = coord_d.clone();
                            let ref_run = Rc::clone(&ref_d);
                            confirm_destructive(
                                Some(btn),
                                &heading,
                                body,
                                tr(loc, "授权删除", "Delete Rule"),
                                move || {
                                    btn_run.set_sensitive(false);
                                    let btn_done = btn_run.clone();
                                    let coord_done = coord_run.clone();
                                    let ref_done = Rc::clone(&ref_run);
                                    coord_run.spawn_scoped(
                                        &rt_run,
                                        async move { delete_ufw_rule_via_polkit(rule_num).await },
                                        move |res| {
                                            btn_done.set_sensitive(true);
                                            match res {
                                                Ok(()) => {
                                                    let msg = match loc {
                                                        UiLocale::ZhCn => {
                                                            format!("已删除防火墙规则 #{rule_num}")
                                                        }
                                                        UiLocale::EnUs => {
                                                            format!("Deleted UFW rule #{rule_num}")
                                                        }
                                                    };
                                                    coord_done.toast(&msg);
                                                    ref_done(false);
                                                }
                                                Err(SystemOpsError::PermissionDenied(_)) => {
                                                    coord_done.toast(tr(
                                                        loc,
                                                        "已取消 Polkit 授权，规则未变更。",
                                                        "Polkit authentication cancelled; rules unchanged.",
                                                    ));
                                                }
                                                Err(err) => {
                                                    let msg = match loc {
                                                        UiLocale::ZhCn => {
                                                            format!("删除规则失败：{err}")
                                                        }
                                                        UiLocale::EnUs => {
                                                            format!("Failed deleting rule: {err}")
                                                        }
                                                    };
                                                    coord_done.toast(&msg);
                                                }
                                            }
                                        },
                                    );
                                },
                            );
                        });
                    }
                    row.append(&del_btn);
                }

                rules_w.append(&row);
            }
        }));
    }

    // Register cross-card refresh hook (triggered when Card 1 toggles host firewall)
    {
        let ref_all = Rc::clone(&refresh_all_fn);
        *hooks.refresh_ports_rules.borrow_mut() = Some(Rc::new(move || ref_all(false)));
    }

    // Wire Refresh button
    {
        let ref_all = Rc::clone(&refresh_all_fn);
        refresh_btn.connect_clicked(move |_| ref_all(true));
    }

    // Wire Add Rule button
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let p_entry = port_entry;
        let pr_dd = proto_dd;
        let ac_dd = action_dd;
        let bk_slot = current_backend;
        let ref_all = Rc::clone(&refresh_all_fn);

        add_rule_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            if *bk_slot.borrow() == FirewallBackendKind::None {
                coord_c.toast(tr(
                    loc,
                    "未检测到可用的 UFW 或 firewalld 防火墙后端。",
                    "No supported UFW or firewalld backend detected.",
                ));
                return;
            }
            let port = match parse_firewall_port_input(&p_entry.text()) {
                Ok(p) => p,
                Err(err) => {
                    coord_c.toast(err.localized_message(loc));
                    return;
                }
            };
            let proto = if pr_dd.selected() == 0 { "tcp" } else { "udp" };
            let allow = ac_dd.selected() == 0;

            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let entry_done = p_entry.clone();
            let coord_done = coord_c.clone();
            let ref_done = Rc::clone(&ref_all);
            let proto_upper = proto.to_ascii_uppercase();

            coord_c.spawn_scoped(
                &rt_c,
                async move { apply_firewall_port_rule_via_polkit(port, proto, allow).await },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            entry_done.set_text("");
                            let msg = match (allow, loc) {
                                (true, UiLocale::ZhCn) => {
                                    format!("已添加放行规则：{port}/{proto_upper}")
                                }
                                (false, UiLocale::ZhCn) => {
                                    format!("已应用拒绝/移除规则：{port}/{proto_upper}")
                                }
                                (true, UiLocale::EnUs) => {
                                    format!("Applied allow rule: {port}/{proto_upper}")
                                }
                                (false, UiLocale::EnUs) => {
                                    format!("Applied deny/remove rule: {port}/{proto_upper}")
                                }
                            };
                            coord_done.toast(&msg);
                            ref_done(false);
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            coord_done.toast(tr(
                                loc,
                                "已取消 Polkit 授权，防火墙规则未变更。",
                                "Polkit authentication cancelled; firewall rules unchanged.",
                            ));
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("添加端口规则失败：{err}"),
                                UiLocale::EnUs => format!("Failed applying port rule: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Initial read-only hydration without blocking UI startup
    refresh_all_fn(false);

    ports_card
}
