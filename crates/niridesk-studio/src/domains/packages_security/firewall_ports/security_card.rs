//! Card `"pkg-security"` (host firewall toggle, Polkit agent, secret keyring & screencast privacy
//! shield) for `packages_security::firewall_ports`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    HostFirewallBackend, RemoteSecurityReport, SystemOpsError,
    configure_greetd_keyring_pam_via_polkit, detect_installed_host_firewall,
    probe_remote_and_security,
    toggle_host_firewall_via_polkit,
};

use super::super::shared::{DomainSyncHooks, confirm_suggested_action};
use super::helpers::format_keyring_security_summary;
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, confirm_destructive,
    make_pill_button, safe_icon,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::packages_security) fn build_security_card(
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

