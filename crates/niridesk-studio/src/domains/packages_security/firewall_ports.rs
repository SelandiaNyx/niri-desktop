//! Sub-tab 4 (`"firewall"`) — Host Firewall Toggle & Security Shield (`"pkg-security"`), plus
//! Live Listening Ports & Visual Firewall Port Rules Manager (`"pkg-ports-rules"`).
//!
//! - **Owns**:
//!   - `"pkg-security"`: Async `UFW` / `firewalld` detection & Polkit toggle, Polkit agent check,
//!     secret keyring check, and Niri screencast privacy shield check.
//!   - `"pkg-ports-rules"`: Live `ss -H -tulpn` listening sockets (`probe_listening_ports`) sorted
//!     by public vs loopback exposure with owning process/PID, and visual firewall port rule builder
//!     + active rules list (`probe_firewall_rules`, `apply_firewall_port_rule_via_polkit`,
//!       `delete_ufw_rule_via_polkit`, `delete_firewalld_port_rule_via_polkit`).
//! - **Does NOT own**: App store (`app_store.rs`), Arch repos (`repo_upgrade.rs`), or container
//!   engines (`containers.rs`).
//! - **Degradation**: Read-only probes never trigger `pkexec` or block the GTK main thread;
//!   gracefully degrades when `ss`, `ufw`, or `firewalld` are absent or inactive on any `x86_64`
//!   Arch derivative.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    FirewallBackendKind, FirewallPortRule, FirewallRulesSnapshot, HostFirewallBackend,
    KeyringAuditReport, KeyringUnlockState, ListeningPortInfo, RemoteSecurityReport,
    SystemOpsError, apply_firewall_port_rule_via_polkit, build_delete_firewalld_port_rule_args,
    configure_greetd_keyring_pam_via_polkit, delete_firewalld_port_rule_via_polkit,
    delete_ufw_rule_via_polkit, detect_installed_host_firewall,
    install_official_packages_via_polkit, probe_firewall_rules, probe_listening_ports,
    probe_remote_and_security, toggle_host_firewall_via_polkit,
};

use super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, sync_after_package_mutation,
    toast_polkit_package_error,
};
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, confirm_destructive,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FirewallRuleDeleteKind {
    Ufw(u32),
    Firewalld(String),
    FirewalldUnsupported,
    None,
}

pub(super) fn classify_firewall_rule_delete(
    backend: FirewallBackendKind,
    rule: &FirewallPortRule,
) -> FirewallRuleDeleteKind {
    match (backend, rule.rule_num) {
        (FirewallBackendKind::Ufw, Some(num)) => FirewallRuleDeleteKind::Ufw(num),
        (FirewallBackendKind::Firewalld, _) => {
            if build_delete_firewalld_port_rule_args(&rule.target).is_ok() {
                FirewallRuleDeleteKind::Firewalld(rule.target.clone())
            } else {
                FirewallRuleDeleteKind::FirewalldUnsupported
            }
        }
        _ => FirewallRuleDeleteKind::None,
    }
}

pub(super) fn format_keyring_security_summary(
    audit: &KeyringAuditReport,
    loc: UiLocale,
) -> (String, &'static str, bool) {
    let badge = match audit.state {
        KeyringUnlockState::Unlocked => tr(loc, "已解锁", "Unlocked"),
        KeyringUnlockState::Locked => tr(loc, "已锁定", "Locked"),
        KeyringUnlockState::LoginCollectionMissing => tr(loc, "未创建", "Missing"),
        KeyringUnlockState::ServiceInactive => tr(loc, "未运行", "Inactive"),
        KeyringUnlockState::NotInstalled => tr(loc, "未安装", "Not Installed"),
        KeyringUnlockState::Indeterminate => tr(loc, "无法判定", "Indeterminate"),
    };

    let base_desc = match audit.state {
        KeyringUnlockState::Unlocked => tr(
            loc,
            "登录密钥环已解锁，浏览器与桌面应用可直接读取机密存储且无须重复输入密码。",
            "Login keyring is unlocked; browsers and desktop apps can access secrets without password prompts.",
        ),
        KeyringUnlockState::Locked => tr(
            loc,
            "登录密钥环当前处于锁定状态，启动浏览器或同步应用时将弹出密码授权框。",
            "Login keyring is currently locked; launching browsers or sync apps will prompt for a password.",
        ),
        KeyringUnlockState::LoginCollectionMissing => tr(
            loc,
            "机密服务在线，但尚未创建默认登录密钥环集合（首次保存机密时将自动建立）。",
            "Secret Service is active, but no Login Collection exists yet (created on first saved secret).",
        ),
        KeyringUnlockState::ServiceInactive => tr(
            loc,
            "已检测到密钥环组件，但当前 D-Bus 会话总线上的机密服务未运行。",
            "Keyring binaries are installed, but org.freedesktop.secrets currently has no active D-Bus owner.",
        ),
        KeyringUnlockState::NotInstalled => tr(
            loc,
            "未检测到密钥环守护程序与 PAM 模块（最小化系统已安全降级）。",
            "Keyring daemon and PAM module are not installed (gracefully degraded on minimal systems).",
        ),
        KeyringUnlockState::Indeterminate => tr(
            loc,
            "无法访问 D-Bus 会话总线或读取登录密钥环锁定属性，当前状态无法判定。",
            "Unable to query session D-Bus or Login Collection lock state; status is indeterminate.",
        ),
    };

    let pam_note = if audit.pam.pam_module_installed && audit.pam.greetd_pam_present {
        if audit.pam.greetd_autounlock_ready() && audit.pam.passwd_sync_configured {
            if audit.pam.greeter_pam_isolated {
                Some(tr(
                    loc,
                    "greetd 登录 PAM 自动解锁、登录器隔离与账户改密同步均已就绪。",
                    "greetd PAM auto-unlock, greeter isolation, and password sync are all configured.",
                ))
            } else {
                Some(tr(
                    loc,
                    "greetd 登录 PAM 自动解锁与改密同步已就绪（可补充独立登录器 PAM 隔离以消除日志提示）。",
                    "greetd PAM auto-unlock and password sync are active (optional greeter PAM isolation available).",
                ))
            }
        } else if audit.pam.greetd_autounlock_ready() {
            Some(tr(
                loc,
                "greetd 登录 PAM 自动解锁已就绪；建议补充账户改密同步以防日后密码失配。",
                "greetd PAM auto-unlock is ready; consider adding password-change sync in /etc/pam.d/passwd.",
            ))
        } else {
            Some(tr(
                loc,
                "检测到 greetd 登录栈尚未接入 pam_gnome_keyring.so，重启登录后可能需要手动解锁。",
                "greetd PAM stack does not hook pam_gnome_keyring.so yet; logins may require manual unlock.",
            ))
        }
    } else {
        None
    };

    let desc = match pam_note {
        Some(note) => match loc {
            UiLocale::ZhCn => format!("{base_desc} {note}"),
            UiLocale::EnUs => format!("{base_desc} {note}"),
        },
        None => base_desc.to_string(),
    };

    let pam_missing_for_greetd = audit.pam.pam_module_installed
        && audit.pam.greetd_pam_present
        && !audit.pam.greetd_autounlock_ready();
    let ok = audit.state == KeyringUnlockState::Unlocked && !pam_missing_for_greetd;

    (desc, badge, ok)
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

    let polkit_ok = Rc::new(Cell::new(initial.daemon_online || initial.daemon_pid.is_some()));
    let niri_root_cfg = runtime.niri_root_config.clone();
    let screencast_ok = Rc::new(Cell::new(
        initial.niri_version.is_some()
            && niri_root_cfg.parent().is_some_and(|dir| {
                dir.join("theme/theme.kdl").is_file() || dir.join("conf/layer-rules.kdl").is_file()
            }),
    ));
    let fw_backend_rc: Rc<RefCell<Option<HostFirewallBackend>>> = Rc::new(RefCell::new(None));
    let fw_backend_loaded = Rc::new(Cell::new(false));
    let fw_busy = Rc::new(Cell::new(false));
    let remote_sec_rc = Rc::new(RefCell::new(initial.remote_security.clone()));

    let refresh_sec_rows: Rc<dyn Fn()> = {
        let sb = sec_body.downgrade();
        let rs_ref = Rc::clone(&remote_sec_rc);
        let bk_ref = Rc::clone(&fw_backend_rc);
        let bk_loaded = Rc::clone(&fw_backend_loaded);
        let pk_ref = Rc::clone(&polkit_ok);
        let sc_ref = Rc::clone(&screencast_ok);
        let busy_ref = Rc::clone(&fw_busy);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        Rc::new(move || {
            let Some(sb) = sb.upgrade() else {
                return;
            };
            let rs = rs_ref.borrow().clone();
            populate_security_rows(
                &sb,
                &rs,
                *bk_ref.borrow(),
                bk_loaded.get(),
                pk_ref.get(),
                sc_ref.get(),
                &busy_ref,
                &rt_c,
                &coord_c,
                &rs_ref,
                &bk_ref,
                &bk_loaded,
                &pk_ref,
                &sc_ref,
                &hooks_c,
                loc,
            );
        })
    };

    refresh_sec_rows();

    // Detect host firewall asynchronously off the GTK main thread (avoids blocking `systemctl`).
    {
        let bk_done = Rc::clone(&fw_backend_rc);
        let loaded_done = Rc::clone(&fw_backend_loaded);
        let reb_done = Rc::clone(&refresh_sec_rows);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(detect_installed_host_firewall)
                    .await
                    .ok()
                    .flatten()
            },
            move |bk| {
                *bk_done.borrow_mut() = bk;
                loaded_done.set(true);
                reb_done();
            },
        );
    }

    {
        let rt = runtime.clone();
        let rs_ref = Rc::clone(&remote_sec_rc);
        let bk_ref = Rc::clone(&fw_backend_rc);
        let bk_loaded = Rc::clone(&fw_backend_loaded);
        let sc_ref = Rc::clone(&screencast_ok);
        let niri_cfg = niri_root_cfg;
        let has_niri = initial.niri_version.is_some();
        let reb = Rc::clone(&refresh_sec_rows);
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        sec_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.downgrade();
            let rs_done = Rc::clone(&rs_ref);
            let bk_done = Rc::clone(&bk_ref);
            let loaded_done = Rc::clone(&bk_loaded);
            let sc_done = Rc::clone(&sc_ref);
            let reb_done = Rc::clone(&reb);
            let coord_done = coord_c.clone();
            let hooks_done = hooks_c.clone();
            let niri_cfg_bg = niri_cfg.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (rs, bk_res, sc_res) = tokio::join!(
                        probe_remote_and_security(),
                        tokio::task::spawn_blocking(detect_installed_host_firewall),
                        tokio::task::spawn_blocking(move || {
                            has_niri
                                && niri_cfg_bg.parent().is_some_and(|dir| {
                                    dir.join("theme/theme.kdl").is_file()
                                        || dir.join("conf/layer-rules.kdl").is_file()
                                })
                        }),
                    );
                    (rs, bk_res.ok().flatten(), sc_res.ok())
                },
                move |(rs, bk, sc_opt)| {
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    *rs_done.borrow_mut() = rs;
                    *bk_done.borrow_mut() = bk;
                    loaded_done.set(true);
                    if let Some(sc) = sc_opt {
                        sc_done.set(sc);
                    }
                    reb_done();
                    hooks_done.trigger_ports_rules();
                    coord_done.toast(tr(
                        loc,
                        "已刷新系统安全与隐私防护状态。",
                        "Refreshed system security and privacy checks.",
                    ));
                },
            );
        });
    }

    sec_card
}

#[allow(clippy::too_many_arguments)]
fn populate_security_rows(
    sec_body: &gtk4::Box,
    rs: &RemoteSecurityReport,
    fw_backend: Option<HostFirewallBackend>,
    fw_backend_loaded: bool,
    polkit_ok: bool,
    screencast_ok: bool,
    fw_busy: &Rc<Cell<bool>>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    rs_ref: &Rc<RefCell<RemoteSecurityReport>>,
    bk_ref: &Rc<RefCell<Option<HostFirewallBackend>>>,
    bk_loaded_ref: &Rc<Cell<bool>>,
    pk_ref: &Rc<Cell<bool>>,
    sc_ref: &Rc<Cell<bool>>,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    clear_box_children(sec_body);
    let fw_ok =
        (rs.ufw_service_active && rs.ufw_conf_enabled == Some(true)) || rs.firewalld_active;

    let fw_desc = if fw_ok {
        tr(loc, "入站流量过滤保护已启用。", "Inbound packet filtering is active.")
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

    let (keyring_desc, keyring_badge, keyring_ok) =
        format_keyring_security_summary(&rs.keyring_audit, loc);

    let sec_rows: [(&str, &str, String, &'static str, bool); 4] = [
        (
            "security-high-symbolic",
            tr(loc, "主机网络防火墙 (UFW / firewalld)", "Host Firewall (UFW / firewalld)"),
            fw_desc.to_string(),
            if fw_ok {
                tr(loc, "已保护", "Protected")
            } else {
                tr(loc, "建议开启", "Recommended")
            },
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
            } else if fw_busy.get() {
                fw_btn.set_sensitive(false);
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

            let sb_c = sec_body.downgrade();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let rs_c = Rc::clone(rs_ref);
            let bk_c = Rc::clone(bk_ref);
            let bk_loaded_c = Rc::clone(bk_loaded_ref);
            let pk_c = Rc::clone(pk_ref);
            let sc_c = Rc::clone(sc_ref);
            let busy_c = Rc::clone(fw_busy);
            let hooks_c = hooks.clone();
            fw_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode || busy_c.get() {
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

                let btn_run = btn.downgrade();
                let sb_run = sb_c.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let rs_run = Rc::clone(&rs_c);
                let bk_run = Rc::clone(&bk_c);
                let bk_loaded_run = Rc::clone(&bk_loaded_c);
                let pk_run = Rc::clone(&pk_c);
                let sc_run = Rc::clone(&sc_c);
                let busy_run = Rc::clone(&busy_c);
                let hooks_run = hooks_c.clone();

                let go = move || {
                    if busy_run.replace(true) {
                        return;
                    }
                    if let Some(b) = btn_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    let btn_done = btn_run.clone();
                    let sb_done = sb_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let rs_done = Rc::clone(&rs_run);
                    let bk_done = Rc::clone(&bk_run);
                    let bk_loaded_done = Rc::clone(&bk_loaded_run);
                    let pk_done = Rc::clone(&pk_run);
                    let sc_done = Rc::clone(&sc_run);
                    let busy_done = Rc::clone(&busy_run);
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
                            let (new_rs, bk_res) = tokio::join!(
                                probe_remote_and_security(),
                                tokio::task::spawn_blocking(detect_installed_host_firewall),
                            );
                            Ok::<
                                (RemoteSecurityReport, Option<HostFirewallBackend>),
                                SystemOpsError,
                            >((new_rs, bk_res.ok().flatten()))
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            match res {
                                Ok((new_rs, new_bk)) => {
                                    *rs_done.borrow_mut() = new_rs.clone();
                                    *bk_done.borrow_mut() = new_bk;
                                    bk_loaded_done.set(true);
                                    if let Some(sb_w) = sb_done.upgrade() {
                                        populate_security_rows(
                                            &sb_w,
                                            &new_rs,
                                            new_bk,
                                            true,
                                            pk_done.get(),
                                            sc_done.get(),
                                            &busy_done,
                                            &rt_done,
                                            &coord_done,
                                            &rs_done,
                                            &bk_done,
                                            &bk_loaded_done,
                                            &pk_done,
                                            &sc_done,
                                            &hooks_done,
                                            loc,
                                        );
                                    }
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
                };

                if want_enable {
                    confirm_suggested_action(Some(btn), heading, body, accept, go);
                } else {
                    confirm_destructive(Some(btn), heading, body, accept, go);
                }
            });
            row.append(&fw_btn);
        }

        // Independent Keyring PAM auto-unlock remediation (strictly decoupled from Polkit check).
        if idx == 2 && rs.keyring_audit.pam.can_apply_pam_remediation() {
            let kr_btn = make_pill_button(
                tr(loc, "配置自动解锁", "Configure Auto-Unlock"),
                false,
            );
            if rt.read_only_mode {
                kr_btn.set_sensitive(false);
                kr_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else if fw_busy.get() {
                kr_btn.set_sensitive(false);
            } else {
                kr_btn.set_tooltip_text(Some(tr(
                    loc,
                    "通过 Polkit 备份并安全补全 /etc/pam.d/greetd、登录器隔离与账户改密同步，绝不触碰已有密钥环文件",
                    "Back up and idempotently patch /etc/pam.d/greetd, greetd-greeter, and passwd via Polkit without touching login.keyring",
                )));
            }

            let sb_c = sec_body.downgrade();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let rs_c = Rc::clone(rs_ref);
            let bk_c = Rc::clone(bk_ref);
            let bk_loaded_c = Rc::clone(bk_loaded_ref);
            let pk_c = Rc::clone(pk_ref);
            let sc_c = Rc::clone(sc_ref);
            let busy_c = Rc::clone(fw_busy);
            let hooks_c = hooks.clone();
            kr_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode || busy_c.get() {
                    return;
                }
                let heading = tr(
                    loc,
                    "配置登录密钥环 PAM 自动解锁？",
                    "Configure Login Keyring PAM Auto-Unlock?",
                );
                let body = tr(
                    loc,
                    "将通过 Polkit 先备份原文件再向 /etc/pam.d/greetd 与 /etc/pam.d/passwd 幂等补充 pam_gnome_keyring.so，并创建独立的 /etc/pam.d/greetd-greeter 隔离登录器进程。原有 PAM 规则与用户密钥环文件均保持原样，下次登录起生效。",
                    "Requests Polkit authorization to back up and idempotently add pam_gnome_keyring.so to /etc/pam.d/greetd and /etc/pam.d/passwd, plus create /etc/pam.d/greetd-greeter for greeter isolation. Existing PAM rules and login.keyring remain untouched; takes effect on next login.",
                );
                let accept = tr(loc, "授权配置", "Configure PAM");

                let btn_run = btn.downgrade();
                let sb_run = sb_c.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let rs_run = Rc::clone(&rs_c);
                let bk_run = Rc::clone(&bk_c);
                let bk_loaded_run = Rc::clone(&bk_loaded_c);
                let pk_run = Rc::clone(&pk_c);
                let sc_run = Rc::clone(&sc_c);
                let busy_run = Rc::clone(&busy_c);
                let hooks_run = hooks_c.clone();

                confirm_suggested_action(Some(btn), heading, body, accept, move || {
                    if busy_run.replace(true) {
                        return;
                    }
                    if let Some(b) = btn_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    let btn_done = btn_run.clone();
                    let sb_done = sb_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let rs_done = Rc::clone(&rs_run);
                    let bk_done = Rc::clone(&bk_run);
                    let bk_loaded_done = Rc::clone(&bk_loaded_run);
                    let pk_done = Rc::clone(&pk_run);
                    let sc_done = Rc::clone(&sc_run);
                    let busy_done = Rc::clone(&busy_run);
                    let hooks_done = hooks_run.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let outcome = configure_greetd_keyring_pam_via_polkit().await?;
                            let new_rs = probe_remote_and_security().await;
                            Ok::<(niridesk_sys::KeyringPamApplyOutcome, RemoteSecurityReport), SystemOpsError>(
                                (outcome, new_rs),
                            )
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            match res {
                                Ok((outcome, new_rs)) => {
                                    *rs_done.borrow_mut() = new_rs.clone();
                                    let cur_bk = *bk_done.borrow();
                                    let cur_loaded = bk_loaded_done.get();
                                    if let Some(sb_w) = sb_done.upgrade() {
                                        populate_security_rows(
                                            &sb_w,
                                            &new_rs,
                                            cur_bk,
                                            cur_loaded,
                                            pk_done.get(),
                                            sc_done.get(),
                                            &busy_done,
                                            &rt_done,
                                            &coord_done,
                                            &rs_done,
                                            &bk_done,
                                            &bk_loaded_done,
                                            &pk_done,
                                            &sc_done,
                                            &hooks_done,
                                            loc,
                                        );
                                    }
                                    if outcome.already_configured {
                                        coord_done.toast(tr(
                                            loc,
                                            "登录密钥环 PAM 配置已全部就绪。",
                                            "Keyring PAM auto-unlock is already configured.",
                                        ));
                                    } else {
                                        coord_done.toast(tr(
                                            loc,
                                            "已备份并更新 PAM 密钥环自动解锁配置，下次登录起生效。",
                                            "Backed up and updated PAM keyring auto-unlock; takes effect on next login.",
                                        ));
                                    }
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    coord_done.toast(tr(
                                        loc,
                                        "已取消 Polkit 授权，PAM 配置未变更。",
                                        "Polkit authentication cancelled; PAM configuration unchanged.",
                                    ));
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("更新密钥环 PAM 配置失败：{err}"),
                                        UiLocale::EnUs => {
                                            format!("Failed updating keyring PAM config: {err}")
                                        }
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                });
            });
            row.append(&kr_btn);
        }

        sec_list.append(&row);
    }
    sec_body.append(&sec_list);
}

pub(super) fn build_ports_rules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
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

    let pub_badge = gtk4::Label::new(Some(tr(loc, "公网暴露 …", "Public …")));
    pub_badge.add_css_class("nd-badge");
    pub_badge.add_css_class("nd-tabular");

    let loop_badge = gtk4::Label::new(Some(tr(loc, "仅本机 …", "Loopback …")));
    loop_badge.add_css_class("nd-badge");
    loop_badge.add_css_class("nd-tabular");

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
    ports_hdr.add_css_class("nd-group-label");
    ports_hdr.set_halign(gtk4::Align::Start);
    ports_body.append(&ports_hdr);

    let ports_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nd-inset");
        let probe_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在探测监听中的 TCP/UDP 端口…",
            "Probing active TCP/UDP listening ports...",
        )));
        probe_lbl.add_css_class("nd-caption");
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
    fw_hdr_title.add_css_class("nd-group-label");
    fw_hdr_title.set_halign(gtk4::Align::Start);
    fw_hdr_title.set_hexpand(true);

    let fw_backend_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    fw_backend_badge.add_css_class("nd-badge");
    fw_backend_badge.add_css_class("nd-badge-accent");

    let fw_state_badge = gtk4::Label::new(Some(tr(loc, "未知", "Unknown")));
    fw_state_badge.add_css_class("nd-badge");

    fw_hdr_row.append(&fw_hdr_title);
    fw_hdr_row.append(&fw_backend_badge);
    fw_hdr_row.append(&fw_state_badge);
    ports_body.append(&fw_hdr_row);

    // Inline rule builder row (wraps gracefully on narrow widths / `en_US`)
    let builder_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(8)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    builder_row.add_css_class("nd-inset");

    let port_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "端口（如 8080）", "Port (e.g. 8080)"))
        .width_chars(12)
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
    add_rule_btn.add_css_class("nd-action-primary");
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

    builder_row.insert(&port_entry, -1);
    builder_row.insert(&proto_dd, -1);
    builder_row.insert(&action_dd, -1);
    builder_row.insert(&add_rule_btn, -1);
    super::shared::set_flow_children_unfocusable(&builder_row);
    ports_body.append(&builder_row);

    let rules_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    {
        let loading_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        loading_row.add_css_class("nd-inset");
        let loading_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取防火墙端口规则…",
            "Reading firewall port rules...",
        )));
        loading_lbl.add_css_class("nd-caption");
        loading_lbl.set_halign(gtk4::Align::Start);
        loading_row.append(&loading_lbl);
        rules_list_box.append(&loading_row);
    }
    ports_body.append(&rules_list_box);

    let current_backend: Rc<RefCell<FirewallBackendKind>> =
        Rc::new(RefCell::new(FirewallBackendKind::None));
    let rules_busy: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let render_ports: Rc<dyn Fn(Vec<ListeningPortInfo>)> = {
        let list_w = ports_list_box.downgrade();
        let pub_b = pub_badge.downgrade();
        let loop_b = loop_badge.downgrade();
        Rc::new(move |mut ports| {
            let (Some(list_w), Some(pub_b), Some(loop_b)) =
                (list_w.upgrade(), pub_b.upgrade(), loop_b.upgrade())
            else {
                return;
            };
            sort_listening_ports(&mut ports);
            clear_box_children(&list_w);

            let public_cnt = ports.iter().filter(|p| p.is_public_bind).count();
            let loopback_cnt = ports.len().saturating_sub(public_cnt);
            let (pub_txt, loop_txt) = format_ports_exposure_badges(public_cnt, loopback_cnt, loc);

            pub_b.set_text(&pub_txt);
            pub_b.remove_css_class("nd-badge-warn");
            pub_b.remove_css_class("nd-badge-ok");
            pub_b.add_css_class(if public_cnt > 0 {
                "nd-badge-warn"
            } else {
                "nd-badge-ok"
            });

            loop_b.set_text(&loop_txt);
            loop_b.add_css_class("nd-badge-ok");

            if ports.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty_row.add_css_class("nd-inset");
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到正在监听的 TCP/UDP 端口。",
                    "No active TCP/UDP listening sockets detected.",
                )));
                empty_lbl.add_css_class("nd-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_row.append(&empty_lbl);
                list_w.append(&empty_row);
                return;
            }

            let ports_list = build_list();
            for info in ports {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");

                let proto_upper = if info.proto.eq_ignore_ascii_case("tcp") {
                    "TCP"
                } else {
                    "UDP"
                };
                let proto_badge = gtk4::Label::new(Some(proto_upper));
                proto_badge.add_css_class("nd-badge");
                if proto_upper == "TCP" {
                    proto_badge.add_css_class("nd-badge-accent");
                }
                row.append(&proto_badge);

                let ep_txt = format_listening_endpoint(&info);
                let ep_lbl = gtk4::Label::new(Some(&ep_txt));
                ep_lbl.add_css_class("nd-row-title");
                ep_lbl.add_css_class("nd-tabular");
                ep_lbl.add_css_class("nd-user-content");
                ep_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&ep_lbl, 28);
                row.append(&ep_lbl);

                let exp_badge = gtk4::Label::new(Some(if info.is_public_bind {
                    tr(loc, "公网监听", "Public")
                } else {
                    tr(loc, "仅本机", "Loopback")
                }));
                exp_badge.add_css_class("nd-badge");
                exp_badge.add_css_class(if info.is_public_bind {
                    "nd-badge-warn"
                } else {
                    "nd-badge-ok"
                });
                row.append(&exp_badge);

                let (owner_txt, owner_is_user_content) = format_process_owner(&info, loc);
                let owner_lbl = gtk4::Label::new(Some(&owner_txt));
                owner_lbl.add_css_class("nd-caption");
                owner_lbl.add_css_class("nd-tabular");
                if owner_is_user_content {
                    owner_lbl.add_css_class("nd-user-content");
                }
                owner_lbl.set_halign(gtk4::Align::End);
                owner_lbl.set_hexpand(true);
                configure_ellipsize(&owner_lbl, 30);
                row.append(&owner_lbl);

                ports_list.append(&row);
            }
            list_w.append(&ports_list);
        })
    };

    type RulesRenderSlot = Rc<RefCell<Option<Rc<dyn Fn(FirewallRulesSnapshot)>>>>;
    let render_rules_slot: RulesRenderSlot = Rc::new(RefCell::new(None));

    let refresh_all_fn: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let btn_w = refresh_btn.downgrade();
        let rp = Rc::clone(&render_ports);
        let rr_weak = Rc::downgrade(&render_rules_slot);

        Rc::new(move |show_toast: bool| {
            if let Some(b) = btn_w.upgrade() {
                b.set_sensitive(false);
            }
            let btn_done = btn_w.clone();
            let rp_done = Rc::clone(&rp);
            let rr_done = rr_weak.clone();
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move { tokio::join!(probe_listening_ports(), probe_firewall_rules()) },
                move |(ports, rules_snap)| {
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    rp_done(ports);
                    if let Some(rr_slot) = rr_done.upgrade()
                        && let Some(ref rr) = *rr_slot.borrow()
                    {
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
        let rules_w = rules_list_box.downgrade();
        let bk_badge = fw_backend_badge.downgrade();
        let st_badge = fw_state_badge.downgrade();
        let bk_slot = Rc::clone(&current_backend);
        let busy_slot = Rc::clone(&rules_busy);
        let p_entry = port_entry.downgrade();
        let pr_dd = proto_dd.downgrade();
        let ac_dd = action_dd.downgrade();
        let add_b = add_rule_btn.downgrade();
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let ref_all = Rc::clone(&refresh_all_fn);

        *render_rules_slot.borrow_mut() = Some(Rc::new(move |snap: FirewallRulesSnapshot| {
            let (
                Some(rules_w),
                Some(bk_badge),
                Some(st_badge),
                Some(p_entry),
                Some(pr_dd),
                Some(ac_dd),
                Some(add_b),
            ) = (
                rules_w.upgrade(),
                bk_badge.upgrade(),
                st_badge.upgrade(),
                p_entry.upgrade(),
                pr_dd.upgrade(),
                ac_dd.upgrade(),
                add_b.upgrade(),
            )
            else {
                return;
            };
            *bk_slot.borrow_mut() = snap.backend;
            bk_badge.set_text(firewall_backend_badge_text(snap.backend, loc));

            st_badge.remove_css_class("nd-badge-ok");
            st_badge.remove_css_class("nd-badge-warn");
            if snap.backend == FirewallBackendKind::None {
                st_badge.set_text(tr(loc, "不可用", "Unavailable"));
            } else if snap.active {
                st_badge.set_text(tr(loc, "已启用", "Active"));
                st_badge.add_css_class("nd-badge-ok");
            } else {
                st_badge.set_text(tr(loc, "未启用", "Inactive"));
                st_badge.add_css_class("nd-badge-warn");
            }

            let controls_ok = !rt_c.read_only_mode
                && snap.backend != FirewallBackendKind::None
                && !busy_slot.get();
            p_entry.set_sensitive(controls_ok);
            pr_dd.set_sensitive(controls_ok);
            ac_dd.set_sensitive(controls_ok);
            add_b.set_sensitive(controls_ok);

            clear_box_children(&rules_w);

            if snap.backend == FirewallBackendKind::None {
                let none_row = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
                none_row.add_css_class("nd-inset");
                let none_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到 UFW 或 firewalld 防火墙组件；可一键安装官方 ufw 软件包，或前往「仓库与滚更」搜索安装 ufw / firewalld。",
                    "Neither UFW nor firewalld is installed; install the official ufw package via Polkit below, or open Repo Search to choose ufw or firewalld.",
                )));
                none_lbl.add_css_class("nd-caption");
                none_lbl.set_halign(gtk4::Align::Start);
                none_lbl.set_wrap(true);
                none_lbl.set_xalign(0.0);
                none_row.append(&none_lbl);

                let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let install_ufw_btn =
                    gtk4::Button::with_label(tr(loc, "一键安装 ufw", "Install ufw via Polkit"));
                install_ufw_btn.add_css_class("nd-action-primary");
                set_pointer(&install_ufw_btn);
                if rt_c.read_only_mode {
                    install_ufw_btn.set_sensitive(false);
                    install_ufw_btn
                        .set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    let rt_i = rt_c.clone();
                    let coord_i = coord_c.clone();
                    let shared_i = shared_c.clone();
                    let hooks_i = hooks_c.clone();
                    let busy_i = Rc::clone(&busy_slot);
                    let ref_i = Rc::clone(&ref_all);
                    install_ufw_btn.connect_clicked(move |btn| {
                        if rt_i.read_only_mode || busy_i.get() {
                            return;
                        }
                        if shared_i.pkg_op_busy.get() {
                            coord_i.toast(tr(
                                loc,
                                "当前已有软件包维护任务正在执行，请稍候完成。",
                                "Another package operation is already running; please wait.",
                            ));
                            return;
                        }
                        let btn_run = btn.downgrade();
                        let rt_run = rt_i.clone();
                        let coord_run = coord_i.clone();
                        let shared_run = shared_i.clone();
                        let hooks_run = hooks_i.clone();
                        let busy_run = Rc::clone(&busy_i);
                        let ref_run = Rc::clone(&ref_i);
                        confirm_suggested_action(
                            Some(btn),
                            tr(loc, "安装官方 ufw 防火墙？", "Install official ufw package?"),
                            tr(
                                loc,
                                "将通过 Polkit 执行完整系统同步并安装官方 ufw 软件包（pacman -Syu --needed --noconfirm -- ufw，严格避免部分升级；待更新的系统软件包也可能一并升级）。",
                                "Requests Polkit authorization to run a full system sync and install ufw (pacman -Syu --needed --noconfirm -- ufw; pending system updates may upgrade alongside ufw to avoid partial upgrades).",
                            ),
                            tr(loc, "授权安装", "Install ufw"),
                            move || {
                                if shared_run.pkg_op_busy.replace(true) {
                                    return;
                                }
                                busy_run.set(true);
                                if let Some(b) = btn_run.upgrade() {
                                    b.set_sensitive(false);
                                    b.set_label(tr(loc, "安装中…", "Installing…"));
                                }
                                let btn_done = btn_run.clone();
                                let rt_done = rt_run.clone();
                                let coord_done = coord_run.clone();
                                let shared_done = shared_run.clone();
                                let hooks_done = hooks_run.clone();
                                let busy_done = Rc::clone(&busy_run);
                                let ref_done = Rc::clone(&ref_run);
                                coord_run.spawn_scoped(
                                    &rt_run,
                                    async move {
                                        let pkgs = vec!["ufw".to_string()];
                                        install_official_packages_via_polkit(&pkgs).await
                                    },
                                    move |res| {
                                        shared_done.pkg_op_busy.set(false);
                                        busy_done.set(false);
                                        if let Some(b) = btn_done.upgrade() {
                                            b.set_sensitive(true);
                                            b.set_label(tr(
                                                loc,
                                                "一键安装 ufw",
                                                "Install ufw via Polkit",
                                            ));
                                        }
                                        match res {
                                            Ok(out) if out.success => {
                                                coord_done.toast(tr(
                                                    loc,
                                                    "已安装 ufw 防火墙，可在上方安全卡片一键启用。",
                                                    "Installed ufw; enable it from the security card above.",
                                                ));
                                                sync_after_package_mutation(
                                                    &rt_done,
                                                    &coord_done,
                                                    &shared_done,
                                                    &hooks_done,
                                                    loc,
                                                    false,
                                                );
                                                ref_done(false);
                                            }
                                            Ok(out) => {
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("安装 ufw 未成功：{}", out.summary)
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("ufw install failed: {}", out.summary)
                                                    }
                                                };
                                                coord_done.toast(&msg);
                                            }
                                            Err(err) => toast_polkit_package_error(
                                                &coord_done,
                                                &err,
                                                "安装 ufw",
                                                "install ufw",
                                                loc,
                                            ),
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                let repo_jump_btn =
                    make_pill_button(tr(loc, "前往仓库搜索", "Open Repo Search"), false);
                repo_jump_btn.set_tooltip_text(Some(tr(
                    loc,
                    "跳转到「仓库与滚更」搜索安装 ufw 或 firewalld",
                    "Jump to Repo Search to install ufw or firewalld",
                )));
                {
                    let coord_j = coord_c.clone();
                    repo_jump_btn.connect_clicked(move |_| {
                        coord_j.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
                    });
                }

                act_row.append(&install_ufw_btn);
                act_row.append(&repo_jump_btn);
                none_row.append(&act_row);
                rules_w.append(&none_row);
                return;
            }

            if snap.rules.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty_row.add_css_class("nd-inset");
                let empty_msg = if snap.backend == FirewallBackendKind::Firewalld && !snap.active {
                    tr(
                        loc,
                        "firewalld 服务当前未运行；启用防火墙后可在此读取并管理放行端口。",
                        "firewalld is currently inactive; enable the host firewall above to inspect and manage open ports.",
                    )
                } else if snap.backend == FirewallBackendKind::Ufw && !snap.active {
                    tr(
                        loc,
                        "UFW 服务当前未启用；启用防火墙后即可应用并读取自定义端口规则。",
                        "UFW is currently inactive; enable the host firewall above to enforce and inspect port rules.",
                    )
                } else {
                    tr(
                        loc,
                        "当前暂未配置自定义端口规则。",
                        "No custom port rules configured.",
                    )
                };
                let empty_lbl = gtk4::Label::new(Some(empty_msg));
                empty_lbl.add_css_class("nd-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                empty_lbl.set_xalign(0.0);
                empty_row.append(&empty_lbl);
                rules_w.append(&empty_row);
                return;
            }

            let backend_kind = snap.backend;
            let rules_list = build_list();
            for rule in snap.rules {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");

                if let Some(num) = rule.rule_num {
                    let num_txt = format!("#{num}");
                    let num_badge = gtk4::Label::new(Some(&num_txt));
                    num_badge.add_css_class("nd-badge");
                    num_badge.add_css_class("nd-tabular");
                    num_badge.add_css_class("nd-user-content");
                    row.append(&num_badge);
                }

                let target_lbl = gtk4::Label::new(Some(&rule.target));
                target_lbl.add_css_class("nd-row-title");
                target_lbl.add_css_class("nd-tabular");
                target_lbl.add_css_class("nd-user-content");
                target_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&target_lbl, 28);
                row.append(&target_lbl);

                let act_badge = gtk4::Label::new(Some(&rule.action));
                act_badge.add_css_class("nd-badge");
                act_badge.add_css_class("nd-user-content");
                let act_upper = rule.action.to_ascii_uppercase();
                if act_upper.contains("ALLOW") {
                    act_badge.add_css_class("nd-badge-ok");
                } else if act_upper.contains("DENY") || act_upper.contains("REJECT") {
                    act_badge.add_css_class("nd-badge-err");
                } else if act_upper.contains("LIMIT") {
                    act_badge.add_css_class("nd-badge-warn");
                }
                row.append(&act_badge);

                let from_lbl = gtk4::Label::new(Some(&rule.from));
                from_lbl.add_css_class("nd-caption");
                from_lbl.add_css_class("nd-user-content");
                from_lbl.set_halign(gtk4::Align::Start);
                from_lbl.set_hexpand(true);
                configure_ellipsize(&from_lbl, 26);
                row.append(&from_lbl);

                match classify_firewall_rule_delete(backend_kind, &rule) {
                    FirewallRuleDeleteKind::Ufw(rule_num) => {
                        let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                        del_btn.add_css_class("nd-action-danger");
                        let a11y_lbl = match loc {
                            UiLocale::ZhCn => format!("删除 UFW 规则 {rule_num} ({})", rule.target),
                            UiLocale::EnUs => format!("Delete UFW rule {rule_num} ({})", rule.target),
                        };
                        del_btn.update_property(&[gtk4::accessible::Property::Label(&a11y_lbl)]);
                        set_pointer(&del_btn);
                        if rt_c.read_only_mode || busy_slot.get() {
                            del_btn.set_sensitive(false);
                            if rt_c.read_only_mode {
                                del_btn.set_tooltip_text(Some(tr(
                                    loc,
                                    "只读预览模式",
                                    "Read-only preview",
                                )));
                            }
                        } else {
                            let target_owned = rule.target.clone();
                            let rt_d = rt_c.clone();
                            let coord_d = coord_c.clone();
                            let busy_d = Rc::clone(&busy_slot);
                            let ref_d = Rc::clone(&ref_all);
                            del_btn.connect_clicked(move |btn| {
                                if rt_d.read_only_mode || busy_d.get() {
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
                                    "将通过 Polkit 请求管理员权限删除该条 UFW 端口规则，并立即生效。",
                                    "Requests Polkit authorization to delete this UFW port rule immediately.",
                                );
                                let btn_run = btn.downgrade();
                                let rt_run = rt_d.clone();
                                let coord_run = coord_d.clone();
                                let busy_run = Rc::clone(&busy_d);
                                let ref_run = Rc::clone(&ref_d);
                                confirm_destructive(
                                    Some(btn),
                                    &heading,
                                    body,
                                    tr(loc, "授权删除", "Delete Rule"),
                                    move || {
                                        if busy_run.replace(true) {
                                            return;
                                        }
                                        if let Some(b) = btn_run.upgrade() {
                                            b.set_sensitive(false);
                                        }
                                        let btn_done = btn_run.clone();
                                        let busy_done = Rc::clone(&busy_run);
                                        let coord_done = coord_run.clone();
                                        let ref_done = Rc::clone(&ref_run);
                                        coord_run.spawn_scoped(
                                            &rt_run,
                                            async move { delete_ufw_rule_via_polkit(rule_num).await },
                                            move |res| {
                                                busy_done.set(false);
                                                if let Some(b) = btn_done.upgrade() {
                                                    b.set_sensitive(true);
                                                }
                                                match res {
                                                    Ok(()) => {
                                                        let msg = match loc {
                                                            UiLocale::ZhCn => {
                                                                format!("已删除 UFW 规则 #{rule_num}")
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
                    FirewallRuleDeleteKind::Firewalld(target_owned) => {
                        let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                        del_btn.add_css_class("nd-action-danger");
                        let a11y_lbl = match loc {
                            UiLocale::ZhCn => format!("删除 firewalld 规则 {target_owned}"),
                            UiLocale::EnUs => format!("Delete firewalld rule {target_owned}"),
                        };
                        del_btn.update_property(&[gtk4::accessible::Property::Label(&a11y_lbl)]);
                        set_pointer(&del_btn);
                        if rt_c.read_only_mode || busy_slot.get() {
                            del_btn.set_sensitive(false);
                            if rt_c.read_only_mode {
                                del_btn.set_tooltip_text(Some(tr(
                                    loc,
                                    "只读预览模式",
                                    "Read-only preview",
                                )));
                            }
                        } else {
                            let rt_d = rt_c.clone();
                            let coord_d = coord_c.clone();
                            let busy_d = Rc::clone(&busy_slot);
                            let ref_d = Rc::clone(&ref_all);
                            del_btn.connect_clicked(move |btn| {
                                if rt_d.read_only_mode || busy_d.get() {
                                    return;
                                }
                                let heading = match loc {
                                    UiLocale::ZhCn => {
                                        format!("删除 firewalld 规则 ({target_owned})？")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Delete firewalld rule ({target_owned})?")
                                    }
                                };
                                let body = tr(
                                    loc,
                                    "将通过 Polkit 请求管理员权限从 firewalld 永久移除该条端口或服务规则并重载防火墙。",
                                    "Requests Polkit authorization to permanently remove this firewalld port/service rule and reload firewalld.",
                                );
                                let btn_run = btn.downgrade();
                                let target_run = target_owned.clone();
                                let rt_run = rt_d.clone();
                                let coord_run = coord_d.clone();
                                let busy_run = Rc::clone(&busy_d);
                                let ref_run = Rc::clone(&ref_d);
                                confirm_destructive(
                                    Some(btn),
                                    &heading,
                                    body,
                                    tr(loc, "授权删除", "Delete Rule"),
                                    move || {
                                        if busy_run.replace(true) {
                                            return;
                                        }
                                        if let Some(b) = btn_run.upgrade() {
                                            b.set_sensitive(false);
                                        }
                                        let btn_done = btn_run.clone();
                                        let busy_done = Rc::clone(&busy_run);
                                        let coord_done = coord_run.clone();
                                        let ref_done = Rc::clone(&ref_run);
                                        let target_bg = target_run.clone();
                                        let target_msg = target_run;
                                        coord_run.spawn_scoped(
                                            &rt_run,
                                            async move {
                                                delete_firewalld_port_rule_via_polkit(&target_bg)
                                                    .await
                                            },
                                            move |res| {
                                                busy_done.set(false);
                                                if let Some(b) = btn_done.upgrade() {
                                                    b.set_sensitive(true);
                                                }
                                                match res {
                                                    Ok(()) => {
                                                        let msg = match loc {
                                                            UiLocale::ZhCn => {
                                                                format!("已删除 firewalld 规则：{target_msg}")
                                                            }
                                                            UiLocale::EnUs => {
                                                                format!("Deleted firewalld rule: {target_msg}")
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
                                                                format!("删除 firewalld 规则失败：{err}")
                                                            }
                                                            UiLocale::EnUs => {
                                                                format!("Failed deleting firewalld rule: {err}")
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
                    FirewallRuleDeleteKind::FirewalldUnsupported => {
                        let dis_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                        dis_btn.set_sensitive(false);
                        dis_btn.set_tooltip_text(Some(tr(
                            loc,
                            "当前 Polkit 助手不支持直接删除端口范围规则，请使用 firewall-cmd 处理。",
                            "Port-range rules cannot be removed via the single-port Polkit helper yet.",
                        )));
                        row.append(&dis_btn);
                    }
                    FirewallRuleDeleteKind::None => {}
                }

                rules_list.append(&row);
            }
            rules_w.append(&rules_list);
        }));
    }

    // Clear self-referencing slot & cross-card hook on destroy to avoid strong Rc cycles.
    {
        let rr_clear = Rc::clone(&render_rules_slot);
        let hook_clear = Rc::clone(&hooks.refresh_ports_rules);
        ports_card.connect_destroy(move |_| {
            rr_clear.borrow_mut().take();
            hook_clear.borrow_mut().take();
        });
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

    // Wire Add Rule button & Enter key submit on port_entry
    let submit_rule: Rc<dyn Fn(&gtk4::Button)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let p_entry = port_entry.downgrade();
        let pr_dd = proto_dd.downgrade();
        let ac_dd = action_dd.downgrade();
        let bk_slot = current_backend;
        let busy_slot = rules_busy;
        let ref_all = Rc::clone(&refresh_all_fn);

        Rc::new(move |btn: &gtk4::Button| {
            let (Some(p_entry), Some(pr_dd), Some(ac_dd)) =
                (p_entry.upgrade(), pr_dd.upgrade(), ac_dd.upgrade())
            else {
                return;
            };
            if rt_c.read_only_mode || busy_slot.get() {
                return;
            }
            let backend = *bk_slot.borrow();
            if backend == FirewallBackendKind::None {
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
            let proto_upper = proto.to_ascii_uppercase();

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

            let btn_run = btn.downgrade();
            let entry_run = p_entry.downgrade();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let busy_run = Rc::clone(&busy_slot);
            let ref_run = Rc::clone(&ref_all);

            let go = move || {
                if busy_run.replace(true) {
                    return;
                }
                if let Some(b) = btn_run.upgrade() {
                    b.set_sensitive(false);
                }
                let btn_done = btn_run.clone();
                let entry_done = entry_run.clone();
                let busy_done = Rc::clone(&busy_run);
                let coord_done = coord_run.clone();
                let ref_done = Rc::clone(&ref_run);

                coord_run.spawn_scoped(
                    &rt_run,
                    async move { apply_firewall_port_rule_via_polkit(port, proto, allow).await },
                    move |res| {
                        busy_done.set(false);
                        if let Some(b) = btn_done.upgrade() {
                            b.set_sensitive(true);
                        }
                        match res {
                            Ok(()) => {
                                if let Some(e) = entry_done.upgrade() {
                                    e.set_text("");
                                }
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
            };

            if allow {
                confirm_suggested_action(Some(btn), &heading, body, accept, go);
            } else {
                confirm_destructive(Some(btn), &heading, body, accept, go);
            }
        })
    };

    {
        let sub = Rc::clone(&submit_rule);
        add_rule_btn.connect_clicked(move |btn| sub(btn));
    }
    {
        let sub = Rc::clone(&submit_rule);
        let btn_weak = add_rule_btn.downgrade();
        port_entry.connect_activate(move |_| {
            if let Some(btn) = btn_weak.upgrade() {
                sub(&btn);
            }
        });
    }

    // Initial read-only hydration without blocking UI startup
    refresh_all_fn(false);

    ports_card
}
