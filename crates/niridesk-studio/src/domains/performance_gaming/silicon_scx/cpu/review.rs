//! Explicit pre-authorization review. Every confirmation includes
//! the exact logical CPU scope and the prior and requested readings.
//! The text is plain, wrapped and scrollable even for sparse large sets.

use super::*;

#[derive(Clone)]
pub(super) struct Change {
    pub grant: Grant,
    pub item: Selection,
    pub key: Key,
    pub scope: String,
    pub before: String,
    pub after: String,
}

impl Panel {
    pub(super) fn confirm(self: &Rc<Self>, button: &gtk4::Button, change: Change) {
        if self.rt.read_only_mode
            || self.busy.get()
            || !button.is_mapped()
            || self.prompt.borrow().is_some()
        {
            return;
        }
        let Some(window) = button
            .root()
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        let loc = self.loc;
        let undo = change.item == Selection::Undo;
        let global = change.key.policy().is_none();
        let heading = match (global, undo) {
            (true, true) => tr(loc, "撤销整机加速更改？", "Undo machine-wide boost change?"),
            (true, false) => tr(loc, "更改整机加速？", "Change boost for the whole machine?"),
            (false, true) => tr(loc, "撤销本组更改？", "Undo this group change?"),
            (false, false) => tr(loc, "更改此处理器组？", "Change this processor group?"),
        };
        let dialog = libadwaita::AlertDialog::builder()
            .heading(heading)
            .body(copy::lifetime(loc))
            .build();
        let details = caption(&format!(
            "{}  {} → {}\n\n{}",
            copy::title(loc, change.key),
            change.before,
            change.after,
            change.scope
        ));
        details.add_css_class("nd-user-content");
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_width(268)
            .max_content_height(290)
            .propagate_natural_height(true)
            .child(&details)
            .build();
        dialog.set_extra_child(Some(&scroll));
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response(
            "apply",
            if undo {
                tr(loc, "授权撤销", "Authorize undo")
            } else {
                tr(loc, "授权更改", "Authorize change")
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        let trigger = button.downgrade();
        let epoch = self.epoch.get();
        let ui = self.coord.generation();
        self.prompt.replace(Some(dialog.downgrade()));
        dialog.choose(
            Some(&window),
            gtk4::gio::Cancellable::NONE,
            move |response| {
                let Some(owner) = weak.upgrade().filter(|p| p.epoch.get() == epoch) else {
                    return;
                };
                owner.prompt.take();
                if response != "apply"
                    || owner.coord.generation() != ui
                    || !trigger.upgrade().is_some_and(|b| b.is_mapped())
                {
                    return;
                }
                match change.grant {
                    Grant::Verified(action) => owner.start(Some((action, change.item))),
                    #[cfg(test)]
                    Grant::Demo => owner.tell(copy::problem(loc, Issue::Unavailable)),
                }
            },
        );
    }
}
