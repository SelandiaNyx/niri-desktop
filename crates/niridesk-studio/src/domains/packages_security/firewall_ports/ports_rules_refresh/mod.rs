//! Nonblocking listening-port and firewall refresh for pkg-ports-rules.
//! A generation belongs to one probe or mutation. Late probes cannot revive
//! stale buttons. Missing tools, partial reads and an empty scope are distinct.
//! Rule execution and its verified inverse live in the shared action controller.

mod empty_and_install;
mod rule_rows;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use self::empty_and_install::{
    append_empty_rules_section, append_missing_backend_section, firewall_state_badge_spec,
};
use self::rule_rows::append_active_rule_rows;
use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::changes::{RuleActions, issue_text, scope_text};
use super::helpers::firewall_backend_badge_text;
use crate::domains::clear_box_children;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::app_store_and_netsec::firewall_ports::{FirewallView, probe_firewall_view};
use niridesk_sys::{FirewallBackendKind, ListeningPortInfo, probe_listening_ports};

pub(super) type RulesRenderSlot = Rc<RefCell<Option<Rc<dyn Fn(FirewallView)>>>>;

pub(super) struct PortsRulesUi<'a> {
    pub shared: &'a AppControlShared,
    pub hooks: &'a DomainSyncHooks,
    pub fw_backend_badge: &'a gtk4::Label,
    pub fw_state_badge: &'a gtk4::Label,
    pub scope_dd: &'a gtk4::DropDown,
    pub action_dd: &'a gtk4::DropDown,
    pub actions: &'a Rc<RuleActions>,
    pub render_ports: &'a Rc<dyn Fn(Vec<ListeningPortInfo>)>,
}

pub(super) fn build_rules_refresh_fn(ui: PortsRulesUi<'_>) -> (RulesRenderSlot, Rc<dyn Fn(bool)>) {
    let render: RulesRenderSlot = Rc::new(RefCell::new(None));
    let refresh: Rc<dyn Fn(bool)> = {
        let state = Rc::clone(ui.actions);
        let ports = Rc::clone(ui.render_ports);
        let render_weak = Rc::downgrade(&render);
        Rc::new(move |show_toast| {
            if state.busy.get()
                || state.runtime.read_only_mode
                || !state.refresh_btn.upgrade().is_some_and(|b| b.is_mapped())
            {
                return;
            }
            let generation = state.next_generation();
            if let Some(b) = state.refresh_btn.upgrade() {
                b.set_sensitive(false);
            }
            if let Some(b) = state.builder.upgrade() {
                b.set_sensitive(false);
            }
            if let Some(b) = state.rules.upgrade() {
                b.set_sensitive(false);
            }
            let done = Rc::clone(&state);
            let ports = Rc::clone(&ports);
            let render_done = render_weak.clone();
            state.coord.spawn_scoped(
                &state.runtime,
                async move { tokio::join!(probe_listening_ports(), probe_firewall_view()) },
                move |(list, view)| {
                    if done.generation.get() != generation || done.busy.get() {
                        return;
                    }
                    if let Some(b) = done.refresh_btn.upgrade() {
                        b.set_sensitive(true);
                    }
                    ports(list);
                    let issue = view.issue();
                    if let Some(draw) = render_done.upgrade().and_then(|s| s.borrow().clone()) {
                        draw(view);
                    }
                    if show_toast {
                        done.coord.toast(issue.map_or_else(
                            || {
                                tr(
                                    done.loc,
                                    "已刷新监听端口与防火墙规则。",
                                    "Listening ports and firewall rules refreshed.",
                                )
                            },
                            |e| issue_text(e, done.loc),
                        ));
                    }
                },
            );
        })
    };
    let backend_badge = ui.fw_backend_badge.downgrade();
    let state_badge = ui.fw_state_badge.downgrade();
    let scope_dd = ui.scope_dd.downgrade();
    let action_dd = ui.action_dd.downgrade();
    let shared = ui.shared.clone();
    let hooks = ui.hooks.clone();
    let state = Rc::clone(ui.actions);
    let loc = state.loc;
    let probe = Rc::clone(&refresh);
    *render.borrow_mut() = Some(Rc::new(move |view| {
        let (
            Some(rules),
            Some(backend_badge),
            Some(badge),
            Some(scope),
            Some(action),
            Some(builder),
        ) = (
            state.rules.upgrade(),
            backend_badge.upgrade(),
            state_badge.upgrade(),
            scope_dd.upgrade(),
            action_dd.upgrade(),
            state.builder.upgrade(),
        )
        else {
            return;
        };
        let view = Arc::new(view);
        let old = state.view.replace(Some(view.clone()));
        let backend = view.backend();
        let issue = view.issue();
        let missing = backend == FirewallBackendKind::None;
        backend_badge.set_text(if missing && issue.is_some() {
            tr(loc, "探测失败", "Probe failed")
        } else {
            firewall_backend_badge_text(backend, loc)
        });
        badge.remove_css_class("nd-badge-ok");
        badge.remove_css_class("nd-badge-warn");
        let (label, class) = if issue.is_some() {
            (tr(loc, "只读", "Read-only"), Some("nd-badge-warn"))
        } else {
            firewall_state_badge_spec(backend, view.active(), loc)
        };
        badge.set_text(label);
        if let Some(class) = class {
            badge.add_css_class(class);
        }
        let editable = !state.runtime.read_only_mode && !missing && issue.is_none();
        builder.set_sensitive(editable);
        rules.set_sensitive(true);

        if old
            .as_ref()
            .is_none_or(|prev| !prev.scopes().eq(view.scopes()))
        {
            let labels: Vec<_> = view
                .scopes()
                .map(|s| empty_and_install::sanitize_rule_display_text(&scope_text(s, loc), 32))
                .collect();
            let labels: Vec<_> = labels.iter().map(String::as_str).collect();
            scope.set_model(Some(&gtk4::StringList::new(&labels)));
            if !labels.is_empty() {
                scope.set_selected(0);
            }
        }
        if old
            .as_ref()
            .is_none_or(|prev| prev.backend() != backend || !prev.scopes().eq(view.scopes()))
        {
            super::changes::set_actions(&action, &scope, &view, loc);
        }

        // A transient permission failure disables undo. Only an authoritative
        // changed snapshot discards it, so a successful re-read can recover.
        if issue.is_none()
            && state
                .undo
                .borrow()
                .as_ref()
                .is_some_and(|p| !p.matches(&view))
        {
            state.undo.borrow_mut().take();
        }
        if let Some(undo) = state.undo_btn.upgrade() {
            undo.set_visible(state.undo.borrow().is_some());
            undo.set_sensitive(editable);
        }
        clear_box_children(&rules);
        if let Some(issue) = issue {
            let why = gtk4::Label::new(Some(issue_text(issue, loc)));
            why.add_css_class("nd-caption");
            why.set_wrap(true);
            why.set_xalign(0.0);
            rules.append(&why);
        } else if missing {
            append_missing_backend_section(
                &rules,
                &state.runtime,
                &state.coord,
                &shared,
                &hooks,
                loc,
            );
            return;
        }

        if backend == FirewallBackendKind::Firewalld && view.active() && issue.is_none() {
            let notice = gtk4::Label::new(Some(tr(
                loc,
                "这里只列出已保存的规则。临时放行会在授权后核对，可撤销最近一次更改。重新加载或重启防火墙后，临时规则失效。",
                "Only saved rules are listed. Temporary access is checked after authorization. You can undo the last change. Reloading or restarting the firewall clears temporary rules.",
            )));
            notice.set_xalign(0.0);
            notice.set_wrap(true);
            notice.add_css_class("nd-caption");
            rules.append(&notice);
        }
        let mut any = false;
        for (index, scope) in view.scopes().enumerate() {
            if view.rows(index).is_empty() {
                continue;
            }
            any = true;
            let title = gtk4::Label::new(Some(&scope_text(scope, loc)));
            title.add_css_class("nd-group-label");
            title.add_css_class("nd-user-content");
            title.set_xalign(0.0);
            title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            rules.append(&title);
            append_active_rule_rows(&rules, &state, &view, index, &probe);
        }
        if !any && issue.is_none() {
            append_empty_rules_section(&rules, backend, view.active(), loc);
        }
    }));
    (render, refresh)
}
