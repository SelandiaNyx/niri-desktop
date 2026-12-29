//! Render firewall rows using sanitized text. A click keeps the immutable view,
//! scope and row together. No displayed string or ordinal is sent to Polkit.

use super::super::changes::{RuleActions, issue_text};
use super::super::helpers::{FirewallRuleDeleteKind, classify_firewall_rule_delete};
use super::empty_and_install::sanitize_rule_display_text;
use crate::domains::{build_list, configure_ellipsize, set_pointer};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::app_store_and_netsec::firewall_ports::{FirewallIssue, FirewallView};
use std::rc::Rc;
use std::sync::Arc;

pub(super) fn append_active_rule_rows(
    rules_w: &gtk4::Box,
    state: &Rc<RuleActions>,
    view: &Arc<FirewallView>,
    scope: usize,
    refresh: &Rc<dyn Fn(bool)>,
) {
    let loc = state.loc;
    let rules_list = build_list();
    for (index, rule) in view.rows(scope).iter().enumerate() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let target = rule.target.strip_prefix("service:").map_or_else(
            || rule.target.clone(),
            |name| format!("{} {name}", tr(loc, "服务", "Service")),
        );
        let display_target = sanitize_rule_display_text(&target, 64);
        let action = match rule.action.as_str() {
            "ALLOW" | "ALLOW IN" => tr(loc, "允许", "Allow"),
            "DENY IN" => tr(loc, "拒绝", "Deny"),
            other => other,
        };
        let display_action = sanitize_rule_display_text(action, 32);
        let from = match rule.from.as_str() {
            "Anywhere" | "Anywhere (v6)" => tr(loc, "所有来源", "Any source"),
            other => other,
        };
        let display_from = sanitize_rule_display_text(from, 64);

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
        let act_upper = rule.action.to_ascii_uppercase();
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
        let remove = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
        set_pointer(&remove);
        let supported = matches!(
            classify_firewall_rule_delete(view.backend(), rule),
            FirewallRuleDeleteKind::Ufw(_) | FirewallRuleDeleteKind::Firewalld(_)
        );
        if state.runtime.read_only_mode || !supported || !view.can_remove(scope, index) {
            remove.set_sensitive(false);
            let tip = if state.runtime.read_only_mode {
                tr(loc, "只读预览模式", "Read-only preview")
            } else {
                issue_text(view.issue().unwrap_or(FirewallIssue::Protected), loc)
            };
            remove.set_tooltip_text(Some(tip));
        } else {
            let state = Rc::clone(state);
            let view = Arc::clone(view);
            let refresh = Rc::clone(refresh);
            remove.connect_clicked(move |button| {
                if !button.is_sensitive() {
                    return;
                }
                match view.plan_remove(scope, index) {
                    Ok(plan) => state.confirm(button, plan, false, false, Rc::clone(&refresh)),
                    Err(e) => state.coord.toast(issue_text(e, state.loc)),
                }
            });
        }
        row.append(&remove);
        rules_list.append(&row);
    }
    rules_w.append(&rules_list);
}
