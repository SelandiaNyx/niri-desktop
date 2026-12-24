//! Polkit-authenticated mutation buttons for `packages_security::firewall_ports::security_card`
//! (host firewall toggle and greetd/passwd keyring PAM auto-unlock remediation).
//!
//! - **Owns**: Confirmation dialogs, `fw_busy` mutual exclusion, `refresh_btn` busy disabling,
//!   monotonic `refresh_gen` bump on mutation completion (prevents stale read probes from
//!   reverting fresher state), and localized result toasts.
//! - **Does NOT own**: Card layout, initial probes, or status row rendering (`mod.rs`,
//!   `state_and_rows.rs`).
//! - **Safety**: Read-only mode disables all mutation buttons; cancellation (`PermissionDenied`)
//!   is reported distinctly without mutating local state.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    HostFirewallBackend, KeyringPamApplyOutcome, RemoteSecurityReport, SystemOpsError,
    configure_greetd_keyring_pam_via_polkit, detect_installed_host_firewall,
    probe_remote_and_security, toggle_host_firewall_via_polkit,
};

use super::state_and_rows::{SecurityCardState, populate_security_rows};
use crate::domains::packages_security::shared::confirm_suggested_action;
use crate::domains::{confirm_destructive, make_pill_button};

pub(super) fn append_firewall_toggle_button(
    row: &gtk4::Box,
    state: &Rc<SecurityCardState>,
    want_enable: bool,
) {
    let loc = state.loc;
    let fw_btn = make_pill_button(
        if want_enable {
            tr(loc, "启用防火墙", "Enable Firewall")
        } else {
            tr(loc, "停用防火墙", "Disable Firewall")
        },
        false,
    );
    if state.runtime.read_only_mode {
        fw_btn.set_sensitive(false);
        fw_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else if state.fw_busy.get() {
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

    let st_click = Rc::clone(state);
    fw_btn.connect_clicked(move |btn| {
        if st_click.runtime.read_only_mode || st_click.fw_busy.get() {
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
        let st_run = Rc::clone(&st_click);
        let go = move || {
            if st_run.fw_busy.replace(true) {
                return;
            }
            st_run.set_refresh_btn_sensitive(false);
            if let Some(b) = btn_run.upgrade() {
                b.set_sensitive(false);
            }

            let btn_done = btn_run.clone();
            let st_done = Rc::clone(&st_run);
            st_run.coord.spawn_scoped(
                &st_run.runtime,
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
                    Ok::<(RemoteSecurityReport, Option<HostFirewallBackend>), SystemOpsError>((
                        new_rs,
                        bk_res.ok().flatten(),
                    ))
                },
                move |res| {
                    st_done.fw_busy.set(false);
                    st_done.set_refresh_btn_sensitive(true);
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok((new_rs, new_bk)) => {
                            // Invalidate any in-flight older read probe so it cannot overwrite
                            // this fresher post-mutation state.
                            st_done.bump_refresh_gen();
                            *st_done.remote_sec.borrow_mut() = new_rs;
                            *st_done.fw_backend.borrow_mut() = new_bk;
                            st_done.fw_backend_loaded.set(true);
                            populate_security_rows(&st_done);
                            st_done.hooks.trigger_ports_rules();
                            st_done.coord.toast(if want_enable {
                                tr(loc, "已启用主机网络防火墙。", "Host firewall enabled.")
                            } else {
                                tr(loc, "已停用主机网络防火墙。", "Host firewall disabled.")
                            });
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            st_done.coord.toast(tr(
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
                            st_done.coord.toast(&msg);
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

pub(super) fn append_keyring_pam_button(row: &gtk4::Box, state: &Rc<SecurityCardState>) {
    let loc = state.loc;
    let kr_btn = make_pill_button(tr(loc, "配置自动解锁", "Configure Auto-Unlock"), false);
    if state.runtime.read_only_mode {
        kr_btn.set_sensitive(false);
        kr_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else if state.fw_busy.get() {
        kr_btn.set_sensitive(false);
    } else {
        kr_btn.set_tooltip_text(Some(tr(
            loc,
            "通过 Polkit 备份并安全补全 /etc/pam.d/greetd、登录器隔离与账户改密同步，绝不触碰已有密钥环文件",
            "Back up and idempotently patch /etc/pam.d/greetd, greetd-greeter, and passwd via Polkit without touching login.keyring",
        )));
    }

    let st_click = Rc::clone(state);
    kr_btn.connect_clicked(move |btn| {
        if st_click.runtime.read_only_mode || st_click.fw_busy.get() {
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
        let st_run = Rc::clone(&st_click);
        confirm_suggested_action(Some(btn), heading, body, accept, move || {
            if st_run.fw_busy.replace(true) {
                return;
            }
            st_run.set_refresh_btn_sensitive(false);
            if let Some(b) = btn_run.upgrade() {
                b.set_sensitive(false);
            }

            let btn_done = btn_run.clone();
            let st_done = Rc::clone(&st_run);
            st_run.coord.spawn_scoped(
                &st_run.runtime,
                async move {
                    let outcome = configure_greetd_keyring_pam_via_polkit().await?;
                    let new_rs = probe_remote_and_security().await;
                    Ok::<(KeyringPamApplyOutcome, RemoteSecurityReport), SystemOpsError>((
                        outcome, new_rs,
                    ))
                },
                move |res| {
                    st_done.fw_busy.set(false);
                    st_done.set_refresh_btn_sensitive(true);
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok((outcome, new_rs)) => {
                            st_done.bump_refresh_gen();
                            *st_done.remote_sec.borrow_mut() = new_rs;
                            populate_security_rows(&st_done);
                            if outcome.already_configured {
                                st_done.coord.toast(tr(
                                    loc,
                                    "登录密钥环 PAM 配置已全部就绪。",
                                    "Keyring PAM auto-unlock is already configured.",
                                ));
                            } else {
                                st_done.coord.toast(tr(
                                    loc,
                                    "已备份并更新 PAM 密钥环自动解锁配置，下次登录起生效。",
                                    "Backed up and updated PAM keyring auto-unlock; takes effect on next login.",
                                ));
                            }
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            st_done.coord.toast(tr(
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
                            st_done.coord.toast(&msg);
                        }
                    }
                },
            );
        });
    });
    row.append(&kr_btn);
}
