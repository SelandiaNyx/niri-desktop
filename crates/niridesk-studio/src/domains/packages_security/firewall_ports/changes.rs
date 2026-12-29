//! Shared confirmation, checked mutation and one-step undo for pkg-ports-rules.
//! State owns only immutable backend snapshots and weak GTK references. Each
//! successful operation supplies its verified inverse. A later external change
//! invalidates the inverse rather than overwriting the administrator's work.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::FirewallBackendKind;
use niridesk_sys::app_store_and_netsec::firewall_ports::{
    FirewallChange, FirewallIssue, FirewallScope, FirewallView,
};

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn issue_text(issue: FirewallIssue, loc: UiLocale) -> &'static str {
    match issue {
        FirewallIssue::Unreadable => tr(
            loc,
            "无法完整读取防火墙、服务或会话状态。请检查读取权限后刷新。",
            "Could not read all firewall, service or session details. Check access and refresh.",
        ),
        FirewallIssue::Conflict => tr(
            loc,
            "防火墙管理器冲突或服务状态不一致。已暂停更改。",
            "Conflicting firewall managers or inconsistent service state. Changes are paused.",
        ),
        FirewallIssue::RemoteAccess => tr(
            loc,
            "检测到远程会话或已启用的 SSH 服务。为避免断开连接，已暂停更改。",
            "A remote session or enabled SSH service was detected. Changes are paused to protect access.",
        ),
        FirewallIssue::Stale => tr(
            loc,
            "防火墙状态已变化，请刷新后重新确认。",
            "Firewall state changed. Refresh and confirm again.",
        ),
        FirewallIssue::Protected => tr(
            loc,
            "有多个活动区域、临时绑定、自定义设置或无法精确还原的规则。已保留原设置。",
            "Multiple active zones, temporary bindings, custom settings or rules that cannot be restored safely are protected. Existing settings were preserved.",
        ),
        FirewallIssue::Invalid => tr(
            loc,
            "请输入 1 到 65535 之间的端口号或连续范围。",
            "Enter a port or ordered range between 1 and 65535.",
        ),
        FirewallIssue::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        FirewallIssue::Denied => tr(
            loc,
            "未获授权或系统授权助手不可用。",
            "Authorization was denied or the helper is unavailable.",
        ),
        FirewallIssue::Failed => tr(
            loc,
            "防火墙命令执行失败。请刷新确认当前设置。",
            "The firewall command failed. Refresh to check the current settings.",
        ),
        FirewallIssue::Unverified => tr(
            loc,
            "无法核实更改结果。请先刷新并核对，避免重复操作。",
            "The change could not be verified. Refresh and check the result before retrying.",
        ),
    }
}

/// The daemon hides its runtime inventory under a separate administrative
/// policy. A temporary grant needs a receipt to undo, not an arbitrary
/// remove button. Keep the selector in step even on a model replacement.
pub(super) fn action_labels(
    kind: FirewallBackendKind,
    scope: Option<&FirewallScope>,
    loc: UiLocale,
) -> Vec<&'static str> {
    let allow = tr(loc, "允许", "Allow");
    match (kind, scope) {
        (FirewallBackendKind::Firewalld, Some(FirewallScope::Permanent(_))) => {
            vec![allow, tr(loc, "移除放行", "Remove Allow")]
        }
        (FirewallBackendKind::Firewalld, _) => vec![tr(loc, "临时放行", "Allow Temporarily")],
        _ => vec![allow, tr(loc, "拒绝", "Deny")],
    }
}

pub(super) fn set_actions(
    action: &gtk4::DropDown,
    scope: &gtk4::DropDown,
    view: &FirewallView,
    loc: UiLocale,
) {
    let labels = action_labels(
        view.backend(),
        view.scopes().nth(scope.selected() as usize),
        loc,
    );
    action.set_model(Some(&gtk4::StringList::new(&labels)));
    action.set_selected(0);
}

pub(super) fn scope_text(scope: &FirewallScope, loc: UiLocale) -> String {
    match scope {
        FirewallScope::Ipv4 => "UFW · IPv4".into(),
        FirewallScope::Ipv6 => "UFW · IPv6".into(),
        FirewallScope::Runtime(zone) => format!("{} · {zone}", tr(loc, "临时", "Runtime")),
        FirewallScope::Permanent(zone) => format!("{} · {zone}", tr(loc, "持久", "Saved")),
    }
}

struct Prompt {
    heading: &'static str,
    body: String,
    details: String,
    accept: &'static str,
}

fn confirmation(
    scope: &FirewallScope,
    target: &str,
    adding: bool,
    allows: bool,
    undo: bool,
    loc: UiLocale,
) -> Prompt {
    let heading = if undo {
        tr(loc, "撤销上一次规则更改？", "Undo the last rule change?")
    } else {
        tr(loc, "更改防火墙规则？", "Change firewall rule?")
    };
    let action = match (adding, allows) {
        (true, true) => tr(loc, "添加入站放行规则", "Add inbound allow rule"),
        (true, false) => tr(loc, "添加入站拒绝规则", "Add inbound deny rule"),
        (false, true) => tr(loc, "删除入站放行规则", "Remove inbound allow rule"),
        (false, false) => tr(loc, "删除入站拒绝规则", "Remove inbound deny rule"),
    };
    let lifetime = match scope {
        FirewallScope::Runtime(_) if target.starts_with("service:") => tr(
            loc,
            "立即更改该区域内这项服务的全部端口和协议，地址族由服务定义。重新加载或重启防火墙后失效。",
            "Changes all ports and protocols for this service in this zone until reload or restart. Address families follow the service definition.",
        ),
        FirewallScope::Permanent(_) if target.starts_with("service:") => tr(
            loc,
            "保存该区域内这项服务的全部端口和协议，地址族由服务定义。下次加载防火墙时生效。",
            "Saves all ports and protocols for this service in this zone for the next firewall load. Address families follow the service definition.",
        ),
        FirewallScope::Runtime(_) => tr(
            loc,
            "立即更改该区域，不限定地址族。重新加载或重启防火墙后失效。",
            "Applies now to this zone without restricting the address family, until a firewall reload or restart.",
        ),
        FirewallScope::Permanent(_) => tr(
            loc,
            "仅保存到该区域，不限定地址族。下次加载防火墙时生效。",
            "Saves to this zone without restricting the address family. Takes effect the next time the firewall loads.",
        ),
        FirewallScope::Ipv4 | FirewallScope::Ipv6 => tr(
            loc,
            "适用于该地址族的所有来源。保存后，已启用的防火墙将立即应用规则。",
            "Applies to all sources in this address family. Saved now and applied immediately if the firewall is active.",
        ),
    };
    let scope = scope_text(scope, loc);
    let target = target.strip_prefix("service:").map_or_else(
        || target.to_owned(),
        |name| format!("{} {name}", tr(loc, "服务", "Service")),
    );
    let risk = if allows == adding {
        tr(
            loc,
            "这可能允许外部设备连接本机。",
            "This may allow other devices to connect.",
        )
    } else {
        tr(
            loc,
            "这可能中断现有连接。",
            "This may interrupt existing connections.",
        )
    };
    let body = format!("{action}\n{lifetime}\n{risk}");
    let details = format!("{target}\n{scope}");
    let accept = if undo {
        tr(loc, "授权撤销", "Undo Change")
    } else {
        tr(loc, "授权更改", "Apply Change")
    };
    Prompt {
        heading,
        body,
        details,
        accept,
    }
}

pub(super) struct RuleActions {
    pub view: RefCell<Option<Arc<FirewallView>>>,
    pub generation: Cell<u64>,
    pub busy: Cell<bool>,
    pub undo: RefCell<Option<FirewallChange>>,
    pub undo_btn: glib::WeakRef<gtk4::Button>,
    pub refresh_btn: glib::WeakRef<gtk4::Button>,
    pub port_entry: glib::WeakRef<gtk4::Entry>,
    pub builder: glib::WeakRef<gtk4::FlowBox>,
    pub rules: glib::WeakRef<gtk4::Box>,
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub loc: UiLocale,
}

impl RuleActions {
    pub fn next_generation(&self) -> u64 {
        let n = self.generation.get().wrapping_add(1);
        self.generation.set(n);
        n
    }

    pub fn confirm(
        self: &Rc<Self>,
        button: &gtk4::Button,
        plan: FirewallChange,
        undo: bool,
        clear_entry: bool,
        refresh: Rc<dyn Fn(bool)>,
    ) {
        if self.busy.get() || self.runtime.read_only_mode {
            return;
        }
        let prompt = confirmation(
            plan.scope(),
            &plan.target(),
            plan.adding(),
            plan.allows(),
            undo,
            self.loc,
        );
        let generation = self.generation.get();
        let state = Rc::clone(self);
        // A zone or service can be user-defined. Keep those values in a
        // selectable plain-text label outside localized dialog prose.
        let details = gtk4::Label::new(Some(&prompt.details));
        details.add_css_class("nd-user-content");
        details.set_selectable(true);
        details.set_wrap(true);
        details.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        let dialog = libadwaita::AlertDialog::builder()
            .heading(prompt.heading)
            .body(prompt.body)
            .extra_child(&details)
            .build();
        dialog.add_response("cancel", tr(self.loc, "取消", "Cancel"));
        dialog.add_response("confirm", prompt.accept);
        dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = button.downgrade();
        dialog.choose(Some(button), gtk4::gio::Cancellable::NONE, move |answer| {
            if answer != "confirm"
                || !weak.upgrade().is_some_and(|b| b.is_mapped())
                || state.busy.get()
            {
                return;
            }
            if generation != state.generation.get()
                || !state
                    .view
                    .borrow()
                    .as_deref()
                    .is_some_and(|view| plan.matches(view))
            {
                state
                    .coord
                    .toast(issue_text(FirewallIssue::Stale, state.loc));
                return;
            }
            state.busy.set(true);
            state.next_generation();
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
            state.coord.spawn_scoped(
                &state.runtime,
                async move { plan.apply().await },
                move |result| {
                    done.busy.set(false);
                    let loc = done.loc;
                    match result {
                        Ok(inverse) => {
                            *done.undo.borrow_mut() = (!undo).then_some(inverse);
                            if clear_entry && let Some(e) = done.port_entry.upgrade() {
                                e.set_text("");
                            }
                            done.coord.toast(if undo {
                                tr(
                                    loc,
                                    "已撤销并核对防火墙规则。",
                                    "Firewall rule restored and verified.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "防火墙规则已更改并核对。",
                                    "Firewall rule changed and verified.",
                                )
                            });
                        }
                        Err(issue) => done.coord.toast(issue_text(issue, loc)),
                    }
                    refresh(false);
                },
            );
        });
    }
}

#[cfg(test)]
mod tests;
