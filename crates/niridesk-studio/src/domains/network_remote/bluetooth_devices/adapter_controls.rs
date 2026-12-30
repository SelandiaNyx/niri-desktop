//! Render each controller independently without selecting a default. A
//! switch shows the last confirmed power state until a new read-back.
//! On failure destroy stale actions. Never poll or initiate discovery here.

use super::{Action, Card, Issue, button, caption, copy, device_rows, tr};
use crate::domains::{BadgeKind, clear_box_children, set_badge_state, set_pointer};
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BluetoothAdapterInfo,
    dbus_services::bluez::{Adapter, Catalog},
};

pub(super) fn power_control(
    saved: bool,
    loc: UiLocale,
    restriction: Option<Issue>,
    submit: impl Fn() + 'static,
) -> gtk4::Switch {
    let toggle = gtk4::Switch::builder()
        .active(saved)
        .state(saved)
        .valign(gtk4::Align::Center)
        .sensitive(restriction.is_none())
        .build();
    let title = copy::title(loc, Action::Power(!saved));
    toggle.update_property(&[gtk4::accessible::Property::Label(title)]);
    toggle.set_tooltip_text(Some(restriction.map_or(title, |why| copy::issue(loc, why))));
    set_pointer(&toggle);
    toggle.connect_state_set(move |toggle, want| {
        if want == saved {
            return glib::Propagation::Proceed;
        }
        // GTK updates active before state-set. Restore both properties
        // even when the request was disabled or the user cancels.
        toggle.set_active(saved);
        toggle.set_state(saved);
        if toggle.is_mapped() && toggle.is_sensitive() {
            submit();
        }
        glib::Propagation::Stop
    });
    toggle
}

pub(super) fn heading(info: &BluetoothAdapterInfo, loc: UiLocale) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    let text = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    let state = if info.discovering {
        tr(loc, "正在搜索", "Discovering")
    } else if info.powered {
        tr(loc, "已开启", "On")
    } else {
        tr(loc, "已关闭", "Off")
    };
    let title = caption(&format!("{} · {state}", tr(loc, "适配器", "Adapter")));
    title.add_css_class("nd-row-title");
    text.append(&title);
    let id = if info.alias.is_empty() || info.alias == info.address {
        info.address.clone()
    } else {
        format!("{} · {}", info.alias, info.address)
    };
    // Even two controllers with identical public aliases or cloned
    // addresses have distinct controller paths in the same BlueZ owner.
    let id = match info.object_path.rsplit_once('/') {
        Some((_, controller)) => format!("{id} · {controller}"),
        None => id,
    };
    let value = caption(&id);
    value.add_css_class("nd-user-content");
    text.append(&value);
    row.append(&text);
    row
}

impl Card {
    pub(super) fn render(&self, result: Result<Catalog, Issue>) {
        let Some((rows, badge)) = self.rows.upgrade().zip(self.badge.upgrade()) else {
            return;
        };
        clear_box_children(&rows);
        self.outcome();
        self.sensitive(true);
        let loc = self.loc;
        if let Some(undo) = self.undo.upgrade() {
            let mut slot = self.state.undo.borrow_mut();
            // Withhold an undo while the daemon is unreachable. Once
            // identity or state positively differs, discard the receipt.
            if let Ok(data) = &result
                && slot.as_ref().is_some_and(|old| old.validate(data).is_err())
            {
                slot.take();
            }
            undo.set_visible(slot.is_some() && result.is_ok());
        }
        let data = match result {
            Ok(data) => data,
            Err(issue) => {
                set_badge_state(&badge, BadgeKind::Warn, tr(loc, "暂不可用", "Unavailable"));
                rows.append(&caption(copy::issue(loc, issue)));
                return;
            }
        };
        if data.incomplete() {
            set_badge_state(&badge, BadgeKind::Warn, tr(loc, "信息不完整", "Partial"));
            rows.append(&caption(copy::issue(loc, Issue::Incomplete)));
        } else if data.adapters().is_empty() {
            set_badge_state(
                &badge,
                BadgeKind::Neutral,
                tr(loc, "无适配器", "No adapter"),
            );
            rows.append(&caption(tr(
                loc,
                "未检测到蓝牙适配器。连接后请刷新。",
                "No Bluetooth adapter detected. Refresh after attaching one.",
            )));
        } else {
            let count = data.adapters().len();
            let active = data.adapters().iter().filter(|a| a.info().powered).count();
            set_badge_state(
                &badge,
                if active > 0 {
                    BadgeKind::Ok
                } else {
                    BadgeKind::Neutral
                },
                &format!("{} · {active}/{count}", tr(loc, "已开启", "On")),
            );
        }
        for adapter in data.adapters() {
            self.group(&rows, adapter);
        }
    }

    fn group(&self, rows: &gtk4::Box, adapter: &Adapter) {
        let loc = self.loc;
        let info = adapter.info();
        let row = heading(info, loc);
        let power = adapter.request(None, Action::Power(!info.powered));
        let why = power.as_ref().err().copied();
        let card = self.clone();
        let switch = power_control(info.powered, loc, why, move || {
            if let Ok(request) = &power {
                card.prepare(request.clone(), false);
            }
        });
        row.append(&switch);
        let search = button(copy::title(loc, Action::Scan));
        self.wire(&search, adapter.request(None, Action::Scan));
        row.append(&search);
        rows.append(&row);
        if let Some(problem) = why {
            rows.append(&caption(copy::issue(loc, problem)));
        }
        let mut shown = false;
        for device in adapter.devices() {
            if device.info().paired || device.info().connected || device.discovered() {
                shown = true;
                rows.append(&device_rows::build(self, adapter, device));
            }
        }
        if !shown && info.powered && why.is_none() {
            rows.append(&caption(tr(
                loc,
                "没有可用的设备。让外设进入配对模式后再搜索。",
                "No devices available. Put your device in pairing mode and search again.",
            )));
        }
    }
}
