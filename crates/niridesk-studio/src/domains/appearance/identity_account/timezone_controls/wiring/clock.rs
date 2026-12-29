//! Status bar, calendar and lock screen preference. Commit the reviewed
//! document before changing a preview or switch and refresh on every result.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;

use super::super::sanitize::{format_bar_tz_switched_msg, format_sync_mode_msg};
use super::Controller;
use crate::runtime::{LanguageEdit, language_error};

impl Controller {
    pub(super) fn wire_clock(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.bar.sync_switch.connect_state_set(move |_, sync| {
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Stop;
            };
            if view.state.updating_ui.get() {
                return glib::Propagation::Proceed;
            }
            let target = (!sync).then(|| view.state.active_clock_tz.borrow().clone());
            view.edit_clock(target, false);
            glib::Propagation::Stop
        });
        for &(name, ref weak) in self.bar.bar_pill_buttons.iter() {
            if let Some(button) = weak.upgrade() {
                let controller = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(view) = controller.upgrade() {
                        view.edit_clock(Some(name.to_owned()), false);
                    }
                });
            }
        }
        let weak = Rc::downgrade(self);
        self.bar
            .bar_dropdown
            .connect_selected_notify(move |dropdown| {
                let Some(view) = weak.upgrade() else { return };
                if view.state.updating_ui.get() {
                    return;
                }
                let target = view
                    .zones
                    .borrow()
                    .get(dropdown.selected() as usize)
                    .cloned();
                if target.is_some() {
                    view.edit_clock(target, false);
                }
            });
        let weak = Rc::downgrade(self);
        self.bar.undo.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.edit_clock(None, true);
            }
        });
    }

    fn edit_clock(self: &Rc<Self>, target: Option<String>, undo: bool) {
        if self.busy.get() || self.rt.read_only_mode || self.state.updating_ui.get() {
            return;
        }
        let Some(source) = self.source.borrow().clone() else {
            return;
        };
        let op = if undo {
            if !source
                .undo_preview()
                .is_some_and(|old| old.ui_language == source.values().ui_language)
            {
                return;
            }
            LanguageEdit::Undo(Box::new(source))
        } else {
            if target
                .as_ref()
                .is_some_and(|name| !self.zones.borrow().contains(name))
            {
                return;
            }
            LanguageEdit::Clock {
                source: Box::new(source),
                target: target.clone(),
            }
        };
        let revision = self.begin();
        let loc = self.state.loc;
        self.message(
            tr(loc, "正在核实时钟设置…", "Checking clock settings…"),
            false,
        );
        let weak = Rc::downgrade(self);
        self.rt.edit_language(op, move |result| {
            let Some(view) = weak.upgrade().filter(|v| v.revision.get() == revision) else {
                return;
            };
            let feedback = match result {
                Ok((_, false)) => (
                    tr(
                        loc,
                        "时钟设置已保存。桌面未同步，下次启动时生效。",
                        "Clock settings saved. The desktop will pick them up on its next start.",
                    )
                    .to_owned(),
                    false,
                ),
                Ok((_, true)) if undo => (
                    tr(
                        loc,
                        "已恢复上次时钟设置。",
                        "Previous clock settings restored.",
                    )
                    .to_owned(),
                    false,
                ),
                Ok((_, true)) => (
                    match target {
                        Some(name) => format_bar_tz_switched_msg(&name, loc),
                        None => format_sync_mode_msg(true, "", loc),
                    },
                    false,
                ),
                Err(kind) => (language_error(loc, kind).to_owned(), true),
            };
            view.load(Some(feedback));
        });
    }
}
