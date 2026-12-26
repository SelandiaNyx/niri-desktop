//! Active firewall rule rows and Polkit delete handlers (UFW & firewalld) for
//! `packages_security::firewall_ports::ports_rules_refresh`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FirewallBackendKind, FirewallPortRule, SystemOpsError, delete_firewalld_port_rule_via_polkit,
    delete_ufw_rule_via_polkit,
};

use super::super::helpers::{FirewallRuleDeleteKind, classify_firewall_rule_delete};
use super::empty_and_install::sanitize_rule_display_text;
use crate::domains::{DomainCoordinator, build_list, configure_ellipsize, confirm_destructive, set_pointer};
use crate::runtime::StudioRuntime;

// Single internal call site (`ports_rules_refresh::mod`); passes 10 distinct widget/backend/runtime/state handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_active_rule_rows(
    rules_w: &gtk4::Box,
    refresh_btn_w: &glib::WeakRef<gtk4::Button>,
    backend_kind: FirewallBackendKind,
    rules: Vec<FirewallPortRule>,
    rt_c: &StudioRuntime,
    coord_c: &DomainCoordinator,
    busy_slot: &Rc<Cell<bool>>,
    gen_slot: &Rc<Cell<u64>>,
    ref_all: &Rc<dyn Fn(bool)>,
    loc: UiLocale,
) {
    let rules_list = build_list();
    for rule in rules {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let display_target = sanitize_rule_display_text(&rule.target, 64);
        let display_action = sanitize_rule_display_text(&rule.action, 32);
        let display_from = sanitize_rule_display_text(&rule.from, 64);

        if let Some(num) = rule.rule_num {
            let num_txt = format!("#{num}");
            let num_badge = gtk4::Label::new(Some(&num_txt));
            num_badge.add_css_class("nd-badge");
            num_badge.add_css_class("nd-tabular");
            num_badge.add_css_class("nd-user-content");
            row.append(&num_badge);
        }

        let target_lbl = gtk4::Label::new(Some(&display_target));
        target_lbl.add_css_class("nd-row-title");
        target_lbl.add_css_class("nd-tabular");
        target_lbl.add_css_class("nd-user-content");
        target_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&target_lbl, 28);
        row.append(&target_lbl);

        let act_badge = gtk4::Label::new(Some(&display_action));
        act_badge.add_css_class("nd-badge");
        act_badge.add_css_class("nd-user-content");
        let act_upper = display_action.to_ascii_uppercase();
        if act_upper.contains("ALLOW") {
            act_badge.add_css_class("nd-badge-ok");
        } else if act_upper.contains("DENY") || act_upper.contains("REJECT") {
            act_badge.add_css_class("nd-badge-err");
        } else if act_upper.contains("LIMIT") {
            act_badge.add_css_class("nd-badge-warn");
        }
        row.append(&act_badge);

        let from_lbl = gtk4::Label::new(Some(&display_from));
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
                    UiLocale::ZhCn => format!("删除 UFW 规则 {rule_num} ({display_target})"),
                    UiLocale::EnUs => format!("Delete UFW rule {rule_num} ({display_target})"),
                };
                del_btn.update_property(&[gtk4::accessible::Property::Label(&a11y_lbl)]);
                set_pointer(&del_btn);
                if rt_c.read_only_mode || busy_slot.get() {
                    del_btn.set_sensitive(false);
                    if rt_c.read_only_mode {
                        del_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    }
                } else {
                    let rt_d = rt_c.clone();
                    let coord_d = coord_c.clone();
                    let busy_d = Rc::clone(busy_slot);
                    let gen_d = Rc::clone(gen_slot);
                    let refresh_d = refresh_btn_w.clone();
                    let ref_d = Rc::clone(ref_all);
                    del_btn.connect_clicked(move |btn| {
                        if rt_d.read_only_mode || busy_d.get() {
                            return;
                        }
                        let heading = match loc {
                            UiLocale::ZhCn => format!("删除 UFW 规则 #{rule_num} ({display_target})？"),
                            UiLocale::EnUs => format!("Delete UFW rule #{rule_num} ({display_target})?"),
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
                        let gen_run = Rc::clone(&gen_d);
                        let refresh_run = refresh_d.clone();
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
                                if let Some(rb) = refresh_run.upgrade() {
                                    rb.set_sensitive(false);
                                }
                                if let Some(b) = btn_run.upgrade() {
                                    b.set_sensitive(false);
                                }
                                let btn_done = btn_run.clone();
                                let busy_done = Rc::clone(&busy_run);
                                let gen_done = Rc::clone(&gen_run);
                                let refresh_done = refresh_run.clone();
                                let coord_done = coord_run.clone();
                                let ref_done = Rc::clone(&ref_run);
                                coord_run.spawn_scoped(
                                    &rt_run,
                                    async move { delete_ufw_rule_via_polkit(rule_num).await },
                                    move |res| {
                                        busy_done.set(false);
                                        if let Some(rb) = refresh_done.upgrade() {
                                            rb.set_sensitive(true);
                                        }
                                        if let Some(b) = btn_done.upgrade() {
                                            b.set_sensitive(true);
                                        }
                                        match res {
                                            Ok(()) => {
                                                gen_done.set(gen_done.get().wrapping_add(1));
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
                                                    UiLocale::ZhCn => format!("删除规则失败：{err}"),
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
                let target_disp = sanitize_rule_display_text(&target_owned, 64);
                let a11y_lbl = match loc {
                    UiLocale::ZhCn => format!("删除 firewalld 规则 {target_disp}"),
                    UiLocale::EnUs => format!("Delete firewalld rule {target_disp}"),
                };
                del_btn.update_property(&[gtk4::accessible::Property::Label(&a11y_lbl)]);
                set_pointer(&del_btn);
                if rt_c.read_only_mode || busy_slot.get() {
                    del_btn.set_sensitive(false);
                    if rt_c.read_only_mode {
                        del_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    }
                } else {
                    let rt_d = rt_c.clone();
                    let coord_d = coord_c.clone();
                    let busy_d = Rc::clone(busy_slot);
                    let gen_d = Rc::clone(gen_slot);
                    let refresh_d = refresh_btn_w.clone();
                    let ref_d = Rc::clone(ref_all);
                    del_btn.connect_clicked(move |btn| {
                        if rt_d.read_only_mode || busy_d.get() {
                            return;
                        }
                        let heading = match loc {
                            UiLocale::ZhCn => format!("删除 firewalld 规则 ({target_disp})？"),
                            UiLocale::EnUs => format!("Delete firewalld rule ({target_disp})?"),
                        };
                        let body = tr(
                            loc,
                            "将通过 Polkit 请求管理员权限从 firewalld 永久移除该条端口或服务规则并重载防火墙。",
                            "Requests Polkit authorization to permanently remove this firewalld port/service rule and reload firewalld.",
                        );
                        let btn_run = btn.downgrade();
                        let target_run = target_owned.clone();
                        let target_disp_run = target_disp.clone();
                        let rt_run = rt_d.clone();
                        let coord_run = coord_d.clone();
                        let busy_run = Rc::clone(&busy_d);
                        let gen_run = Rc::clone(&gen_d);
                        let refresh_run = refresh_d.clone();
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
                                if let Some(rb) = refresh_run.upgrade() {
                                    rb.set_sensitive(false);
                                }
                                if let Some(b) = btn_run.upgrade() {
                                    b.set_sensitive(false);
                                }
                                let btn_done = btn_run.clone();
                                let busy_done = Rc::clone(&busy_run);
                                let gen_done = Rc::clone(&gen_run);
                                let refresh_done = refresh_run.clone();
                                let coord_done = coord_run.clone();
                                let ref_done = Rc::clone(&ref_run);
                                // Pass raw rule target to Polkit helper while displaying sanitized text.
                                let target_bg = target_run;
                                let target_msg = target_disp_run;
                                coord_run.spawn_scoped(
                                    &rt_run,
                                    async move {
                                        delete_firewalld_port_rule_via_polkit(&target_bg).await
                                    },
                                    move |res| {
                                        busy_done.set(false);
                                        if let Some(rb) = refresh_done.upgrade() {
                                            rb.set_sensitive(true);
                                        }
                                        if let Some(b) = btn_done.upgrade() {
                                            b.set_sensitive(true);
                                        }
                                        match res {
                                            Ok(()) => {
                                                gen_done.set(gen_done.get().wrapping_add(1));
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
}
