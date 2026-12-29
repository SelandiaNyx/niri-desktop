//! All mutation paths use an immutable reviewed request, a cancel-default
//! modal and a live selection check on acceptance. Keep the application alive
//! while committing and re-reading, without retaining the card or window.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAction as Action, FlatpakAppsReport as Report, FlatpakError as Error,
    FlatpakOutcome as Outcome, FlatpakReview as Review, apply_flatpak_action, update_all_flatpaks,
};
use std::rc::Rc;

use super::super::{View, error_text};
use super::{Confirmation, launch_and_reset, uninstall};
use crate::domains::storage_services::{confirm_destructive_with_cancel, confirm_suggested};

enum Request {
    One(Box<Review>, Action),
    Update(Report),
}

enum Completion {
    One(Outcome),
    Updated(Report),
}

impl Request {
    fn confirmation(&self, loc: UiLocale) -> Confirmation {
        match self {
            Self::One(review, Action::Uninstall) => uninstall::uninstall(review.app(), loc),
            Self::One(review, action) => launch_and_reset::confirmation(
                review.app(),
                review.peers(),
                *action,
                review.undo_is_redo() == Some(true),
                loc,
            ),
            Self::Update(report) => uninstall::update(report, loc),
        }
    }
}

impl View {
    fn window(&self, epoch: u64) -> Option<gtk4::Window> {
        if self.runtime.read_only_mode || self.epoch.get() != epoch {
            return None;
        }
        let host = self.split.upgrade().filter(|w| w.is_mapped())?;
        host.root()?.downcast().ok()
    }

    pub(in crate::domains::packages_security::flatpak_sandbox) fn confirm(
        self: &Rc<Self>,
        action: Option<Action>,
        epoch: u64,
    ) {
        if self.busy.get() {
            return;
        }
        let Some(window) = self.window(epoch) else {
            return;
        };
        let request = if let Some(action) = action {
            let Some(review) = self.review.borrow().clone() else {
                return;
            };
            if self.selected.borrow().as_ref() != Some(review.app()) {
                return;
            }
            Request::One(Box::new((*review).clone()), action)
        } else {
            let report = self.report.borrow();
            if !report.can_update() {
                return;
            }
            Request::Update(report.clone())
        };
        let confirmation = request.confirmation(self.loc);
        self.set_busy(true);
        let generation = self.coord.generation();
        let weak = Rc::downgrade(self);
        let submit = move || {
            let Some(v) = weak.upgrade() else { return };
            if v.coord.generation() != generation || v.window(epoch).is_none() {
                v.set_busy(false);
                return;
            }
            v.submit(request, epoch);
        };
        let weak = Rc::downgrade(self);
        let cancel = move || {
            if let Some(v) = weak.upgrade() {
                v.set_busy(false);
                v.message(tr(
                    v.loc,
                    "已取消，未发送操作。",
                    "Cancelled before submission.",
                ));
            }
        };
        if confirmation.destructive {
            confirm_destructive_with_cancel(
                Some(&window),
                confirmation.title,
                &confirmation.body,
                confirmation.accept,
                self.loc,
                submit,
                cancel,
            );
        } else {
            confirm_suggested(
                Some(&window),
                confirmation.title,
                &confirmation.body,
                confirmation.accept,
                self.loc,
                submit,
                cancel,
            );
        }
    }

    fn submit(self: &Rc<Self>, request: Request, epoch: u64) {
        let Some(window) = self.window(epoch) else {
            self.set_busy(false);
            return;
        };
        let hold = window.application().map(|app| app.hold());
        let loc = self.loc;
        let message = tr(
            loc,
            "正在处理并核实结果…",
            "Applying and checking the result…",
        );
        self.message(message);
        let notice = self.coord.progress_notice(message);
        let weak = Rc::downgrade(self);
        let task = async move {
            match request {
                Request::One(review, action) => apply_flatpak_action(&review, action)
                    .await
                    .map(Completion::One),
                Request::Update(report) => {
                    update_all_flatpaks(&report).await.map(Completion::Updated)
                }
            }
        };
        self.coord.spawn_scoped(&self.runtime, task, move |result| {
            let _hold = hold;
            drop(notice);
            let Some(view) = weak.upgrade() else { return };
            if view.epoch.get() != epoch {
                return;
            }
            view.set_busy(false);
            match result {
                Ok(Completion::One(Outcome::Permissions(review))) => {
                    let text = launch_and_reset::changed_permissions(
                        view.review.borrow().as_ref().map(|r| r.permissions()),
                        review.permissions(),
                        loc,
                    );
                    view.advance();
                    view.render_review(Rc::new(*review));
                    view.message(&text);
                }
                Ok(Completion::One(Outcome::Launch { new_instance })) => {
                    view.message(launch_and_reset::launch_message(new_instance, loc));
                }
                Ok(Completion::One(Outcome::Removed(report))) => {
                    let msg = tr(
                        loc,
                        "已核实所选版本已卸载，应用数据已保留。",
                        "Removal verified. App data was kept.",
                    );
                    view.loaded(report);
                    view.message(msg);
                    (view.sync)();
                }
                Ok(Completion::Updated(report)) => {
                    view.loaded(report);
                    view.message(tr(
                        loc,
                        "更新命令已完成，已重新读取安装列表。",
                        "Update commands completed. Installed versions have been refreshed.",
                    ));
                    (view.sync)();
                }
                Err(error) => {
                    let text = error_text(error, loc);
                    view.message(text);
                    if !matches!(error, Error::Cancelled | Error::Denied) {
                        if matches!(error, Error::Partial | Error::Readback | Error::Timeout) {
                            (view.sync)();
                        }
                        view.coord.toast(text);
                        view.reload(false);
                    }
                }
            }
        });
    }
}
