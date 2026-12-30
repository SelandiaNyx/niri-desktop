//! At most one pending review per card. A new visit, refresh or operation
//! withdraws the previous dialog and wipes its password immediately. Use
//! weak widgets only. The executable plan stays in a one-shot callback.

use gtk4::prelude::*;
use libadwaita::prelude::*;
use std::{cell::RefCell, rc::Rc};

struct Open {
    dialog: glib::WeakRef<libadwaita::AlertDialog>,
    password: Option<glib::WeakRef<gtk4::PasswordEntry>>,
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(input) = self.password.as_ref().and_then(glib::WeakRef::upgrade) {
            input.set_text("");
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Prompt(Rc<RefCell<Option<Open>>>);

impl Prompt {
    pub(super) fn withdraw(&self) {
        let Some(open) = self.0.borrow_mut().take() else {
            return;
        };
        let dialog = open.dialog.upgrade();
        // Wipe before dismissing. A close can synchronously emit a
        // response, and that old response must never own a newer request.
        drop(open);
        if let Some(dialog) = dialog
            && dialog.is_mapped()
        {
            dialog.force_close();
        }
    }

    pub(super) fn bind(
        &self,
        dialog: &libadwaita::AlertDialog,
        password: Option<&gtk4::PasswordEntry>,
        respond: impl FnOnce(&str) + 'static,
    ) {
        self.withdraw();
        *self.0.borrow_mut() = Some(Open {
            dialog: dialog.downgrade(),
            password: password.map(|input| input.downgrade()),
        });
        // Window destruction need not deliver a response. Any externally
        // retained input must be empty even if the owner is still alive.
        if let Some(input) = password {
            let weak = input.downgrade();
            dialog.connect_destroy(move |_| {
                if let Some(input) = weak.upgrade() {
                    input.set_text("");
                }
            });
        }
        let slot = Rc::downgrade(&self.0);
        let respond = RefCell::new(Some(respond));
        dialog.connect_response(None, move |dialog, response| {
            let Some(callback) = respond.borrow_mut().take() else {
                return;
            };
            let Some(slot) = slot.upgrade() else { return };
            let current = slot
                .borrow()
                .as_ref()
                .is_some_and(|pending| pending.dialog.upgrade().as_ref() == Some(dialog));
            if !current {
                return;
            }
            // AdwAlertDialog closes before delivering a button response.
            // Clearing on the dialog's unmap would erase an accepted
            // passphrase too early. Detach first so the callback can start
            // another action without borrowing or closing this dialog.
            let open = slot.borrow_mut().take();
            callback(response);
            drop(open);
        });
    }
}
