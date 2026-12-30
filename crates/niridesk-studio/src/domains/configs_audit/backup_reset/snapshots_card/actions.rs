//! One asynchronous action per card, shared with the reset panel. Dropping
//! the page invalidates pending confirmations. An already confirmed writer
//! finishes its receipt off-thread; a remapped page always reads a new index.

use super::{View, copy, dialog, schedule};
use crate::domains::clear_box_children;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_sys::KdlBackup;
use std::{
    io::{self, ErrorKind},
    rc::Rc,
};

type Notice = (&'static str, bool);

impl View {
    pub(super) fn sync(&self) {
        for weak in [&self.toolbar, &self.list, &self.factory, &self.schedule] {
            if let Some(widget) = weak.upgrade() {
                widget.set_sensitive(!self.busy.get());
            }
        }
    }

    fn message(&self, text: &str, failure: bool) {
        if let Some(status) = self.status.upgrade() {
            if failure {
                status.add_css_class("error");
            } else {
                status.remove_css_class("error");
            }
            status.set_text(text);
        }
    }

    fn mapped(&self) -> bool {
        self.status
            .upgrade()
            .is_some_and(|status| status.is_mapped())
    }

    fn begin(&self) -> Option<u64> {
        if !self.mapped() || self.busy.replace(true) {
            return None;
        }
        let token = self.revision.get().wrapping_add(1);
        self.revision.set(token);
        self.sync();
        self.message(
            tr(self.loc, "正在核对本地文件…", "Checking local files…"),
            false,
        );
        Some(token)
    }

    fn finish(&self) {
        self.busy.set(false);
        self.sync();
    }

    fn current(self: &Rc<Self>, token: u64) -> bool {
        if self.mapped() && self.revision.get() == token {
            return true;
        }
        self.finish();
        if self.mapped() {
            self.load(None);
        }
        false
    }

    fn worker<T: Send + 'static>(
        self: &Rc<Self>,
        ticket: u64,
        publication: bool,
        operation: impl FnOnce() -> io::Result<T> + Send + 'static,
        done: impl FnOnce(&Rc<Self>, T) + 'static,
    ) {
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::task::spawn_blocking(operation)
                    .await
                    .unwrap_or_else(|_| Err(ErrorKind::Other.into()))
            },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                match result {
                    Ok(value) => done(&view, value),
                    Err(err) => {
                        view.finish();
                        let kind = match err.kind() {
                            ErrorKind::Interrupted if !publication => ErrorKind::Other,
                            value => value,
                        };
                        let message = copy::error(view.loc, kind);
                        view.message(message, true);
                        // An inventory conflict needs a deliberate refresh.
                        // Retrying it from its own error callback would spin.
                        if publication
                            && matches!(kind, ErrorKind::Interrupted | ErrorKind::AlreadyExists)
                        {
                            view.load(Some((message, true)));
                        }
                    }
                }
            },
        );
    }

    pub(super) fn load(self: &Rc<Self>, notice: Option<Notice>) {
        let Some(ticket) = self.begin() else {
            return;
        };
        if let Some(list) = self.list.upgrade() {
            clear_box_children(&list);
        }
        if let Some(count) = self.count.upgrade() {
            count.set_text("—");
        }
        let manager = self.rt.snapshot_mgr.clone();
        self.worker(
            ticket,
            false,
            // Keep policy and inventory independent: a damaged archive
            // must not prevent turning off the schedule, or vice versa.
            move || Ok((manager.backups(), schedule::read(&manager))),
            move |view, (index, plan)| {
                view.finish();
                view.render_schedule(plan);
                let index = match index {
                    Ok(index) => index,
                    Err(error) => {
                        view.message(copy::error(view.loc, error.kind()), true);
                        return;
                    }
                };
                view.render(Rc::new(index), false, 0);
                let hint = tr(
                    view.loc,
                    "可查看文件差异。删除的快照可在“已删除”中取回。",
                    "Review individual files. Find recoverable snapshots in Deleted.",
                );
                let (message, error) = notice.unwrap_or((hint, false));
                view.message(message, error);
            },
        );
    }

    fn confirm(
        self: &Rc<Self>,
        ticket: u64,
        dialog: libadwaita::AlertDialog,
        accepted: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        let Some(window) = self
            .status
            .upgrade()
            .filter(|w| w.is_mapped())
            .and_then(|w| w.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            self.finish();
            return;
        };
        self.dialog.replace(Some(dialog.downgrade()));
        let view = self.clone();
        dialog.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |answer| {
            view.dialog.borrow_mut().take();
            if !view.current(ticket) {
                return;
            }
            if answer != "apply" || view.rt.read_only_mode {
                view.finish();
                view.message(
                    tr(
                        view.loc,
                        "预览已关闭，未做更改。",
                        "Preview closed. No changes made.",
                    ),
                    false,
                );
                return;
            }
            accepted(&view);
        });
    }

    fn write(
        self: &Rc<Self>,
        ticket: u64,
        operation: impl FnOnce() -> io::Result<()> + Send + 'static,
        message: &'static str,
        restored: bool,
        created: bool,
    ) {
        if self.rt.read_only_mode || restored && self.coord.editor_dirty.get() {
            self.finish();
            self.message(
                tr(
                    self.loc,
                    "请先核对未保存的内容。",
                    "Review unsaved edits first.",
                ),
                true,
            );
            return;
        }
        self.message(
            tr(self.loc, "正在保存并核对结果…", "Saving and verifying…"),
            false,
        );
        self.worker(ticket, true, operation, move |view, ()| {
            view.finish();
            if created && let Some(entry) = view.entry.upgrade() {
                entry.set_text("");
            }
            if restored && !view.coord.editor_dirty.get() {
                view.hooks.trigger_reload_active_editor();
            }
            view.coord.toast(message);
            view.load(Some((message, false)));
        });
    }

    pub(super) fn create(self: &Rc<Self>, name: String) {
        if self.rt.read_only_mode {
            return;
        }
        let Some(ticket) = self.begin() else {
            return;
        };
        let manager = self.rt.snapshot_mgr.clone();
        let l = self.loc;
        self.worker(
            ticket,
            false,
            move || manager.prepare_backup(),
            move |view, draft| {
                let confirm = dialog::create(&draft, &name, l);
                view.confirm(ticket, confirm, move |view| {
                    view.write(
                        ticket,
                        move || draft.save(&name).map(drop),
                        tr(l, "本地快照已保存。", "Local snapshot saved."),
                        false,
                        true,
                    );
                });
            },
        );
    }

    pub(super) fn inspect(self: &Rc<Self>, row: KdlBackup) {
        let Some(ticket) = self.begin() else {
            return;
        };
        let l = self.loc;
        let undo = row.automatic();
        self.worker(
            ticket,
            false,
            move || row.review(),
            move |view, review| {
                let (dialog, selected) = dialog::select(
                    &review,
                    view.rt.read_only_mode,
                    view.coord.editor_dirty.get(),
                    l,
                );
                view.confirm(ticket, dialog, move |view| {
                    let indices = selected.borrow().iter().copied().collect::<Vec<_>>();
                    let Some(confirm) = dialog::restore(&review, &indices, undo, l) else {
                        view.finish();
                        return;
                    };
                    view.confirm(ticket, confirm, move |view| {
                        view.write(
                            ticket,
                            move || review.apply(&indices).map(drop),
                            if undo {
                                tr(l, "已撤销所选文件的更改。", "Selected file changes undone.")
                            } else {
                                tr(
                                    l,
                                    "文件已恢复，可在恢复前的备份中撤销。",
                                    "Files restored. Use the new backup to undo.",
                                )
                            },
                            true,
                            false,
                        );
                    });
                });
            },
        );
    }

    pub(super) fn keep(self: &Rc<Self>, row: KdlBackup) {
        if self.rt.read_only_mode || !row.scheduled() || row.removed() {
            return;
        }
        let Some(ticket) = self.begin() else { return };
        self.write(
            ticket,
            move || row.keep_as_manual(),
            tr(
                self.loc,
                "已转为手动快照，计划清理会保留这一份。",
                "Kept as a manual snapshot, excluded from automatic cleanup.",
            ),
            false,
            false,
        );
    }

    pub(super) fn change_schedule(
        self: &Rc<Self>,
        state: &schedule::State,
        undo: bool,
        values: niridesk_sys::SnapshotSchedule,
    ) {
        if self.rt.read_only_mode
            || !values.valid()
            || (undo && state.doc.undo_preview() != Some(values))
        {
            return;
        }
        if !undo && values == state.doc.values() {
            self.message(
                tr(self.loc, "计划没有变化。", "No schedule changes."),
                false,
            );
            return;
        }
        let Some(ticket) = self.begin() else { return };
        let dialog = schedule::confirm(self.loc, undo, values);
        let doc = state.doc.clone();
        self.confirm(ticket, dialog, move |view| {
            view.write(
                ticket,
                move || {
                    if undo {
                        doc.undo().map(drop)
                    } else {
                        doc.save(values).map(drop)
                    }
                },
                if undo {
                    tr(view.loc, "已撤销计划更改。", "Schedule change undone.")
                } else {
                    tr(view.loc, "已保存快照计划。", "Snapshot schedule saved.")
                },
                false,
                false,
            );
        });
    }

    pub(super) fn change_archive(self: &Rc<Self>, row: KdlBackup, erase: bool) {
        if self.rt.read_only_mode || row.is_legacy() || erase && !row.removed() {
            return;
        }
        let Some(ticket) = self.begin() else {
            return;
        };
        let l = self.loc;
        let message = if erase {
            tr(l, "快照已永久删除。", "Snapshot erased.")
        } else if row.removed() {
            tr(l, "已取回快照。", "Snapshot recovered.")
        } else {
            tr(l, "快照已移入“已删除”。", "Snapshot moved to Deleted.")
        };
        self.confirm(ticket, dialog::archive(&row, erase, l), move |view| {
            view.write(
                ticket,
                move || {
                    if erase {
                        row.erase_deleted()
                    } else {
                        row.toggle_deleted()
                    }
                },
                message,
                false,
                false,
            );
        });
    }
}
