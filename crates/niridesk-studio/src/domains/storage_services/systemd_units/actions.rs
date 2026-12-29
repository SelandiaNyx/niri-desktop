//! Shared confirmation and readback for service, timer and application panels.
//! A control never keeps its GTK owner alive. Changing scope, closing the details
//! panel or rebuilding the window invalidates a pending confirmation. Once accepted,
//! keep the app alive through both mutation and verification, even if its view closes.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    ServiceOutcome, ServicePlan, SystemdUnitAction, apply_service_action,
    prepare_package_service_action, prepare_service_action, prepare_service_enablement,
    prepare_service_undo, prepare_timer_run,
};

use super::super::{confirm_destructive_with_cancel, confirm_suggested};
use super::copy::{error_text, review, status_text};
use super::units_card::View;

#[derive(Clone, Copy)]
pub(super) enum Intent {
    Action(SystemdUnitAction),
    Startup,
    RunTimer,
    UndoStartup,
}

impl View {
    fn current_window(&self, epoch: u64) -> Option<gtk4::Window> {
        if self.runtime.read_only_mode || self.epoch.get() != epoch {
            return None;
        }
        let host = self.host.upgrade().filter(|host| host.is_mapped())?;
        host.root()?.downcast::<gtk4::Window>().ok()
    }

    pub fn undo_last(self: &Rc<Self>) {
        if self.busy.get() || self.runtime.read_only_mode {
            return;
        }
        let pending = self.undo.borrow().clone();
        if let Some(plan) = pending {
            self.set_busy(true);
            self.confirm(self.epoch.get(), plan);
        } else if let Some(unit) = self.inventory.borrow().last_change.clone() {
            self.request(unit, self.user.get(), Intent::UndoStartup);
        }
    }

    pub fn request(self: &Rc<Self>, unit: String, user: bool, intent: Intent) {
        let epoch = self.epoch.get();
        if self.busy.get() || self.user.get() != user || self.current_window(epoch).is_none() {
            return;
        }
        self.set_busy(true);
        self.message(tr(
            self.loc,
            "正在核对单元身份与当前状态…",
            "Checking identity and current state…",
        ));
        let weak = Rc::downgrade(self);
        let package = self.source.package().map(str::to_owned);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                match intent {
                    Intent::Action(action) => match package {
                        Some(pkg) => {
                            prepare_package_service_action(&pkg, &unit, user, action).await
                        }
                        None => prepare_service_action(&unit, user, action).await,
                    },
                    Intent::Startup => {
                        prepare_service_enablement(&unit, user, package.as_deref()).await
                    }
                    Intent::RunTimer => prepare_timer_run(&unit, user).await,
                    Intent::UndoStartup => prepare_service_undo(&unit, user).await,
                }
            },
            move |result| {
                let Some(view) = weak.upgrade() else {
                    return;
                };
                match result {
                    Ok(plan) => view.confirm(epoch, plan),
                    Err(error) => {
                        view.set_busy(false);
                        view.message(&error_text(&error, view.loc));
                        view.reload();
                    }
                }
            },
        );
    }

    fn confirm(self: &Rc<Self>, epoch: u64, plan: ServicePlan) {
        let Some(window) = self.current_window(epoch) else {
            self.set_busy(false);
            self.message("");
            return;
        };
        // A newly selected application must not inherit another panel's review.
        if plan.user_scope() != self.user.get()
            || self
                .source
                .package()
                .is_some_and(|name| plan.package() != Some(name))
        {
            self.set_busy(false);
            self.message("");
            return;
        }
        self.message("");
        let (heading, body, label) = review(&plan, self.loc);
        let destructive = matches!(
            plan.action(),
            SystemdUnitAction::Stop | SystemdUnitAction::Disable | SystemdUnitAction::Restart
        );
        let generation = self.coord.generation();
        let weak = Rc::downgrade(self);
        let accept = move || {
            let Some(view) = weak.upgrade() else {
                return;
            };
            if generation != view.coord.generation() || view.current_window(epoch).is_none() {
                view.set_busy(false);
                return;
            }
            view.apply(plan);
        };
        let weak = Rc::downgrade(self);
        let cancel = move || {
            if let Some(view) = weak.upgrade() {
                view.set_busy(false);
                view.message(tr(
                    view.loc,
                    "已取消，未发送操作。",
                    "Cancelled before submission.",
                ));
            }
        };
        if destructive {
            confirm_destructive_with_cancel(
                Some(&window),
                &heading,
                &body,
                label,
                self.loc,
                accept,
                cancel,
            );
        } else {
            confirm_suggested(
                Some(&window),
                &heading,
                &body,
                label,
                self.loc,
                accept,
                cancel,
            );
        }
    }

    fn apply(self: &Rc<Self>, plan: ServicePlan) {
        let Some(window) = self.current_window(self.epoch.get()) else {
            self.set_busy(false);
            return;
        };
        let hold = window.application().map(|app| app.hold());
        let msg = tr(
            self.loc,
            "正在执行并核实结果…",
            "Applying and checking the result…",
        );
        self.message(msg);
        let notice = self.coord.progress_notice(msg);
        let weak = Rc::downgrade(self);
        let unit = plan.unit().to_owned();
        let before = status_text(plan.before(), self.loc);
        let oneshot = plan.is_oneshot()
            && matches!(
                plan.action(),
                SystemdUnitAction::Start | SystemdUnitAction::Restart
            );
        self.coord
            .spawn_scoped(&self.runtime, apply_service_action(plan), move |outcome| {
                drop(notice);
                let _hold = hold;
                if let Some(view) = weak.upgrade() {
                    view.finish(&unit, &before, oneshot, outcome);
                }
            });
    }

    fn finish(self: &Rc<Self>, unit: &str, before: &str, oneshot: bool, outcome: ServiceOutcome) {
        let loc = self.loc;
        let after = outcome.after.as_ref().map(|state| status_text(state, loc));
        let observed = after
            .as_deref()
            .unwrap_or(tr(loc, "无法确认", "Unconfirmed"));
        let result = match outcome.result {
            Ok(()) => {
                *self.undo.borrow_mut() = outcome.undo;
                if oneshot {
                    tr(loc, "一次性任务已完成。", "The one-time job completed.").to_owned()
                } else {
                    tr(loc, "已核实结果。", "Result verified.").to_owned()
                }
            }
            Err(error) => error_text(&error, loc),
        };
        self.set_busy(false);
        self.message(&format!("{unit} · {before} → {observed}\n{result}"));
        self.coord.toast(&result);
        self.reload();
    }
}
