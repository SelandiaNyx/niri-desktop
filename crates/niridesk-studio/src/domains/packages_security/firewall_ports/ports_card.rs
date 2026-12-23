//! Card `"pkg-ports-rules"` shell, listening ports renderer, and add-rule action wiring for
//! `packages_security::firewall_ports`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FirewallBackendKind, ListeningPortInfo, SystemOpsError, apply_firewall_port_rule_via_polkit,
};

use super::super::shared::{AppControlShared, DomainSyncHooks, confirm_suggested_action};
use super::helpers::{
    format_listening_endpoint, format_ports_exposure_badges, format_process_owner,
    parse_firewall_port_input, sort_listening_ports,
};
use super::ports_rules_refresh::{PortsRulesUi, build_rules_refresh_fn};
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, configure_ellipsize,
    confirm_destructive, make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) fn build_ports_rules_card(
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
    super::super::shared::set_flow_children_unfocusable(&builder_row);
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


    let (render_rules_slot, refresh_all_fn) = build_rules_refresh_fn(
        PortsRulesUi {
            shared,
            hooks,
            refresh_btn: &refresh_btn,
            fw_backend_badge: &fw_backend_badge,
            fw_state_badge: &fw_state_badge,
            port_entry: &port_entry,
            proto_dd: &proto_dd,
            action_dd: &action_dd,
            add_rule_btn: &add_rule_btn,
            rules_list_box: &rules_list_box,
            current_backend: &current_backend,
            rules_busy: &rules_busy,
            render_ports: &render_ports,
        },
        runtime,
        coord,
        loc,
    );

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
