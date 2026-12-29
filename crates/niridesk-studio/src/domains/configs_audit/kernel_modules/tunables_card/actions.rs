//! Worker dispatch and review lifetime. A page change or changed editor
//! revokes an unsubmitted proposal, never an in-flight write. Completion
//! always verifies the outcome without replaying a failed request.

use super::{Issue, Scope, View, Workspace, labels};
use crate::domains::confirm_destructive;
use gtk4::prelude::*;
use niridesk_design::tr;
use std::{rc::Rc, time::Duration};

impl View {
    pub(super) fn reload_request(self: &Rc<Self>, button: &gtk4::Button) {
        if !self.gate.idle() || self.review.borrow().is_some() {
            return;
        }
        if !self.dirty() {
            self.load();
            return;
        }
        let ticket = self.gate.revoke();
        let weak = Rc::downgrade(self);
        let label = tr(self.loc, "放弃草稿并重新读取", "Discard draft and reload");
        confirm_destructive(
            Some(button),
            label,
            tr(
                self.loc,
                "当前这一组尚未提交的调整会被丢弃。",
                "Unsaved edits in this section will be discarded.",
            ),
            label,
            move || {
                if let Some(v) = weak
                    .upgrade()
                    .filter(|v| v.gate.allowed(ticket) && v.ui.badge.is_mapped())
                {
                    v.load();
                }
            },
        );
    }

    pub(super) fn load(self: &Rc<Self>) {
        let Some(job) = self.gate.start() else {
            return;
        };
        let group = self.group;
        self.stale.set(false);
        self.review.take();
        self.message(tr(
            self.loc,
            "正在读取当前值和开机设置…",
            "Reading live and startup settings…",
        ));
        self.refresh();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(move || Workspace::open(group)),
                )
                .await
                .ok()
                .and_then(Result::ok)
            },
            move |loaded| {
                let Some(v) = weak.upgrade().filter(|v| v.gate.finish(job)) else {
                    return;
                };
                if v.stale.get() {
                    v.refresh();
                    return;
                }
                if let Some(ws) = loaded {
                    v.present(ws.into());
                    v.message("");
                } else {
                    v.mark_stale();
                    v.message(labels::problem(Issue::Unavailable, v.loc));
                }
            },
        );
    }

    pub(super) fn prepare(self: &Rc<Self>, scope: Scope, undo: bool) {
        if !self.may_edit() || undo == self.dirty() {
            return;
        }
        let Some(ws) = self
            .baseline
            .borrow()
            .as_ref()
            .and_then(|s| s.source.clone())
        else {
            return;
        };
        let edit = self.draft();
        if (!undo && edit.is_none()) || (undo && !ws.can_undo(scope)) {
            return;
        }
        let Some(job) = self.gate.start() else {
            return;
        };
        let ticket = self.gate.revoke();
        self.message(tr(
            self.loc,
            "正在核对所选设置…",
            "Checking the selected settings…",
        ));
        self.refresh();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                if let Some(edit) = edit {
                    ws.review(scope, &edit).await
                } else {
                    ws.review_undo(scope).await
                }
            },
            move |result| {
                let Some(v) = weak.upgrade().filter(|v| v.gate.finish(job)) else {
                    return;
                };
                if !v.gate.allowed(ticket) || v.stale.get() {
                    if !v.stale.get() {
                        v.message("");
                    }
                    v.refresh();
                    return;
                }
                match result {
                    Ok(review) => {
                        v.ui.planned.set_text(&labels::summary(&review, v.loc));
                        v.ui.approve.set_label(labels::action(
                            review.scope(),
                            review.is_undo(),
                            v.loc,
                        ));
                        v.review.replace(Some(review));
                        v.message("");
                        v.refresh();
                    }
                    Err(e) => v.failed(e),
                }
            },
        );
    }

    pub(super) fn leave_review(&self) {
        self.gate.revoke();
        if self.review.take().is_some() {
            self.ui.planned.set_text("");
            self.refresh();
        }
    }

    pub(super) fn submit(self: &Rc<Self>) {
        if self.rt.read_only_mode
            || !self.gate.idle()
            || self.stale.get()
            || !self.ui.review.is_mapped()
        {
            return;
        }
        let Some(review) = self.review.take() else {
            return;
        };
        let Some(job) = self.gate.start() else {
            return;
        };
        self.message(tr(
            self.loc,
            "正在等待授权并核对结果…",
            "Waiting for authorization and verifying the result…",
        ));
        self.refresh();
        let weak = Rc::downgrade(self);
        let group = self.group;
        let undo = review.is_undo();
        let scope = review.scope();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                review.apply().await?;
                tokio::task::spawn_blocking(move || Workspace::open(group))
                    .await
                    .map_err(|_| Issue::Unverified)
            },
            move |result| {
                let Some(v) = weak.upgrade().filter(|v| v.gate.finish(job)) else {
                    return;
                };
                match result {
                    Ok(ws) => {
                        let notice = labels::done(scope, undo, v.loc);
                        if v.stale.get() {
                            // A second editor changed a document while this job
                            // was in flight. Never present its stale readback.
                            v.load();
                        } else {
                            v.present(ws.into());
                            v.message(notice);
                        }
                        v.coord.toast(notice);
                        if scope == Scope::Startup {
                            v.hooks.trigger_refresh_editor_catalog();
                            v.hooks.trigger_refresh_backup_archive();
                        }
                    }
                    Err(e) => v.failed(e),
                }
            },
        );
    }

    fn failed(&self, issue: Issue) {
        if matches!(issue, Issue::Changed | Issue::Unverified | Issue::NoUndo) {
            self.mark_stale();
        } else {
            self.refresh();
        }
        self.message(labels::problem(issue, self.loc));
    }
}
