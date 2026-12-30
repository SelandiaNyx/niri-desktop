//! Keep destructive questions inside the originating popover. A separate
//! modal above an autohiding Wayland popup can lose the first pointer
//! click to popup dismissal. Only the matching, still-mapped prompt may run.

use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

use gtk4::{glib::Propagation, prelude::*};
use niridesk_design::tr;

use super::Action;
use crate::domains::make_pill_button;

/// A priority deadline or refresh may withdraw its exact question.
/// A caller holding this handle cannot grant approval or retain the UI.
pub struct Dismiss(Weak<dyn Fn(bool)>);

impl Dismiss {
    pub fn cancel(self) {
        if let Some(close) = self.0.upgrade() {
            close(false);
        }
    }
}

impl Action {
    pub(in crate::domains::performance_gaming) fn confirm_inline(
        self,
        host: &gtk4::Box,
        heading: &str,
        body: &str,
        accept: &str,
        run: impl FnOnce(Self) + 'static,
    ) {
        let _ = self.review_inline(host, heading, body, accept, run);
    }

    pub(in crate::domains::performance_gaming::task_manager) fn review_inline(
        self,
        host: &gtk4::Box,
        heading: &str,
        body: &str,
        accept: &str,
        run: impl FnOnce(Self) + 'static,
    ) -> Option<Dismiss> {
        if !self.current() || !host.is_mapped() {
            return None;
        }
        // New controls for each question make even a delayed keyboard
        // activation of a retired button incapable of accepting its successor.
        let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let title = gtk4::Label::new(Some(heading));
        title.add_css_class("nd-row-title");
        title.add_css_class("nd-user-content");
        let message = gtk4::Label::new(Some(body));
        message.add_css_class("nd-caption");
        for label in [&title, &message] {
            label.set_wrap(true);
            label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
            label.set_xalign(0.0);
            label.set_max_width_chars(38);
            panel.append(label);
        }
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let cancel = make_pill_button(tr(self.locale, "取消", "Cancel"), false);
        let confirm = make_pill_button(accept, false);
        confirm.add_css_class("destructive-action");
        row.append(&cancel);
        row.append(&confirm);
        panel.append(&row);

        // Focus alone does not bring a newly appended button into view
        // before its first allocation. Put the prompt at the visible start
        // of this menu and restore the previous position on return.
        let scroll = host
            .ancestor(gtk4::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk4::ScrolledWindow>().ok())
            .map(|scroller| scroller.vadjustment());
        let position = scroll.as_ref().map(|adj| (adj.downgrade(), adj.value()));
        // Consume before hiding anything. Unmapping the panel during
        // teardown must not race a second response or retain the window.
        let pending = Rc::new(Cell::new(Some((self, run))));
        let finish: Rc<dyn Fn(bool)> = {
            let pending = Rc::clone(&pending);
            let weak = panel.downgrade();
            let parent = host.downgrade();
            Rc::new(move |accept: bool| {
                let Some((lease, run)) = pending.take() else {
                    return;
                };
                let (Some(panel), Some(parent)) = (weak.upgrade(), parent.upgrade()) else {
                    return;
                };
                if panel.parent().as_ref() != Some(parent.upcast_ref()) {
                    return;
                }
                let active = accept && panel.is_mapped() && lease.current();
                parent.remove(&panel);
                if let Some((adjustment, previous)) = position.clone()
                    && let Some(original) = parent.first_child()
                {
                    // GTK may animate toward the newly focused widget after
                    // allocating the shorter content, well after an idle
                    // callback. Wait one layout, then restore the last offset
                    // exactly once. The callback only holds weak widget handles.
                    let original = original.downgrade();
                    let allocated = Cell::new(false);
                    parent.add_tick_callback(move |host, _| {
                        use gtk4::glib::ControlFlow;
                        if !host.is_mapped()
                            || original
                                .upgrade()
                                .is_none_or(|child| host.first_child().as_ref() != Some(&child))
                        {
                            return ControlFlow::Break;
                        }
                        if !allocated.replace(true) {
                            return ControlFlow::Continue;
                        }
                        if let Some(adj) = adjustment.upgrade() {
                            adj.set_value(previous);
                        }
                        ControlFlow::Break
                    });
                }
                if active && lease.current() {
                    run(lease);
                }
            })
        };
        let no = Rc::clone(&finish);
        cancel.connect_clicked(move |_| no(false));
        let yes = Rc::clone(&finish);
        confirm.connect_clicked(move |_| yes(true));
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let dismiss = Rc::clone(&finish);
        let explicit = confirm.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            use gdk4::Key;
            let enter = matches!(key, Key::Return | Key::KP_Enter | Key::ISO_Enter);
            if key == Key::Escape || enter && !explicit.upgrade().is_some_and(|b| b.has_focus()) {
                dismiss(false);
                Propagation::Stop
            } else {
                Propagation::Proceed
            }
        });
        panel.add_controller(keys);
        panel.connect_unmap(move |panel| {
            if pending.take().is_some() {
                panel.set_visible(false);
            }
        });
        host.prepend(&panel);
        if let Some(scroll) = scroll {
            scroll.set_value(scroll.lower());
        }
        if !cancel.grab_focus() {
            finish(false);
            return None;
        }
        Some(Dismiss(Rc::downgrade(&finish)))
    }
}
