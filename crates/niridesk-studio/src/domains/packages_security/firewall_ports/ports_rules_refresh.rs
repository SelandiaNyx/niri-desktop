//! Async ports/rules refresh closure and active firewall rules renderer (with Polkit rule delete)
//! for `packages_security::firewall_ports`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    FirewallBackendKind, FirewallRulesSnapshot, ListeningPortInfo, SystemOpsError,
    delete_firewalld_port_rule_via_polkit, delete_ufw_rule_via_polkit,
    install_official_packages_via_polkit, probe_firewall_rules,
    probe_listening_ports,
};

use super::helpers::{
    FirewallRuleDeleteKind, classify_firewall_rule_delete, firewall_backend_badge_text,
};
use super::super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, sync_after_package_mutation,
    toast_polkit_package_error,
};
use crate::domains::{
    DomainCoordinator, build_list, clear_box_children, configure_ellipsize, confirm_destructive,
    make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) type RulesRenderSlot = Rc<RefCell<Option<Rc<dyn Fn(FirewallRulesSnapshot)>>>>;

pub(super) struct PortsRulesUi<'a> {
    pub(super) shared: &'a AppControlShared,
    pub(super) hooks: &'a DomainSyncHooks,
    pub(super) refresh_btn: &'a gtk4::Button,
    pub(super) fw_backend_badge: &'a gtk4::Label,
    pub(super) fw_state_badge: &'a gtk4::Label,
    pub(super) port_entry: &'a gtk4::Entry,
    pub(super) proto_dd: &'a gtk4::DropDown,
    pub(super) action_dd: &'a gtk4::DropDown,
    pub(super) add_rule_btn: &'a gtk4::Button,
    pub(super) rules_list_box: &'a gtk4::Box,
    pub(super) current_backend: &'a Rc<RefCell<FirewallBackendKind>>,
    pub(super) rules_busy: &'a Rc<Cell<bool>>,
    pub(super) render_ports: &'a Rc<dyn Fn(Vec<ListeningPortInfo>)>,
}

pub(super) fn build_rules_refresh_fn(
    ui: PortsRulesUi<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (RulesRenderSlot, Rc<dyn Fn(bool)>) {
    let shared = ui.shared;
    let hooks = ui.hooks;
    let refresh_btn = ui.refresh_btn;
    let fw_backend_badge = ui.fw_backend_badge;
    let fw_state_badge = ui.fw_state_badge;
    let port_entry = ui.port_entry;
    let proto_dd = ui.proto_dd;
    let action_dd = ui.action_dd;
    let add_rule_btn = ui.add_rule_btn;
    let rules_list_box = ui.rules_list_box;
    let current_backend = ui.current_backend;
    let rules_busy = ui.rules_busy;
    let render_ports = ui.render_ports;

    let render_rules_slot: RulesRenderSlot = Rc::new(RefCell::new(None));

    let refresh_all_fn: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let btn_w = refresh_btn.downgrade();
        let rp = Rc::clone(render_ports);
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
        let bk_slot = Rc::clone(current_backend);
        let busy_slot = Rc::clone(rules_busy);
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

    (render_rules_slot, refresh_all_fn)
}
