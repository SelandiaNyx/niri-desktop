//! A time service may be running but disabled at boot, or vice versa.
//! Never route either switch through SetNTP. Restore the previous widget
//! value while reviewing, and publish only a fresh service observation.
//! The passive clock badge does not authorize a service operation.

use super::super::format::{PolkitOutcome, ntp_badge_spec, ntp_toggle_feedback};
use super::{
    DomainCoordinator, Gate, StudioRuntime, TimezoneCardWidgets, UiLocale, WeakRef, message,
    messages, review, tr,
};
use crate::domains::set_badge_state;
use gtk4::{glib::Propagation, prelude::*};
use niridesk_sys::{
    TimeSyncChange as Change, TimeSyncField as Field, TimeSyncIssue as E, TimeSyncStatus as Status,
    read_time_sync_status,
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

pub(super) struct View {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    owner: Cell<u64>,
    generation: u64,
    gate: Gate,
    updating: Cell<bool>,
    state: RefCell<Option<Status>>,
    running: WeakRef<gtk4::Switch>,
    startup: WeakRef<gtk4::Switch>,
    row: WeakRef<gtk4::Widget>,
    read: WeakRef<gtk4::Button>,
    undo: WeakRef<gtk4::Button>,
    unit: WeakRef<gtk4::Label>,
    badge: WeakRef<gtk4::Label>,
    feedback: WeakRef<gtk4::Label>,
}

fn switch_value(widget: &gtk4::Switch, updating: &Cell<bool>, value: bool) {
    // set_active can emit state-set recursively. Only user actions may
    // prepare a review, including on switches changed through a11y.
    let prev = updating.replace(true);
    widget.set_active(value);
    widget.set_state(value);
    updating.set(prev);
}

impl View {
    fn current(&self) -> bool {
        self.coord.generation() == self.generation
            && self.rt.time_sync_history.owns(self.owner.get())
    }
    fn inverse(&self) -> Option<Change> {
        self.rt
            .time_sync_history
            .inverse()
            .filter(|p| self.state.borrow().as_ref().is_some_and(|s| p.matches(s)))
    }

    fn controls(&self) {
        let ready = self.current() && !self.gate.busy.get() && !self.rt.time_sync_history.pending();
        let enabled = ready && !self.rt.read_only_mode;
        if let Some(button) = self.read.upgrade() {
            button.set_sensitive(ready);
        }
        if let Some(button) = self.undo.upgrade() {
            let exists = self.inverse().is_some();
            button.set_visible(exists && !self.rt.read_only_mode);
            button.set_sensitive(enabled && exists);
        }
        for (switch, field) in [
            (&self.running, Field::Running),
            (&self.startup, Field::Startup),
        ] {
            if let Some(switch) = switch.upgrade() {
                let known = self
                    .state
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| s.issue().is_none() && s.value(field).is_some());
                switch.set_sensitive(enabled && known);
            }
        }
    }

    fn running(&self, running: Option<bool>, synced: Option<bool>) {
        if let Some(label) = self.badge.upgrade() {
            let spec = ntp_badge_spec(running, synced, self.loc);
            set_badge_state(&label, spec.kind, spec.text);
        }
        if let Some(sw) = self.running.upgrade() {
            switch_value(&sw, &self.updating, running.unwrap_or(false));
        }
    }
    pub(super) fn passive(&self, running: Option<bool>, synced: Option<bool>) {
        if self.current()
            && self.gate.epoch.get() == 0
            && self.state.borrow().is_none()
            && !self.rt.time_sync_history.pending()
        {
            self.running(running, synced);
        }
    }

    fn render(&self, status: Status) {
        self.running(status.value(Field::Running), status.synchronized());
        let startup = status.value(Field::Startup);
        if let Some(row) = self.row.upgrade() {
            row.set_visible(startup.is_some());
        }
        if let Some(sw) = self.startup.upgrade() {
            switch_value(&sw, &self.updating, startup.unwrap_or(false));
        }
        let text = match (status.unit(), startup) {
            (Some(unit), None) => format!(
                "{unit}\n{}",
                tr(
                    self.loc,
                    "开机方式由系统管理。",
                    "Startup is managed by the system."
                )
            ),
            (Some(unit), Some(_)) => unit.to_owned(),
            (None, _) => tr(self.loc, "未选择校时服务", "No time service selected").to_owned(),
        };
        message(&self.unit, &text, false);
        let issue = status.issue();
        self.state.replace(Some(status));
        message(
            &self.feedback,
            issue.map_or("", |e| messages::clock(self.loc, e)),
            issue.is_some(),
        );
        self.controls();
    }

    fn read(self: &Rc<Self>) {
        if !self.current() || self.rt.time_sync_history.pending() {
            return;
        }
        let Some(epoch) = self.gate.begin() else {
            return;
        };
        self.controls();
        message(
            &self.feedback,
            tr(
                self.loc,
                "正在核对服务和开机设置…",
                "Checking the service and boot settings…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        let inverse = self.rt.time_sync_history.inverse();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                match inverse {
                    Some(plan) => plan.refresh().await,
                    None => read_time_sync_status().await,
                }
            },
            move |status| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.current() && v.gate.current(epoch))
                else {
                    return;
                };
                view.gate.release();
                view.render(status);
            },
        );
    }

    fn start(self: &Rc<Self>, request: Option<(Field, bool)>) {
        if self.rt.read_only_mode
            || !self.current()
            || self.rt.time_sync_history.pending()
            || !self.read.upgrade().is_some_and(|b| b.is_mapped())
        {
            return;
        }
        let Some(state) = self.state.borrow().clone().filter(|s| s.issue().is_none()) else {
            return;
        };
        let Some(epoch) = self.gate.begin() else {
            return;
        };
        self.controls();
        message(&self.feedback, "", false);
        let Some((field, target)) = request else {
            self.review(epoch, self.inverse().ok_or(E::Changed), true);
            return;
        };
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move { state.prepare(field, target).await },
            move |plan| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.current() && v.gate.current(epoch))
                else {
                    return;
                };
                view.review(epoch, plan, false);
            },
        );
    }

    fn review(self: &Rc<Self>, epoch: u64, result: Result<Change, E>, undo: bool) {
        let plan = match result {
            Ok(p) => p,
            Err(e) => {
                self.gate.release();
                self.failure(e);
                return;
            }
        };
        let Some(anchor) = self.read.upgrade() else {
            return;
        };
        let heading = if undo {
            tr(self.loc, "撤销校时服务更改", "Undo time service change")
        } else {
            tr(self.loc, "更改校时服务", "Change time service")
        };
        let effect = messages::effect(self.loc, plan.field(), plan.target());
        let unit = plan.unit();
        let weak = Rc::downgrade(self);
        review(
            anchor.upcast_ref(),
            self.loc,
            heading,
            effect,
            unit,
            move |confirmed| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.current() && v.gate.current(epoch))
                else {
                    return;
                };
                if !confirmed
                    || view.rt.read_only_mode
                    || !view.read.upgrade().is_some_and(|b| b.is_mapped())
                {
                    view.gate.release();
                    view.controls();
                    return;
                }
                view.commit(plan, undo);
            },
        );
    }

    fn commit(&self, plan: Change, undo: bool) {
        let slot = self.rt.time_sync_history.clone();
        let Some(ticket) = slot.begin(self.owner.get()) else {
            self.gate.release();
            self.controls();
            return;
        };
        let effect = (plan.field(), plan.target());
        message(
            &self.feedback,
            tr(
                self.loc,
                "正在等待授权并核对结果…",
                "Waiting for authorization and checking the result…",
            ),
            false,
        );
        self.rt.spawn_on_main(plan.apply(), move |out| {
            let preserve = matches!(out.inverse, Err(E::Cancelled | E::Unauthorized | E::Busy));
            let inverse = if undo {
                None
            } else {
                out.inverse.as_ref().ok().cloned()
            };
            slot.finish(
                ticket,
                preserve,
                inverse,
                (out.status, out.inverse.map(|_| effect)),
            );
        });
    }

    fn failure(&self, issue: E) {
        if matches!(
            issue,
            E::Changed | E::Unconfirmed | E::NoUndo | E::Custom | E::Multiple | E::Missing
        ) {
            self.state.take();
        }
        message(
            &self.feedback,
            messages::clock(self.loc, issue),
            issue != E::Cancelled,
        );
        self.controls();
    }
    fn finish(&self, status: Status, outcome: Result<(Field, bool), E>) {
        self.gate.release();
        self.render(status);
        let text = match outcome {
            Ok((Field::Running, value)) => {
                ntp_toggle_feedback(PolkitOutcome::Applied, value, self.loc).message
            }
            Ok((Field::Startup, true)) => tr(
                self.loc,
                "已设置开机启动，当前运行状态未变。",
                "Startup enabled. The running state is unchanged.",
            ),
            Ok((Field::Startup, false)) => tr(
                self.loc,
                "已取消开机启动，当前运行状态未变。",
                "Startup disabled. The running state is unchanged.",
            ),
            Err(issue) => {
                self.failure(issue);
                return;
            }
        };
        message(&self.feedback, text, false);
    }
}

pub(super) fn wire(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    ui: &TimezoneCardWidgets,
    loc: UiLocale,
) -> Weak<View> {
    let view = Rc::new(View {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        owner: Cell::new(0),
        generation: coord.generation(),
        gate: Gate::default(),
        updating: Cell::new(false),
        state: RefCell::new(None),
        running: ui.ntp_switch.downgrade(),
        startup: ui.ntp_startup.downgrade(),
        row: ui.ntp_startup_row.downgrade(),
        read: ui.read_ntp.downgrade(),
        undo: ui.undo_ntp.downgrade(),
        unit: ui.ntp_unit.downgrade(),
        badge: ui.ntp_badge.downgrade(),
        feedback: ui.ntp_message.downgrade(),
    });
    let weak = Rc::downgrade(&view);
    let owner = rt.time_sync_history.attach(move |(status, result)| {
        let Some(view) = weak.upgrade().filter(|v| v.current()) else {
            return false;
        };
        view.finish(status, result);
        true
    });
    view.owner.set(owner);
    let weak = Rc::downgrade(&view);
    ui.undo_ntp.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade() {
            v.start(None)
        }
    });
    for (switch, field) in [
        (&ui.ntp_switch, Field::Running),
        (&ui.ntp_startup, Field::Startup),
    ] {
        let weak = Rc::downgrade(&view);
        switch.connect_state_set(move |sw, target| {
            let Some(view) = weak.upgrade() else {
                return Propagation::Stop;
            };
            if view.updating.get() {
                return Propagation::Proceed;
            }
            let previous = view.state.borrow().as_ref().and_then(|s| s.value(field));
            switch_value(sw, &view.updating, previous.unwrap_or_else(|| sw.state()));
            if previous == Some(!target) {
                view.start(Some((field, target)));
            }
            Propagation::Stop
        });
    }
    ui.read_ntp.set_visible(true);
    if let Some((status, result)) = rt.time_sync_history.take_unread(owner) {
        view.finish(status, result);
    } else if rt.time_sync_history.pending() {
        view.controls();
        message(
            &view.unit,
            tr(
                loc,
                "正在等待校时服务更改结果…",
                "Waiting for the time service change…",
            ),
            false,
        );
    } else if rt.time_sync_history.inverse().is_some() {
        view.read();
    } else {
        view.controls();
    }
    let weak = Rc::downgrade(&view);
    ui.read_ntp.connect_clicked(move |_| view.read());
    weak
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendering_and_restoring_both_switches_cannot_dispatch_another_action() {
        crate::run_on_adw_test_thread(|| {
            let guard = Rc::new(Cell::new(false));
            let calls = Rc::new(Cell::new(0));
            let run = gtk4::Switch::new();
            let boot = gtk4::Switch::new();
            for sw in [&run, &boot] {
                let guard = guard.clone();
                let calls = calls.clone();
                sw.connect_state_set(move |sw, want| {
                    if guard.get() {
                        return Propagation::Proceed;
                    }
                    calls.set(calls.get() + 1);
                    switch_value(sw, &guard, !want);
                    Propagation::Stop
                });
            }
            switch_value(&run, &guard, true);
            switch_value(&boot, &guard, false);
            assert_eq!(calls.get(), 0);
            boot.set_active(true);
            assert_eq!(calls.get(), 1);
            assert!(run.is_active() && !boot.is_active());
            run.set_active(false);
            assert_eq!(calls.get(), 2);
            assert!(run.is_active() && !boot.is_active());
        });
    }
}
