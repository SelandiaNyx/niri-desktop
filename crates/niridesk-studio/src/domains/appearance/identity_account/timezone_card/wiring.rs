//! Identity controls share the existing card and visual language. Each
//! has a separate request epoch, authorization, result and inverse. Loading
//! the OS summary is passive, and never grants authority to either switch.

mod hostname;
mod messages;
mod network_time;

use super::layout::TimezoneCardWidgets;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use gtk4::{glib::WeakRef, prelude::*};
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::cell::Cell;

#[derive(Default)]
struct Gate {
    busy: Cell<bool>,
    epoch: Cell<u64>,
}
impl Gate {
    fn begin(&self) -> Option<u64> {
        if self.busy.replace(true) {
            return None;
        }
        let next = self.epoch.get().wrapping_add(1);
        self.epoch.set(next);
        Some(next)
    }
    fn current(&self, ticket: u64) -> bool {
        self.busy.get() && self.epoch.get() == ticket
    }
    fn release(&self) {
        self.busy.set(false);
    }
}

fn message(label: &WeakRef<gtk4::Label>, text: &str, error: bool) {
    if let Some(label) = label.upgrade() {
        label.set_text(text);
        label.set_visible(!text.is_empty());
        if error {
            label.add_css_class("error");
        } else {
            label.remove_css_class("error");
        }
    }
}

fn review(
    anchor: &gtk4::Widget,
    loc: UiLocale,
    heading: &str,
    body: &str,
    info: &str,
    on_done: impl FnOnce(bool) + 'static,
) {
    let Some(parent) = anchor
        .root()
        .and_then(|r| r.downcast::<gtk4::Window>().ok())
        .filter(|_| anchor.is_mapped())
    else {
        on_done(false);
        return;
    };
    let detail = gtk4::Label::builder()
        .label(info)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(34)
        .selectable(true)
        .build();
    detail.add_css_class("nd-user-content");
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .extra_child(&detail)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("apply", tr(loc, "授权并应用", "Authorize and apply"));
    dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose(Some(&parent), gtk4::gio::Cancellable::NONE, move |reply| {
        on_done(reply == "apply")
    });
}

pub(super) fn wire(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    ui: &TimezoneCardWidgets,
    loc: UiLocale,
) {
    hostname::wire(rt, coord, ui, loc);
    let clock = network_time::wire(rt, coord, ui, loc);
    let os = ui.os_val_lbl.downgrade();
    let kernel = ui.kern_val_lbl.downgrade();
    let arch = ui.arch_val_lbl.downgrade();
    let locale = ui.sys_loc_val_lbl.downgrade();
    coord.spawn_scoped(rt, niridesk_sys::probe_system_identity(), move |info| {
        for (label, text) in [
            (&os, &info.os_pretty_name),
            (&kernel, &info.kernel_release),
            (&arch, &info.arch),
            (&locale, &info.system_locale),
        ] {
            if let Some(l) = label.upgrade() {
                l.set_text(text);
            }
        }
        if let Some(view) = clock.upgrade() {
            view.passive(info.ntp_enabled, info.ntp_synchronized);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_submissions_and_stale_responses_are_blocked() {
        let gate = Gate::default();
        let first = gate.begin().unwrap();
        assert!(gate.begin().is_none());
        assert!(gate.current(first));
        gate.release();
        assert!(!gate.current(first));
        let next = gate.begin().unwrap();
        assert!(gate.current(next) && !gate.current(first));
    }
}
