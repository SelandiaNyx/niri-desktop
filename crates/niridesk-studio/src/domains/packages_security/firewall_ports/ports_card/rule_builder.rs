//! Rule entry, family/zone selector, confirmation and last-change undo.
//! Only typed plans from the most recent read can reach the shared controller.
//! GTK signal closures hold weak widget references and perform no blocking I/O.

use super::super::changes::{RuleActions, issue_text};
use super::super::helpers::parse_firewall_range_input;
use crate::domains::packages_security::shared::set_flow_children_unfocusable;
use crate::domains::set_pointer;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::rc::Rc;

pub(super) struct RuleBuilderSection {
    pub(super) builder: gtk4::FlowBox,
    pub(super) scope_dd: gtk4::DropDown,
    pub(super) undo_btn: gtk4::Button,
    pub(super) fw_backend_badge: gtk4::Label,
    pub(super) fw_state_badge: gtk4::Label,
    pub(super) port_entry: gtk4::Entry,
    pub(super) proto_dd: gtk4::DropDown,
    pub(super) action_dd: gtk4::DropDown,
    pub(super) add_rule_btn: gtk4::Button,
    pub(super) rules_list_box: gtk4::Box,
}

pub(super) fn build_rule_builder_section(
    ports_body: &gtk4::Box,
    read_only_mode: bool,
    loc: UiLocale,
) -> RuleBuilderSection {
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

    // Inline rule builder row (wraps gracefully on narrow widths / `en_US`).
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
        .placeholder_text(tr(loc, "端口或范围（80-90）", "Port or range (80-90)"))
        .width_chars(12)
        .hexpand(true)
        .build();
    port_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "目标端口或范围",
        "Target port or range",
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

    let add_rule_btn = gtk4::Button::with_label(tr(loc, "应用规则", "Apply Rule"));
    add_rule_btn.add_css_class("nd-action-primary");
    set_pointer(&add_rule_btn);

    if read_only_mode {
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

    let scope_dd = gtk4::DropDown::from_strings(&[tr(loc, "作用范围", "Scope")]);
    scope_dd.add_css_class("nd-user-content");
    scope_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "作用范围",
        "Rule scope",
    ))]);
    set_pointer(&scope_dd);
    let undo_btn = gtk4::Button::with_label(tr(loc, "撤销上次更改", "Undo Last Change"));
    undo_btn.set_visible(false);
    set_pointer(&undo_btn);
    builder_row.set_sensitive(false);
    builder_row.insert(&scope_dd, -1);
    builder_row.insert(&port_entry, -1);
    builder_row.insert(&proto_dd, -1);
    builder_row.insert(&action_dd, -1);
    builder_row.insert(&add_rule_btn, -1);
    builder_row.insert(&undo_btn, -1);
    set_flow_children_unfocusable(&builder_row);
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

    RuleBuilderSection {
        builder: builder_row,
        scope_dd,
        undo_btn,
        fw_backend_badge,
        fw_state_badge,
        port_entry,
        proto_dd,
        action_dd,
        add_rule_btn,
        rules_list_box,
    }
}

pub(super) fn wire_add_rule_actions(
    widgets: &RuleBuilderSection,
    actions: &Rc<RuleActions>,
    refresh: Rc<dyn Fn(bool)>,
) {
    let select_action = widgets.action_dd.downgrade();
    let select_state = Rc::downgrade(actions);
    widgets.scope_dd.connect_selected_notify(move |scope| {
        if let (Some(action), Some(state)) = (select_action.upgrade(), select_state.upgrade())
            && let Some(view) = state.view.borrow().as_ref()
        {
            super::super::changes::set_actions(&action, scope, view, state.loc);
        }
    });
    let scope = widgets.scope_dd.downgrade();
    let protocol = widgets.proto_dd.downgrade();
    let action = widgets.action_dd.downgrade();
    let state = Rc::clone(actions);
    let refresh_rule = Rc::clone(&refresh);
    widgets.add_rule_btn.connect_clicked(move |button| {
        let (Some(entry), Some(scope), Some(proto), Some(action)) = (
            state.port_entry.upgrade(),
            scope.upgrade(),
            protocol.upgrade(),
            action.upgrade(),
        ) else {
            return;
        };
        if !button.is_sensitive() || state.busy.get() || state.runtime.read_only_mode {
            return;
        }
        let Some(view) = state.view.borrow().clone() else {
            return;
        };
        let (first, last) = match parse_firewall_range_input(&entry.text()) {
            Ok(p) => p,
            Err(issue) => {
                state.coord.toast(issue.localized_message(state.loc));
                return;
            }
        };
        let proto = match proto.selected() {
            0 => "tcp",
            1 => "udp",
            _ => return,
        };
        let allow = match action.selected() {
            0 => true,
            1 => false,
            _ => return,
        };
        match view.plan_port(scope.selected() as usize, first, last, proto, allow) {
            Ok(plan) => state.confirm(button, plan, false, true, Rc::clone(&refresh_rule)),
            Err(issue) => state.coord.toast(issue_text(issue, state.loc)),
        }
    });
    let add = widgets.add_rule_btn.downgrade();
    widgets.port_entry.connect_activate(move |_| {
        if let Some(b) = add.upgrade()
            && b.is_sensitive()
        {
            b.emit_clicked();
        }
    });
    let state = Rc::clone(actions);
    widgets.undo_btn.connect_clicked(move |button| {
        if let Some(undo) = state.undo.borrow().clone() {
            state.confirm(button, undo, true, false, Rc::clone(&refresh));
        }
    });
}
