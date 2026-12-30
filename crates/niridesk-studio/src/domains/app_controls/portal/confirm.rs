//! Single-use review for an existing choice, including an inverse that
//! restores access. Escape, close and the default response all cancel.
//! The permanent response handler cannot retain or replay an old review.

use super::*;
use libadwaita::prelude::*;

#[derive(Default)]
pub(super) struct Prompt(Rc<RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>>);

impl Prompt {
    pub(super) fn withdraw(&self) {
        let old = self.0.take().and_then(|weak| weak.upgrade());
        if let Some(dialog) = old
            && dialog.is_mapped()
        {
            dialog.force_close();
        }
    }

    pub(super) fn bind(
        &self,
        dialog: &libadwaita::AlertDialog,
        consent: glib::WeakRef<gtk4::CheckButton>,
        apply: impl FnOnce() + 'static,
    ) {
        self.withdraw();
        *self.0.borrow_mut() = Some(dialog.downgrade());
        let weak = Rc::downgrade(&self.0);
        let apply = RefCell::new(Some(apply));
        dialog.connect_response(None, move |dialog, response| {
            let Some(once) = apply.take() else { return };
            let Some(slot) = weak.upgrade() else { return };
            let active = slot.borrow().as_ref().and_then(glib::WeakRef::upgrade);
            if active.as_ref() != Some(dialog) {
                return;
            }
            slot.take();
            if response == "save" && consent.upgrade().is_some_and(|check| check.is_active()) {
                once();
            }
        });
    }
}

pub(super) struct Details<'a> {
    pub(super) id: &'a str,
    pub(super) origin: &'a str,
    pub(super) device: Device,
    pub(super) allow: bool,
    pub(super) undo: bool,
}

impl Details<'_> {
    pub(super) fn dialog(
        &self,
        loc: UiLocale,
    ) -> (libadwaita::AlertDialog, glib::WeakRef<gtk4::CheckButton>) {
        let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        extra.append(&user_text(self.id));
        extra.append(&user_text(self.origin));
        let device = copy::device(loc, self.device);
        let before = copy::action(loc, !self.allow);
        let after = copy::action(loc, self.allow);
        let summary = format!("{device} · {before} → {after}");
        let change = caption(&summary);
        change.add_css_class("nd-row-title");
        extra.append(&change);
        extra.append(&caption(copy::scope(loc)));
        extra.append(&caption(copy::risk(loc)));
        let text = copy::consent(loc, self.allow);
        let check = gtk4::CheckButton::new();
        check.set_child(Some(&caption(text)));
        check.update_property(&[gtk4::accessible::Property::Label(text)]);
        extra.append(&check);
        let title = if self.undo {
            tr(loc, "撤销门户权限更改", "Undo portal permission change")
        } else {
            tr(loc, "更改门户权限", "Change portal permission")
        };
        let dialog = libadwaita::AlertDialog::builder()
            .heading(title)
            .body(copy::effect(loc, self.allow))
            .extra_child(&extra)
            .build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response("save", after);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_enabled("save", false);
        if self.allow {
            dialog.set_response_appearance("save", libadwaita::ResponseAppearance::Destructive);
        }
        let weak = dialog.downgrade();
        check.connect_toggled(move |button| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("save", button.is_active());
            }
        });
        (dialog, check.downgrade())
    }
}
