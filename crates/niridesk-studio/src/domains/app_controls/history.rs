//! Lazy per-app restore controls. Each button describes one setting family and
//! reflects that record's verified direction. Never offer a stale backup based
//! on file presence alone. Inspection and writes are off the GTK thread.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::app_preferences::{PreferenceKind as Kind, UndoStatus};

use super::{
    Controls,
    commands::{KINDS, issue},
};
use crate::domains::make_pill_button;

fn label(loc: UiLocale, kind: Kind, redo: bool) -> &'static str {
    match (kind, redo) {
        (Kind::Gpu, false) => tr(loc, "撤销显卡设置", "Undo GPU"),
        (Kind::Gpu, true) => tr(loc, "重做显卡设置", "Redo GPU"),
        (Kind::Cpu, false) => tr(loc, "撤销核心设置", "Undo CPU"),
        (Kind::Cpu, true) => tr(loc, "重做核心设置", "Redo CPU"),
        (Kind::Launch, false) => tr(loc, "撤销启动配方", "Undo recipe"),
        (Kind::Launch, true) => tr(loc, "重做启动配方", "Redo recipe"),
    }
}

impl Controls {
    pub(crate) fn history(self: &Rc<Self>) -> gtk4::FlowBox {
        let flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .row_spacing(4)
            .column_spacing(6)
            .build();
        let loc = self.loc;
        let read_only = self.rt.read_only_mode;
        for kind in KINDS {
            let button = make_pill_button(label(loc, kind, false), false);
            let controls = self.clone();
            button.connect_clicked(move |_| controls.restore(kind));
            let item = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
            let problem = gtk4::Label::builder()
                .wrap(true)
                .max_width_chars(25)
                .build();
            problem.add_css_class("nd-caption");
            item.append(&button);
            item.append(&problem);
            flow.insert(&item, -1);
            let problem = problem.downgrade();
            let Some(child) = flow.last_child() else {
                continue;
            };
            child.set_focusable(false);
            let container = child.downgrade();
            self.bind(&button, move |button, record| {
                let status = record.history(kind);
                let reason = match &status {
                    Some(Err(e)) => Some(issue(loc, e)),
                    Some(Ok(UndoStatus::Conflict)) => {
                        Some(tr(loc, "外部修改已保留", "External edit kept"))
                    }
                    Some(Ok(UndoStatus::Unreadable)) => {
                        Some(tr(loc, "无法核验备份。", "Cannot verify the backup."))
                    }
                    _ => None,
                };
                let show = !matches!(status, None | Some(Ok(UndoStatus::Missing)));
                if let Some(parent) = container.upgrade() {
                    parent.set_visible(show);
                }
                button.set_label(label(
                    loc,
                    kind,
                    matches!(status, Some(Ok(UndoStatus::Redo))),
                ));
                button.set_sensitive(show && !read_only && !record.busy() && reason.is_none());
                if let Some(problem) = problem.upgrade() {
                    problem.set_visible(reason.is_some());
                    problem.set_text(reason.unwrap_or_default());
                }
            });
        }
        self.bind(&flow, |flow, record| {
            flow.set_visible(
                KINDS
                    .iter()
                    .any(|k| !matches!(record.history(*k), None | Some(Ok(UndoStatus::Missing)))),
            );
        });
        flow
    }
}
