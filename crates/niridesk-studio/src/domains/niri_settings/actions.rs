//! Worker, confirmation and readback state. No config I/O or IPC is done
//! from a GTK signal. A stale callback may recheck the newest file, never
//! approve an old dialog or issue a second commit.

use super::*;
use crate::domains::clear_box_children;
use libadwaita::AlertDialog;

impl View {
    fn visible(&self) -> bool {
        self.coord.generation() == self.generation
            && self.status.upgrade().is_some_and(|s| s.is_mapped())
    }

    fn message(&self, message: &str, failed: bool) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(message);
            if failed {
                status.add_css_class("error");
            } else {
                status.remove_css_class("error");
            }
        }
    }

    fn block(&self, busy: bool) {
        self.busy.set(busy);
        for weak in [&self.controls, &self.actions] {
            if let Some(box_) = weak.upgrade() {
                box_.set_sensitive(!busy);
            }
        }
    }

    fn start(&self, text: &str) -> Option<u64> {
        if self.busy.get() || !self.visible() || self.rt.read_only_mode {
            return None;
        }
        let ticket = self.ticket.get().wrapping_add(1);
        self.ticket.set(ticket);
        self.block(true);
        self.message(text, false);
        Some(ticket)
    }

    fn current(self: &Rc<Self>, ticket: u64) -> bool {
        if self.visible() && ticket == self.ticket.get() {
            return true;
        }
        // Only one worker can run for this view at a time. A remap during
        // that work deferred its read until we released the busy state.
        self.block(false);
        if self.visible() {
            self.revisit();
        }
        false
    }

    pub(super) fn revisit(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        if self.form.borrow().as_ref().is_some_and(Form::dirty) {
            self.message(
                tr(
                    self.loc,
                    "已保留草稿。保存前会重新核对原文件。",
                    "Draft kept. The original file will be checked before saving.",
                ),
                false,
            );
        } else {
            self.load(None);
        }
    }

    pub(super) fn load(self: &Rc<Self>, note: Option<&'static str>) {
        let Some(ticket) = self.start(tr(self.loc, "正在核对配置…", "Checking settings…"))
        else {
            return;
        };
        let view = self.clone();
        let group = self.group;
        let manager = self.rt.config_mgr.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move { Snapshot::open(&manager, group).await },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                view.block(false);
                view.reset();
                match result {
                    Err(e) => view.message(copy::issue(view.loc, e), true),
                    Ok(source) => {
                        if let Some(host) = view.controls.upgrade() {
                            let form = Form::new(view.loc, Some(&source), view.buttons.clone());
                            (view.render)(&host, &form);
                            view.source.replace(Some(source));
                            view.form.replace(Some(form));
                            view.message(
                                note.unwrap_or_else(|| copy::scope(view.loc, view.group)),
                                false,
                            );
                        }
                    }
                }
            },
        );
    }

    fn reset(&self) {
        if let Some(host) = self.controls.upgrade() {
            clear_box_children(&host);
        }
        self.source.take();
        self.form.take();
        if let Some(button) = self.buttons.save.upgrade() {
            button.set_sensitive(false);
        }
        if let Some(button) = self.buttons.undo.upgrade() {
            button.set_visible(false);
        }
        if let Some(button) = self.buttons.refresh.upgrade() {
            button.set_label(tr(self.loc, "刷新", "Refresh"));
        }
    }

    fn editor_free(&self) -> bool {
        if self.coord.editor_dirty.get() {
            self.block(false);
            self.message(
                tr(
                    self.loc,
                    "请先处理配置编辑器中尚未保存的更改。",
                    "Finish the unsaved changes in the config editor first.",
                ),
                true,
            );
            return false;
        }
        true
    }

    pub(super) fn prepare(self: &Rc<Self>, undo: bool) {
        let Some(source) = self.source.borrow().clone() else {
            return;
        };
        let Some(form) = self.form.borrow().clone() else {
            return;
        };
        if (undo && (form.dirty() || !source.can_review_undo())) || (!undo && !form.dirty()) {
            return;
        }
        let Some(ticket) = self.start(tr(self.loc, "正在校验更改…", "Validating changes…"))
        else {
            return;
        };
        if !self.editor_free() {
            return;
        }
        let request = form.pending.borrow().clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                if undo {
                    source.recovery().await
                } else {
                    source.prepare(request).await
                }
            },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                match result {
                    Ok(review) => view.confirm(ticket, review, undo),
                    Err(err) => {
                        view.block(false);
                        view.message(copy::issue(view.loc, err), true);
                    }
                }
            },
        );
    }

    // Inactive controls normally cannot change. Accessibility or delayed
    // notifications must not submit an old draft under a different label.
    fn matches_draft(&self, review: &Review, undo: bool) -> bool {
        let agrees = self.form.borrow().as_ref().is_some_and(|form| {
            let pending = form.pending.borrow();
            if undo {
                return pending.is_empty() && form.undo;
            }
            pending.len() == review.changes().len()
                && review
                    .changes()
                    .iter()
                    .all(|c| pending.get(&c.key) == Some(&c.to))
        });
        if !agrees {
            self.block(false);
            self.message(
                tr(
                    self.loc,
                    "草稿已变化，请重新检查。",
                    "The draft changed. Review it again.",
                ),
                true,
            );
        }
        agrees
    }

    fn confirm(self: &Rc<Self>, ticket: u64, review: Review, undo: bool) {
        if !self.matches_draft(&review, undo) {
            return;
        }
        let Some(window) = self
            .status
            .upgrade()
            .and_then(|w| w.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            self.block(false);
            return;
        };
        let dialog: AlertDialog = copy::dialog(self.loc, &review, undo);
        self.dialog.replace(Some(dialog.downgrade()));
        let view = self.clone();
        dialog.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |choice| {
            view.dialog.take();
            if !view.current(ticket) {
                return;
            }
            if choice != "apply" || view.rt.read_only_mode {
                view.block(false);
                view.message(
                    tr(
                        view.loc,
                        "已取消，文件未更改。",
                        "Cancelled. The file is unchanged.",
                    ),
                    false,
                );
            } else if view.editor_free() && view.matches_draft(&review, undo) {
                view.commit(ticket, review);
            }
        });
    }

    fn commit(self: &Rc<Self>, ticket: u64, review: Review) {
        self.message(
            tr(
                self.loc,
                "正在保存并核对文件…",
                "Saving and verifying the file…",
            ),
            false,
        );
        let client = self.rt.niri.clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move { review.commit(client.as_ref()).await },
            move |result| {
                // The write may have completed even on readback failure or
                // while hidden. Retire the old source before allowing input.
                view.reset();
                if !view.current(ticket) {
                    return;
                }
                view.block(false);
                match result {
                    Ok(observed) => {
                        let summary = copy::saved(view.loc, observed);
                        view.coord.toast(summary);
                        view.load(Some(summary));
                        for peer in view.peers.0.borrow().iter().filter_map(Weak::upgrade) {
                            if !Rc::ptr_eq(&peer, &view) && peer.visible() {
                                peer.revisit();
                            }
                        }
                    }
                    Err(err) => view.message(copy::issue(view.loc, err), true),
                }
            },
        );
    }
}
