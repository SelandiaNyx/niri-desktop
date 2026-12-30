//! Mapped-only views of saved profiles and tunnels. Both cards share the
//! same transaction, one session-local inverse and cross-refresh hooks.
//! Only weak widget handles cross asynchronous boundaries. Never probe a
//! hidden subtab or let an old inventory enable a stale row.

mod actions;
mod confirm;
mod format;
mod row;
#[cfg(test)]
mod tests;
mod view;
#[cfg(test)]
mod widget_tests;

pub(super) use format::issue;

use super::{super::NetSyncHooks, prompt::Prompt};
use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_section_card, set_pointer,
};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::profiles::{Action, Change, Issue, Receipt};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

type WifiReview = dyn Fn(Change) -> bool;

#[derive(Default)]
pub(in crate::domains::network_remote) struct History {
    busy: Cell<bool>,
    revision: Cell<u64>,
    outcome: Cell<Option<Result<(Action, bool), Issue>>>,
    undo: RefCell<Option<Receipt>>,
    wifi_review: RefCell<Option<std::rc::Weak<WifiReview>>>,
}

impl History {
    pub(super) fn review_hotspot(&self, plan: Change) -> bool {
        let handler = self
            .wifi_review
            .borrow()
            .as_ref()
            .and_then(std::rc::Weak::upgrade);
        handler.is_some_and(|show| show(plan))
    }
}

#[derive(Clone)]
struct Card {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    hooks: NetSyncHooks,
    loc: UiLocale,
    prompt: Prompt,
    epoch: Rc<Cell<u64>>,
    can_undo: Rc<Cell<bool>>,
    badge: glib::WeakRef<gtk4::Label>,
    feedback: glib::WeakRef<gtk4::Label>,
    refresh: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    rows: glib::WeakRef<gtk4::Box>,
    kernel: Option<glib::WeakRef<gtk4::Box>>,
}

impl Card {
    fn mapped(&self) -> bool {
        self.refresh.upgrade().is_some_and(|btn| btn.is_mapped())
    }

    fn advance(&self) -> u64 {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        self.prompt.withdraw();
        self.epoch.get()
    }

    fn set_sensitive(&self, ready: bool) {
        let ready = ready && !self.runtime.read_only_mode && !self.hooks.profiles.busy.get();
        if let Some(button) = self.refresh.upgrade() {
            button.set_sensitive(ready)
        }
        if let Some(rows) = self.rows.upgrade() {
            rows.set_sensitive(ready)
        }
        if let Some(button) = self.undo.upgrade() {
            button.set_sensitive(ready && self.can_undo.get())
        }
    }

    fn notice(&self, copy: &str) {
        if let Some(label) = self.feedback.upgrade() {
            label.set_text(copy);
            label.set_visible(!copy.is_empty());
        }
    }
}

pub(in crate::domains::network_remote) fn build_saved_profiles_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    build(runtime, coord, sync_hooks, loc, false)
}

pub(in crate::domains::network_remote) fn build(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &NetSyncHooks,
    loc: UiLocale,
    tunnels: bool,
) -> gtk4::Box {
    let (title, description) = if tunnels {
        (
            tr(loc, "VPN 与 WireGuard 隧道", "VPN & WireGuard Tunnels"),
            tr(
                loc,
                "查看接口状态，审阅隧道连接和断开对流量的影响。接口开启不代表已握手。",
                "Review how connecting or disconnecting affects traffic. An enabled interface does not confirm a handshake.",
            ),
        )
    } else {
        (
            tr(loc, "已保存的网络配置", "Saved Network Profiles"),
            tr(
                loc,
                "分别审阅当前连接和自动连接偏好。保留配置与凭据，两张网络卡片共用一次撤销。",
                "Review current connections and autoconnect separately. Profiles and credentials stay saved. Both network cards share the last undo.",
            ),
        )
    };
    let (card, actions, body) = build_section_card(title, Some(description));
    let badge = gtk4::Label::new(Some(tr(loc, "待检查", "Pending")));
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-tabular");
    actions.append(&badge);
    let undo = gtk4::Button::with_label(tr(loc, "撤销", "Undo"));
    undo.set_visible(false);
    let refresh = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    for btn in [&undo, &refresh] {
        btn.add_css_class("nd-pill-btn");
        set_pointer(btn);
        actions.append(btn);
    }

    let feedback = view::caption("");
    feedback.set_visible(false);
    body.append(&feedback);
    let kernel = tunnels.then(|| {
        body.append(&build_group_label(tr(
            loc,
            "内核 WireGuard 接口",
            "WireGuard Kernel Interfaces",
        )));
        let list = build_list();
        body.append(&list);
        body.append(&build_group_label(tr(
            loc,
            "已保存的隧道配置",
            "Saved Tunnel Profiles",
        )));
        list.downgrade()
    });
    let rows = build_list();
    body.append(&rows);
    let controller = Card {
        loc,
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        epoch: Rc::default(),
        prompt: Prompt::default(),
        can_undo: Rc::default(),
        badge: badge.downgrade(),
        feedback: feedback.downgrade(),
        refresh: refresh.downgrade(),
        undo: undo.downgrade(),
        rows: rows.downgrade(),
        kernel,
    };
    if runtime.read_only_mode {
        controller.set_sensitive(false);
        badge.set_text(tr(loc, "只读预览", "Preview"));
        controller.notice(tr(
            loc,
            "预览不会读取网络配置或接口。",
            "Preview does not read profiles or devices.",
        ));
        return card;
    }
    if !tunnels {
        let owner = controller.clone();
        let handler: Rc<dyn Fn(Change) -> bool> = Rc::new(move |plan| owner.review_hotspot(plan));
        *hooks.profiles.wifi_review.borrow_mut() = Some(Rc::downgrade(&handler));
        card.connect_destroy(move |_| {
            let _keep = &handler;
        });
    }
    let view = controller.clone();
    let dispatch: Rc<dyn Fn()> = Rc::new(move || view.load());
    let slot = if tunnels {
        &hooks.refresh_vpn
    } else {
        &hooks.refresh_profiles
    };
    *slot.borrow_mut() = Some(Rc::downgrade(&dispatch));
    let mapped = dispatch.clone();
    refresh.connect_map(move |_| mapped());
    refresh.connect_clicked(move |_| dispatch());
    let visit = controller.clone();
    refresh.connect_unmap(move |_| {
        visit.advance();
    });
    undo.connect_clicked(move |_| controller.undo());
    card
}
