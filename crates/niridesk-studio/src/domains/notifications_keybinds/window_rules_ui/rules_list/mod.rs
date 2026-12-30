//! Render the verified rule list. Every button belongs to the current
//! loading generation. Detached rows hold weak access to the editor and
//! cannot submit an old rule or a stale replacement vector.

use super::composer_ui::RulesComposerUi;
use super::save_and_live::Editor;
use super::templates_helpers::format_rules_badge;
use crate::domains::{build_list, clear_box_children};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::window_rules::Snapshot;
use std::rc::Rc;

mod actions;
mod row_build;
mod weak_editor;

#[cfg(test)]
mod tests;

use weak_editor::WeakRuleEditorHandles;

pub(super) struct Rows(WeakRuleEditorHandles);

impl Rows {
    pub(super) fn new(ui: &RulesComposerUi) -> Self {
        Self(WeakRuleEditorHandles::from_composer_ui(ui))
    }

    pub(super) fn ready(&self, enabled: bool) {
        if let Some(list) = self.0.list_weak.upgrade() {
            list.set_sensitive(enabled);
        }
    }

    pub(super) fn render(&self, owner: &Rc<Editor>, source: Option<&Snapshot>) {
        let (Some(host), Some(badge)) = (self.0.list_weak.upgrade(), self.0.badge_weak.upgrade())
        else {
            return;
        };
        clear_box_children(&host);
        let loc = owner.loc();
        let Some(source) = source else {
            badge.set_text(tr(loc, "待核实", "Unverified"));
            return;
        };
        badge.set_text(&format_rules_badge(source.rows(), loc));
        if source.rows().is_empty() {
            let empty = gtk4::Label::new(Some(tr(
                loc,
                "还没有在这里创建的规则，手写规则会原样保留。",
                "No rules created here yet. Handwritten rules stay intact.",
            )));
            empty.add_css_class("nd-caption");
            empty.set_xalign(0.);
            empty.set_wrap(true);
            host.append(&empty);
        } else {
            let list = build_list();
            for rule in source.rows() {
                list.append(&row_build::build_rule_row(rule, &self.0, owner));
            }
            host.append(&list);
        }
    }
}
