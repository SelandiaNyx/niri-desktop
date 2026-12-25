//! Section B of `"pkg-ports-rules"` — visual firewall rule builder UI and Polkit add-rule
//! action wiring for `packages_security::firewall_ports::ports_card`.
//!
//! - **Owns**:
//!   - `RuleBuilderSection`: Owned widget handles returned by `build_rule_builder_section`.
//!   - `build_rule_builder_section`: Header badges, wrapping `FlowBox` rule builder, `read_only_mode`
//!     inhibit state/tooltips, and initial rules loading inset.
//!   - `wire_add_rule_actions`: Click & Enter-key submit handlers with confirmation dialogs and
//!     scoped Polkit execution.
//! - **Does NOT own**: Live listening ports (`ports_renderer.rs`) or rule delete rows
//!   (`ports_rules_refresh/`).
//! - **Safety & degradation**:
//!   - Every captured widget in signal/async closures uses `glib::WeakRef`.
//!   - `read_only_mode` disables all mutation controls and short-circuits submission.
//!   - Raw parsed `port: u16`, static `proto` (`"tcp"` / `"udp"`), and `allow: bool` are sent
//!     directly to `apply_firewall_port_rule_via_polkit`; error toasts are Bidi-sanitized.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FirewallBackendKind, apply_firewall_port_rule_via_polkit};

use super::sanitize::{rule_apply_error_toast, rule_apply_success_toast, rule_confirm_copy};
use crate::domains::packages_security::firewall_ports::helpers::parse_firewall_port_input;
use crate::domains::packages_security::shared::{
    confirm_suggested_action, set_flow_children_unfocusable,
};
use crate::domains::{DomainCoordinator, confirm_destructive, set_pointer};
use crate::runtime::StudioRuntime;

pub(super) struct RuleBuilderSection {
    pub(super) fw_backend_badge: gtk4::Label,
    pub(super) fw_state_badge: gtk4::Label,
    pub(super) port_entry: gtk4::Entry,
    pub(super) proto_dd: gtk4::DropDown,
    pub(super) action_dd: gtk4::DropDown,
    pub(super) add_rule_btn: gtk4::Button,
    pub(super) rules_list_box: gtk4::Box,
}

pub(super) struct RuleBuilderWidgets<'a> {
    pub(super) port_entry: &'a gtk4::Entry,
    pub(super) proto_dd: &'a gtk4::DropDown,
    pub(super) action_dd: &'a gtk4::DropDown,
    pub(super) add_rule_btn: &'a gtk4::Button,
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

    builder_row.insert(&port_entry, -1);
    builder_row.insert(&proto_dd, -1);
    builder_row.insert(&action_dd, -1);
    builder_row.insert(&add_rule_btn, -1);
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
    widgets: RuleBuilderWidgets<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    current_backend: Rc<RefCell<FirewallBackendKind>>,
    rules_busy: Rc<Cell<bool>>,
    refresh_all_fn: Rc<dyn Fn(bool)>,
    loc: UiLocale,
) {
    let submit_rule: Rc<dyn Fn(&gtk4::Button)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let p_entry = widgets.port_entry.downgrade();
        let pr_dd = widgets.proto_dd.downgrade();
        let ac_dd = widgets.action_dd.downgrade();
        let bk_slot = current_backend;
        let busy_slot = rules_busy;
        let ref_all = refresh_all_fn;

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
            let (heading, body, accept) =
                rule_confirm_copy(allow, backend, port, &proto_upper, loc);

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

                // Raw validated port/proto/allow are passed verbatim to Polkit.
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
                                let msg = rule_apply_success_toast(allow, port, &proto_upper, loc);
                                coord_done.toast(&msg);
                                ref_done(false);
                            }
                            Err(err) => {
                                let msg = rule_apply_error_toast(&err, loc);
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
        widgets.add_rule_btn.connect_clicked(move |btn| sub(btn));
    }
    {
        let sub = Rc::clone(&submit_rule);
        let btn_weak = widgets.add_rule_btn.downgrade();
        widgets.port_entry.connect_activate(move |_| {
            if let Some(btn) = btn_weak.upgrade() {
                sub(&btn);
            }
        });
    }
}
