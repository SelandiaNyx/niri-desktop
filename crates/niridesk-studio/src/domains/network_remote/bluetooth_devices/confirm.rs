//! A dialog holds only a one-shot executable change, never a locator for
//! re-resolving a peer. Identity is rendered as plain text. A dismissed
//! or superseded review cannot be reactivated by a delayed response.

use super::{Action, Request, UiLocale, caption, copy, tr};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_sys::{BluetoothAdapterInfo, BluetoothDeviceInfo};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
pub(super) struct Prompt(Rc<RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>>);

impl Prompt {
    pub(super) fn withdraw(&self) {
        let dialog = self.0.borrow_mut().take().and_then(|d| d.upgrade());
        if let Some(dialog) = dialog
            && dialog.is_mapped()
        {
            dialog.force_close();
        }
    }

    pub(super) fn bind(
        &self,
        dialog: &libadwaita::AlertDialog,
        callback: impl FnOnce(&str) + 'static,
    ) {
        self.withdraw();
        *self.0.borrow_mut() = Some(dialog.downgrade());
        let weak = Rc::downgrade(&self.0);
        let callback = RefCell::new(Some(callback));
        dialog.connect_response(None, move |dialog, response| {
            let Some(callback) = callback.borrow_mut().take() else {
                return;
            };
            let Some(slot) = weak.upgrade() else { return };
            let current = slot.borrow().as_ref().and_then(glib::WeakRef::upgrade);
            if current.as_ref() == Some(dialog) {
                slot.borrow_mut().take();
                callback(response);
            }
        });
    }
}

pub(super) struct Details<'a> {
    pub(super) adapter: &'a BluetoothAdapterInfo,
    pub(super) device: Option<&'a BluetoothDeviceInfo>,
    pub(super) action: Action,
    pub(super) input: bool,
}

impl<'a> From<&'a Request> for Details<'a> {
    fn from(request: &'a Request) -> Self {
        Self {
            adapter: request.adapter(),
            device: request.device().map(|d| d.info()),
            input: request.device().is_some_and(|d| d.is_input()),
            action: request.action(),
        }
    }
}

pub(super) struct Consent(Option<glib::WeakRef<gtk4::CheckButton>>);

impl Consent {
    pub(super) fn ready(&self) -> bool {
        self.0
            .as_ref()
            .is_none_or(|b| b.upgrade().is_some_and(|check| check.is_active()))
    }
}

fn identity(extra: &gtk4::Box, label: &str, name: &str, mac: &str) {
    extra.append(&caption(label));
    let value = caption(if name.is_empty() { mac } else { name });
    value.add_css_class("nd-user-content");
    extra.append(&value);
    if !name.is_empty() && name != mac {
        let address = caption(mac);
        address.add_css_class("nd-user-content");
        extra.append(&address);
    }
}

impl Details<'_> {
    pub(super) fn dialog(&self, loc: UiLocale, undo: bool) -> (libadwaita::AlertDialog, Consent) {
        let action = self.action;
        let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        identity(
            &extra,
            tr(loc, "适配器", "Adapter"),
            &self.adapter.alias,
            &self.adapter.address,
        );
        if let Some((_, controller)) = self.adapter.object_path.rsplit_once('/') {
            let index = caption(controller);
            index.add_css_class("nd-user-content");
            extra.append(&index);
        }
        if let Some(peer) = self.device {
            identity(&extra, tr(loc, "设备", "Device"), &peer.name, &peer.address);
        }
        if self.input && matches!(action, Action::Forget | Action::Trust(false)) {
            extra.append(&caption(tr(
                loc,
                "这是输入设备，请先确认有其他可用的键盘或指针设备。",
                "This is an input device. Make sure another keyboard or pointer is available.",
            )));
        }
        let heading = if undo {
            tr(loc, "撤销上次更改", "Undo last change").to_string()
        } else {
            copy::title(loc, action).to_string()
        };
        let dialog = libadwaita::AlertDialog::builder()
            .heading(heading)
            .body(copy::effect(loc, action))
            .extra_child(&extra)
            .build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response("confirm", copy::title(loc, action));
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance(
            "confirm",
            if matches!(
                action,
                Action::Forget | Action::Disconnect | Action::Power(false)
            ) {
                libadwaita::ResponseAppearance::Destructive
            } else {
                libadwaita::ResponseAppearance::Suggested
            },
        );
        let check = copy::consent(loc, action).map(|text| {
            let check = gtk4::CheckButton::new();
            check.set_child(Some(&caption(text)));
            check.update_property(&[gtk4::accessible::Property::Label(text)]);
            extra.append(&check);
            dialog.set_response_enabled("confirm", false);
            let weak = dialog.downgrade();
            check.connect_toggled(move |b| {
                if let Some(dialog) = weak.upgrade() {
                    dialog.set_response_enabled("confirm", b.is_active());
                }
            });
            check.downgrade()
        });
        (dialog, Consent(check))
    }
}
