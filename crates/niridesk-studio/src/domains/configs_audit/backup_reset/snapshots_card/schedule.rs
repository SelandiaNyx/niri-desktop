//! Schedule controls inside the existing snapshot card. Read schedule state
//! on the inventory worker, share its busy gate and invalidate confirmations
//! on unmap. No preference writes from GTK, and no privileged operations.

mod controls;
mod copy;
#[cfg(test)]
mod tests;

use super::{View, card_build::label};
use crate::domains::{build_disclosure, clear_box_children, make_pill_button};
use gtk4::prelude::*;
use libadwaita::{AlertDialog, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriSnapshotManager, SnapshotSchedule, SnapshotScheduleDocument};
use std::{io, rc::Rc};

pub(super) struct State {
    pub doc: SnapshotScheduleDocument,
    next: io::Result<Option<i64>>,
    last: io::Result<Option<(i64, bool)>>,
}

pub(super) fn read(manager: &NiriSnapshotManager) -> io::Result<State> {
    let doc = manager.schedule_document()?;
    let next = doc.values().next_run();
    let last = manager.last_schedule_run();
    Ok(State { doc, next, last })
}

pub(super) fn confirm(l: UiLocale, undo: bool, plan: SnapshotSchedule) -> AlertDialog {
    let title = if undo {
        tr(l, "撤销上次计划更改？", "Undo the last schedule change?")
    } else {
        tr(l, "保存快照计划？", "Save snapshot schedule?")
    };
    let body = copy::review(l, plan);
    let dialog = AlertDialog::builder().heading(title).body(body).build();
    dialog.add_response("cancel", tr(l, "取消", "Cancel"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let action = if undo {
        tr(l, "撤销更改", "Undo change")
    } else {
        tr(l, "保存计划", "Save schedule")
    };
    dialog.add_response("apply", action);
    dialog
}

impl View {
    pub(super) fn render_schedule(self: &Rc<Self>, plan: io::Result<State>) {
        let Some(host) = self.schedule.upgrade() else {
            return;
        };
        clear_box_children(&host);
        let l = self.loc;
        let Ok(state) = plan else {
            let error = label(tr(
                l,
                "无法读取快照计划，暂不覆盖原设置。仍可使用手动快照。",
                "The schedule could not be read. Its settings are preserved. Manual backups are available.",
            ));
            error.add_css_class("error");
            host.append(&error);
            return;
        };
        let state = Rc::new(state);
        let plan = state.doc.values();
        let (editor, fields) = controls::build(l, plan);
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let save = make_pill_button(tr(l, "保存计划", "Save schedule"), true);
        let undo = make_pill_button(tr(l, "撤销更改", "Undo change"), false);
        actions.append(&save);
        actions.append(&undo);
        editor.append(&actions);
        editor.set_sensitive(!self.rt.read_only_mode);
        let view = self.clone();
        let base = state.clone();
        save.connect_clicked(move |_| {
            if let Some(values) = fields.values() {
                view.change_schedule(&base, false, values);
            }
        });
        if let Some(previous) = state.doc.undo_preview() {
            let view = self.clone();
            let base = state.clone();
            undo.connect_clicked(move |_| view.change_schedule(&base, true, previous));
        } else {
            undo.set_sensitive(false);
        }
        let panel = build_disclosure(
            tr(l, "自动配置快照", "Automatic configuration snapshots"),
            Some(copy::frequency(l, plan.frequency)),
            false,
            &editor,
        );
        host.append(&panel);
        if plan.enabled() {
            host.append(&label(&copy::status(l, &state)));
        }
    }
}
