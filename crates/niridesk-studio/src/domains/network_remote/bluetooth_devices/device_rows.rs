//! Each button captures a request from its immutable adapter group. Never
//! infer an operation from a label, list position or global device address.
//! Protected connections and blocked devices explain their restrictions.

use super::{Action, Card, Issue, Request, UiLocale, button, caption, copy, tr};
use gtk4::prelude::*;
use niridesk_sys::{
    BluetoothDeviceInfo,
    dbus_services::bluez::{Adapter, Device},
};

impl Card {
    pub(super) fn wire(&self, button: &gtk4::Button, selection: Result<Request, Issue>) {
        match selection {
            Ok(request) => {
                let card = self.clone();
                button.connect_clicked(move |b| {
                    if b.is_mapped() && b.is_sensitive() {
                        card.prepare(request.clone(), false);
                    }
                });
            }
            Err(why) => {
                button.set_sensitive(false);
                button.set_tooltip_text(Some(copy::issue(self.loc, why)));
            }
        }
    }
}

pub(super) fn details(peer: &BluetoothDeviceInfo, loc: UiLocale) -> gtk4::Box {
    let column = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    let name = if peer.name.is_empty() {
        &peer.address
    } else {
        &peer.name
    };
    let title = caption(name);
    title.add_css_class("nd-user-content");
    title.add_css_class("nd-row-title");
    column.append(&title);
    if name != &peer.address {
        let address = caption(&peer.address);
        address.add_css_class("nd-user-content");
        column.append(&address);
    }
    let state = if peer.connected {
        tr(loc, "已连接", "Connected")
    } else if peer.paired {
        tr(loc, "已配对", "Paired")
    } else {
        tr(loc, "附近设备", "Nearby")
    };
    let mut description = state.to_owned();
    if peer.trusted {
        description.push_str(tr(loc, " · 已信任", " · Trusted"));
    }
    if let Some(battery) = peer.battery_percent.filter(|p| *p <= 100) {
        description.push_str(&format!(" · {battery}%"));
    }
    column.append(&caption(&description));
    column
}

pub(super) fn choices(peer: &BluetoothDeviceInfo) -> Vec<Action> {
    match (peer.paired, peer.connected) {
        (true, false) => vec![
            Action::Connect,
            Action::Trust(!peer.trusted),
            Action::Forget,
        ],
        (true, true) => vec![Action::Disconnect],
        (false, false) => vec![Action::Pair],
        (false, true) => Vec::new(),
    }
}

pub(super) fn build(card: &Card, adapter: &Adapter, device: &Device) -> gtk4::Box {
    let info = device.info();
    let loc = card.loc;
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.add_css_class("nd-row");
    if info.connected {
        row.add_css_class("selected");
    }
    let content = details(info, loc);
    row.append(&content);
    if device.is_blocked() {
        content.append(&caption(copy::issue(loc, Issue::Blocked)));
        return row;
    }
    if !info.paired && info.connected {
        content.append(&caption(copy::issue(loc, Issue::Occupied)));
        return row;
    }
    for action in choices(info) {
        let button = button(copy::title(loc, action));
        let request = adapter.request(Some(device), action);
        if let Err(why @ (Issue::ProtectedInput | Issue::UnknownInput | Issue::ScanFirst)) = request
        {
            content.append(&caption(copy::issue(loc, why)));
        }
        card.wire(&button, request);
        row.append(&button);
    }
    row
}
