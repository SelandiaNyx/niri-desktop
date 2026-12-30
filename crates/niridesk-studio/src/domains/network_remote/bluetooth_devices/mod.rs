//! Native net-bluetooth card. Every control belongs to a specific radio.
//! Only mapped, non-preview visits request a passive inventory. Discovery
//! and changes require a separate, one-shot review. The battery extension
//! has its own transaction and remains independent of runtime controls.

mod actions;
mod adapter_controls;
mod bluez_experimental;
mod confirm;
mod copy;
mod device_rows;
#[cfg(test)]
mod tests;

use crate::domains::{DomainCoordinator, build_list, build_section_card, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::dbus_services::bluez::{Action, Issue, Request, Stop};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Default)]
struct State {
    epoch: Cell<u64>,
    busy: Cell<bool>,
    prompt: confirm::Prompt,
    undo: RefCell<Option<Request>>,
    scan: RefCell<Option<Stop>>,
    outcome: Cell<Option<Result<(Action, bool), Issue>>>,
}

/// Widget handlers retain the controller. It may never own those same
/// widgets or a dialog that indirectly keeps their window open.
#[derive(Clone)]
struct Card {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    state: Rc<State>,
    refresh: glib::WeakRef<gtk4::Button>,
    stop: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    rows: glib::WeakRef<gtk4::Box>,
    feedback: glib::WeakRef<gtk4::Label>,
    badge: glib::WeakRef<gtk4::Label>,
}

impl Card {
    fn mapped(&self) -> bool {
        !self.runtime.read_only_mode && self.refresh.upgrade().is_some_and(|b| b.is_mapped())
    }

    fn current(&self, epoch: u64) -> bool {
        self.mapped() && self.state.epoch.get() == epoch
    }

    fn advance(&self) -> u64 {
        self.state.epoch.set(self.state.epoch.get().wrapping_add(1));
        self.state.prompt.withdraw();
        self.state.epoch.get()
    }

    fn sensitive(&self, yes: bool) {
        let ready = yes && !self.runtime.read_only_mode && !self.state.busy.get();
        if let Some(list) = self.rows.upgrade() {
            list.set_sensitive(ready);
        }
        for b in [&self.refresh, &self.undo]
            .into_iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            b.set_sensitive(ready);
        }
    }

    fn notice(&self, message: &str) {
        if let Some(label) = self.feedback.upgrade() {
            label.set_text(message);
            label.set_visible(!message.is_empty());
        }
    }

    fn stop_search(&self) {
        if let Some(stop) = self.state.scan.borrow_mut().take() {
            stop.stop();
            if let Some(b) = self.stop.upgrade() {
                b.set_sensitive(false);
            }
            self.notice(tr(self.loc, "正在停止搜索…", "Stopping discovery…"));
        }
    }
}

fn button(text: &str) -> gtk4::Button {
    let action = gtk4::Button::with_label(text);
    action.add_css_class("nd-pill-btn");
    action.set_valign(gtk4::Align::Center);
    set_pointer(&action);
    action
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.add_css_class("nd-caption");
    label
}

pub(super) fn build_bluetooth_card(
    runtime: &StudioRuntime,
    _initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "蓝牙设备与电量", "Bluetooth Devices & Battery"),
        Some(tr(
            loc,
            "按适配器管理外设。刷新只读取状态，搜索附近设备需手动开启。",
            "Manage devices by adapter. Refresh reads status only. Start discovery to find nearby devices.",
        )),
    );
    let badge = gtk4::Label::new(Some(tr(loc, "待检查", "Pending")));
    badge.add_css_class("nd-badge");
    actions.append(&badge);
    let undo = button(tr(loc, "撤销", "Undo"));
    let stop = button(tr(loc, "停止搜索", "Stop discovery"));
    for b in [&undo, &stop] {
        b.set_visible(false);
        actions.append(b);
    }
    let refresh = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh.add_css_class("nd-icon-btn");
    let tip = tr(loc, "刷新蓝牙状态", "Refresh Bluetooth status");
    refresh.set_tooltip_text(Some(tip));
    refresh.update_property(&[gtk4::accessible::Property::Label(tip)]);
    set_pointer(&refresh);
    actions.append(&refresh);

    body.append(&bluez_experimental::battery_link(coord, loc));
    let feedback = caption("");
    feedback.set_visible(false);
    body.append(&feedback);
    let rows = build_list();
    body.append(&rows);
    body.append(&bluez_experimental::build(runtime, coord, loc));
    let view = Card {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        state: Rc::default(),
        refresh: refresh.downgrade(),
        stop: stop.downgrade(),
        undo: undo.downgrade(),
        rows: rows.downgrade(),
        feedback: feedback.downgrade(),
        badge: badge.downgrade(),
    };
    view.sensitive(false);
    if runtime.read_only_mode {
        badge.set_text(tr(loc, "只读预览", "Preview"));
        view.notice(tr(
            loc,
            "预览不会读取或更改蓝牙设备。",
            "Preview does not read or change Bluetooth devices.",
        ));
        return card;
    }

    let on_map = view.clone();
    refresh.connect_map(move |_| on_map.load());
    let off = view.clone();
    refresh.connect_unmap(move |_| {
        off.advance();
        off.stop_search();
    });
    let closing = view.clone();
    card.connect_destroy(move |_| {
        closing.advance();
        closing.stop_search();
    });
    let reload = view.clone();
    refresh.connect_clicked(move |_| reload.load());
    let cancel = view.clone();
    stop.connect_clicked(move |_| cancel.stop_search());
    undo.connect_clicked(move |_| {
        let inverse = view.state.undo.borrow().clone();
        if let Some(request) = inverse {
            view.prepare(request, true);
        }
    });
    card
}
