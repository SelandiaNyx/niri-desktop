//! Card `"pkg-ports-rules"` facade — assembles listening ports section, firewall rule builder,
//! async refresh hook wiring, and destroy-time cycle cleanup.
//!
//! - **Owns**:
//!   - `mod.rs`: Thin `build_ports_rules_card` entry point and cross-card hook lifecycle.
//!   - `ports_renderer.rs`: Section A widgets and weak-ref listening ports list renderer.
//!   - `rule_builder.rs`: Section B header, inline rule builder, and Polkit add-rule wiring.
//!   - `sanitize.rs`: Whitespace-first bounded Bidi/control sanitizer and pure copy helpers.
//!   - `tests.rs`: Focused unit tests for sanitization, formatters, and single-language copy.
//! - **Does NOT own**: Async ports/rules probe loop or rule delete rows (`ports_rules_refresh/`),
//!   security toggle card (`security_card/`), or shared port validation (`helpers.rs`).
//! - **Safety & degradation**:
//!   - All widget captures inside closures use `glib::WeakRef` to prevent GTK reference cycles.
//!   - `ports_card.connect_destroy` clears `render_rules_slot` and `hooks.refresh_ports_rules`.
//!   - Initial probe runs asynchronously via `refresh_all_fn(false)` without blocking startup.

mod ports_renderer;
mod rule_builder;
mod sanitize;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use self::ports_renderer::{build_listening_ports_section, build_ports_renderer};
use self::rule_builder::{build_rule_builder_section, wire_add_rule_actions};
use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::changes::RuleActions;
use super::ports_rules_refresh::{PortsRulesUi, build_rules_refresh_fn};
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) fn build_ports_rules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (ports_card, ports_actions, ports_body) = build_section_card(
        tr(
            loc,
            "监听端口与防火墙规则",
            "Listening Ports & Firewall Rules",
        ),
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

    let ports_list_box = build_listening_ports_section(&ports_body, loc);
    let rb = build_rule_builder_section(&ports_body, runtime.read_only_mode, loc);

    // Preview must not inspect the real machine's sockets or service state.
    if runtime.read_only_mode {
        refresh_btn.set_sensitive(false);
        rb.fw_state_badge
            .set_text(tr(loc, "只读预览", "Read-only preview"));
        rb.builder.set_sensitive(false);
        return ports_card;
    }

    let actions = Rc::new(RuleActions {
        view: RefCell::new(None),
        generation: Cell::new(0),
        busy: Cell::new(false),
        undo: RefCell::new(None),
        undo_btn: rb.undo_btn.downgrade(),
        refresh_btn: refresh_btn.downgrade(),
        port_entry: rb.port_entry.downgrade(),
        builder: rb.builder.downgrade(),
        rules: rb.rules_list_box.downgrade(),
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
    });

    let render_ports = build_ports_renderer(&ports_list_box, &pub_badge, &loop_badge, loc);

    let (render_rules_slot, refresh_all_fn) = build_rules_refresh_fn(PortsRulesUi {
        shared,
        hooks,
        fw_backend_badge: &rb.fw_backend_badge,
        fw_state_badge: &rb.fw_state_badge,
        scope_dd: &rb.scope_dd,
        action_dd: &rb.action_dd,
        actions: &actions,
        render_ports: &render_ports,
    });

    // Clear self-referencing slot & cross-card hook on destroy to avoid strong Rc cycles.
    {
        let rr_clear = Rc::clone(&render_rules_slot);
        let hook_clear = Rc::clone(&hooks.refresh_ports_rules);
        ports_card.connect_destroy(move |_| {
            rr_clear.borrow_mut().take();
            hook_clear.borrow_mut().take();
        });
    }

    // Register cross-card refresh hook (triggered when Card 1 toggles host firewall).
    {
        let ref_all = Rc::clone(&refresh_all_fn);
        *hooks.refresh_ports_rules.borrow_mut() = Some(Rc::new(move || ref_all(false)));
    }

    // Wire Refresh button.
    {
        let ref_all = Rc::clone(&refresh_all_fn);
        refresh_btn.connect_clicked(move |_| ref_all(true));
    }

    wire_add_rule_actions(&rb, &actions, Rc::clone(&refresh_all_fn));

    // The package page contains several independent sub-tabs. Only the
    // visible one may request a socket inventory.
    ports_card.connect_map(move |_| refresh_all_fn(false));

    ports_card
}
