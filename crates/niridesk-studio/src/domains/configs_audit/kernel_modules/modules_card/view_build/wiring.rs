//! Signal wiring for the module editor. Search changes affect only
//! the runtime list. Programmatic activation follows the same guards
//! as pointer clicks, including preview and in-flight transaction checks.

use super::{Editor, ModuleSortMode, POLICIES, review::Change};
use crate::domains::set_pill_active;
use gtk4::prelude::*;
use std::rc::Rc;

impl Editor {
    pub(super) fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.ui.refresh_btn.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                state.refresh(None);
            }
        });
        for policy in POLICIES {
            let panel = self.ui.panel(policy);
            let weak = Rc::downgrade(self);
            panel.entry.connect_activate(move |_| {
                if let Some(state) = weak.upgrade() {
                    let button = &state.ui.panel(policy).add_btn;
                    if button.is_sensitive() {
                        button.emit_clicked();
                    }
                }
            });
            let weak = Rc::downgrade(self);
            panel.add_btn.connect_clicked(move |_| {
                if let Some(state) = weak.upgrade() {
                    let entry = &state.ui.panel(policy).entry;
                    // Only horizontal ASCII padding can be ignored. Never
                    // sanitize an invisible character into another target.
                    let name = entry.text().trim_matches([' ', '\t']).to_owned();
                    state.prepare(
                        policy,
                        Change::Edit {
                            name,
                            add: true,
                            typed: true,
                        },
                    );
                }
            });
            let weak = Rc::downgrade(self);
            panel.undo_btn.connect_clicked(move |_| {
                if let Some(state) = weak.upgrade() {
                    state.prepare(policy, Change::Undo);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.ui.mod_search.connect_search_changed(move |_| {
            if let Some(state) = weak.upgrade() {
                state.render_list();
            }
        });
        for (button, mode) in [
            (&self.ui.btn_sort_name, ModuleSortMode::Name),
            (&self.ui.btn_sort_mem, ModuleSortMode::MemoryDesc),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(state) = weak.upgrade() {
                    state.sort.set(mode);
                    set_pill_active(&state.ui.btn_sort_name, mode == ModuleSortMode::Name);
                    set_pill_active(&state.ui.btn_sort_mem, mode == ModuleSortMode::MemoryDesc);
                    state.render_list();
                }
            });
        }
    }
}
