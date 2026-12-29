//! GTK review and completion protocol. An in-flight activation survives
//! recreation of the page. A stale read, a dismissed dialog or a detached
//! view cannot trigger a second authorization or draw an optimistic value.

use super::{Change, Field, Issue, Kind, Status, View, index, messages, switch_value};
use crate::domains::{
    BadgeKind, set_badge_state,
    storage_services::{confirm_destructive_with_cancel, confirm_suggested},
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::read_maintenance_status;
use std::rc::Rc;

fn message(slot: &glib::WeakRef<gtk4::Label>, text: &str, warn: bool) {
    if let Some(label) = slot.upgrade() {
        label.set_text(text);
        if warn {
            label.add_css_class("error")
        } else {
            label.remove_css_class("error")
        }
        label.set_visible(!text.is_empty());
    }
}

impl View {
    pub(super) fn current(&self) -> bool {
        self.coord.generation() == self.generation
            && self.rt.maintenance_history[index(self.kind)].owns(self.owner.get())
    }
    fn active(&self, epoch: u64) -> bool {
        self.current() && self.busy.get() && self.epoch.get() == epoch
    }
    fn inverse(&self) -> Option<Change> {
        self.rt.maintenance_history[index(self.kind)]
            .inverse()
            .filter(|change| {
                self.state
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| change.matches(s))
            })
    }
    fn controls(&self) {
        let allowed = self.current()
            && !self.busy.get()
            && !self.rt.read_only_mode
            && !self.rt.maintenance_history[index(self.kind)].pending();
        for (field, widget) in [
            (Field::Running, &self.running),
            (Field::Startup, &self.startup),
        ] {
            if let Some(sw) = widget.upgrade() {
                let known = self
                    .state
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| s.issue(field).is_none() && s.value(field).is_some());
                sw.set_sensitive(allowed && known);
            }
        }
        if let Some(btn) = self.undo.upgrade() {
            let visible = !self.rt.read_only_mode && self.inverse().is_some();
            btn.set_visible(visible);
            btn.set_sensitive(allowed && visible);
        }
    }
    fn begin(&self) -> Option<u64> {
        if !self.current()
            || self.rt.maintenance_history[index(self.kind)].pending()
            || self.busy.replace(true)
        {
            return None;
        }
        let next = self.epoch.get().wrapping_add(1);
        self.epoch.set(next);
        self.controls();
        Some(next)
    }
    fn release(&self) {
        self.busy.set(false);
        self.controls();
    }
    fn render(&self, status: Status) {
        let loc = self.loc;
        if let Some(badge) = self.badge.upgrade() {
            let (tone, text) = match status.value(Field::Running) {
                Some(true) if self.kind == Kind::Trim => {
                    (BadgeKind::Ok, tr(loc, "计划开启", "Timer on"))
                }
                Some(true) => (BadgeKind::Ok, tr(loc, "运行中", "Running")),
                Some(false) => (BadgeKind::Neutral, tr(loc, "未运行", "Stopped")),
                None => (BadgeKind::Warn, tr(loc, "未知", "Unknown")),
            };
            set_badge_state(&badge, tone, text);
        }
        for (field, widget) in [
            (Field::Running, &self.running),
            (Field::Startup, &self.startup),
        ] {
            if let Some(sw) = widget.upgrade() {
                let value = status.value(field);
                // Never display an inactive switch as the result of a
                // missing package, failed service or unreadable state.
                sw.set_visible(value.is_some());
                if let Some(value) = value {
                    switch_value(&sw, &self.updating, value)
                }
            }
        }
        let reason = status
            .issue(Field::Running)
            .or_else(|| status.issue(Field::Startup));
        let text = if self.rt.read_only_mode {
            tr(loc, "只读预览", "Read-only preview")
        } else if let Some(reason) = reason {
            messages::issue(reason, loc)
        } else {
            ""
        };
        message(&self.hint, text, false);
        self.state.replace(Some(status));
        self.release();
    }
    pub(super) fn refresh(self: &Rc<Self>) {
        let Some(epoch) = self.begin() else { return };
        message(
            &self.feedback,
            tr(self.loc, "正在刷新…", "Refreshing…"),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            read_maintenance_status(self.kind),
            move |status| {
                if let Some(view) = weak.upgrade().filter(|v| v.active(epoch)) {
                    view.render(status);
                    message(&view.feedback, "", false);
                }
            },
        );
    }
    pub(super) fn start(self: &Rc<Self>, request: Option<(Field, bool)>) {
        if self.rt.read_only_mode || !self.row.upgrade().is_some_and(|w| w.is_mapped()) {
            return;
        }
        let Some(state) = self.state.borrow().clone() else {
            return;
        };
        let Some(epoch) = self.begin() else { return };
        let Some((field, want)) = request else {
            self.review(epoch, self.inverse().ok_or(Issue::Changed), true);
            return;
        };
        let weak = Rc::downgrade(self);
        message(
            &self.feedback,
            tr(
                self.loc,
                "正在核对服务来源和关联项…",
                "Checking the service and its companion…",
            ),
            false,
        );
        self.coord.spawn_scoped(
            &self.rt,
            async move { state.prepare(field, want).await },
            move |result| {
                if let Some(view) = weak.upgrade().filter(|v| v.active(epoch)) {
                    view.review(epoch, result, false)
                }
            },
        );
    }
    fn failure(&self, reason: Issue) {
        if !matches!(reason, Issue::Cancelled | Issue::Denied) {
            // Keep the latest badge visible, but a stale baseline cannot
            // authorize a new request until the user refreshes it.
            self.state.take();
        }
        message(
            &self.feedback,
            messages::issue(reason, self.loc),
            reason != Issue::Cancelled,
        );
        self.release();
    }
    fn review(self: &Rc<Self>, epoch: u64, result: Result<Change, Issue>, undo: bool) {
        let change = match result {
            Ok(plan) => plan,
            Err(issue) => return self.failure(issue),
        };
        let Some(row) = self.row.upgrade().filter(|r| r.is_mapped()) else {
            self.release();
            return;
        };
        let loc = self.loc;
        let unit = self.kind.unit();
        let heading = messages::name(self.kind, loc);
        let step = messages::transition(change.field(), change.target(), loc);
        let impact = messages::impact(
            self.kind,
            change.field(),
            change.target(),
            change.companion_running(),
            loc,
        );
        let body = format!("{unit}\n{step}\n\n{impact}");
        let accept = if undo {
            tr(loc, "授权恢复开关", "Authorize restore")
        } else {
            tr(loc, "授权更改", "Authorize change")
        };
        let warn = self.kind == Kind::Memory || change.target();
        let weak = Rc::downgrade(self);
        let declined = weak.clone();
        let apply = move || {
            let Some(view) = weak.upgrade().filter(|v| v.active(epoch)) else {
                return;
            };
            if view.rt.read_only_mode || !view.row.upgrade().is_some_and(|r| r.is_mapped()) {
                view.release();
                return;
            }
            view.write(change, undo);
        };
        let cancel = move || {
            if let Some(view) = declined.upgrade().filter(|v| v.active(epoch)) {
                message(&view.feedback, "", false);
                view.release();
            }
        };
        message(&self.feedback, "", false);
        if warn {
            confirm_destructive_with_cancel(Some(&row), heading, &body, accept, loc, apply, cancel);
        } else {
            confirm_suggested(Some(&row), heading, &body, accept, loc, apply, cancel);
        }
    }

    pub(super) fn waiting(&self) {
        self.controls();
        message(
            &self.feedback,
            tr(
                self.loc,
                "等待授权并核对状态…",
                "Waiting for authorization and verifying the result…",
            ),
            false,
        );
    }
    fn write(&self, plan: Change, undo: bool) {
        let slot = self.rt.maintenance_history[index(self.kind)].clone();
        let Some(ticket) = slot.begin(self.owner.get()) else {
            self.release();
            return;
        };
        let field = plan.field();
        let target = plan.target();
        self.waiting();
        // The writer belongs to the window, not this generation of the
        // card. A replacement card observes the same completion ticket.
        self.rt.spawn_on_main(plan.apply(), move |outcome| {
            let preserve = matches!(
                outcome.result,
                Err(Issue::Cancelled | Issue::Denied | Issue::Busy)
            );
            let inverse = if undo {
                None
            } else {
                outcome.result.as_ref().ok().cloned().flatten()
            };
            slot.finish(
                ticket,
                preserve,
                inverse,
                (
                    outcome.status,
                    field,
                    target,
                    outcome.result.map(|change| change.is_some()),
                ),
            );
        });
    }
    pub(super) fn finish(
        &self,
        status: Status,
        field: Field,
        value: bool,
        result: Result<bool, Issue>,
    ) {
        self.render(status);
        match result {
            Ok(undo_available) => {
                let effect = messages::transition(field, value, self.loc);
                let note = if undo_available {
                    tr(self.loc, "已核实", "Verified")
                } else {
                    tr(
                        self.loc,
                        "已核实。相关状态无法一并恢复。",
                        "Verified. Related state cannot be restored together.",
                    )
                };
                message(&self.feedback, &format!("{effect} · {note}"), false);
            }
            Err(reason) => self.failure(reason),
        }
    }
}
