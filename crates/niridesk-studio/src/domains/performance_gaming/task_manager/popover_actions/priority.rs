//! Priority requests use a live thread preflight. The first click can
//! lower priority immediately. An elevation always needs a separate,
//! expiring acceptance of exactly the reviewed change in this popover.
//! Closing, refreshing or rebuilding the popover cancels pending consent.

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_sys::{
    PriorityError,
    process_ctrl::{PriorityReview, PriorityStep, authorize_priority, begin_priority},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use super::super::{
    ProcRefreshWeakSlot,
    action::{Action, inline::Dismiss},
};
use super::{
    PopoverActionsCtx,
    feedback::{
        ActionEnv, format_renice_cancelled_msg, format_renice_confirm_heading,
        format_renice_err_msg, format_renice_ok_msg, format_renice_scope,
    },
};
use crate::domains::process_actions::priority_issue;

struct Controller {
    env: ActionEnv,
    refresh: ProcRefreshWeakSlot,
    serial: Cell<u64>,
    name: String,
    pending: RefCell<Option<Dismiss>>,
}

/// Owned only by the current answer callback. A cancel, redraw or
/// disappearing popover drops that callback and removes its timer.
#[derive(Default)]
struct Expiry(Cell<Option<glib::SourceId>>);

impl Drop for Expiry {
    fn drop(&mut self) {
        if let Some(source) = self.0.take() {
            source.remove();
        }
    }
}

impl Controller {
    fn active(&self) -> bool {
        !self.env.rt.read_only_mode
            && !self.env.rt.gallery
            && self.env.coord.generation() == self.env.generation
            && self
                .env
                .root_w
                .upgrade()
                .is_some_and(|root| root.is_mapped())
    }

    fn status(&self, text: &str) {
        if let Some(label) = self.env.pop_msg_lbl.upgrade() {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }

    fn retire(&self) {
        self.serial.set(self.serial.get().wrapping_add(1));
        if let Some(pending) = self.pending.take() {
            pending.cancel();
        }
        self.status("");
    }

    fn start(self: &Rc<Self>, nice: i32) {
        if !self.active() {
            return;
        }
        let loc = self.env.loc;
        let Some(flight) = self.env.begin() else {
            self.status(tr(
                loc,
                "正在处理上一次操作。",
                "A previous request is still in progress.",
            ));
            return;
        };
        let ticket = self.serial.get();
        self.status(tr(
            loc,
            "正在检查线程优先级…",
            "Checking thread priorities…",
        ));
        let controller = Rc::clone(self);
        self.env.coord.spawn_scoped(
            &self.env.rt,
            begin_priority(self.env.target, nice),
            move |result| match result {
                Ok(PriorityStep::NeedsAuthorization(review)) => {
                    if controller.serial.get() == ticket && controller.active() && flight.current()
                    {
                        controller.offer(review, flight);
                    }
                }
                other => {
                    drop(flight);
                    controller.finish(nice, other);
                }
            },
        );
    }

    fn offer(self: &Rc<Self>, review: PriorityReview, flight: Action) {
        let Some(root) = self.env.root_w.upgrade() else {
            return;
        };
        let loc = self.env.loc;
        let heading = format_renice_confirm_heading(loc, &self.name, review.pid(), review.nice());
        let explanation = format_renice_scope(
            loc,
            review.thread_count(),
            review.changed_count(),
            review.raised_count(),
        );
        let remaining = review.remaining_ms();
        if remaining == 0 {
            self.expired();
            return;
        }
        self.status("");
        let expiry = Rc::new(Expiry::default());
        let live = Rc::clone(&expiry);
        let controller = Rc::clone(self);
        let Some(prompt) = flight.review_inline(
            &root,
            &heading,
            &explanation,
            tr(loc, "授权并应用", "Authorize & Apply"),
            move |flight| {
                drop(live);
                controller.accept(review, flight);
            },
        ) else {
            return;
        };
        self.pending.replace(Some(prompt));
        let weak = Rc::downgrade(self);
        let token = Rc::downgrade(&expiry);
        let timer = glib::timeout_add_local_once(Duration::from_millis(remaining), move || {
            if let Some(expiry) = token.upgrade() {
                expiry.0.take();
                if let Some(controller) = weak.upgrade() {
                    controller.expired();
                }
            }
        });
        expiry.0.set(Some(timer));
    }

    fn expired(&self) {
        self.retire();
        if self.active() {
            self.status(tr(
                self.env.loc,
                "确认已过期，请重新选择优先级。",
                "The review expired. Select a priority again.",
            ));
        }
    }

    fn accept(self: &Rc<Self>, review: PriorityReview, flight: Action) {
        self.pending.take();
        if !self.active() || !flight.current() || review.pid() != self.env.target.pid() {
            return;
        }
        if review.remaining_ms() == 0 {
            self.expired();
            return;
        }
        let nice = review.nice();
        self.status(tr(
            self.env.loc,
            "正在等待管理员授权…",
            "Waiting for administrator approval…",
        ));
        let controller = Rc::clone(self);
        self.env
            .coord
            .spawn_scoped(&self.env.rt, authorize_priority(review), move |result| {
                drop(flight);
                controller.finish(nice, result.map(|()| PriorityStep::Applied));
            });
    }

    fn finish(&self, nice: i32, result: Result<PriorityStep, PriorityError>) {
        let loc = self.env.loc;
        let (message, refresh) = match result {
            Ok(PriorityStep::Applied) => {
                (format_renice_ok_msg(loc, self.env.target.pid(), nice), true)
            }
            Ok(PriorityStep::Unchanged) => (
                tr(
                    loc,
                    "线程已是所选优先级。",
                    "All threads already have this priority.",
                )
                .to_owned(),
                true,
            ),
            Ok(PriorityStep::NeedsAuthorization(_)) => return,
            Err(PriorityError::Cancelled) => (format_renice_cancelled_msg(loc), false),
            // On a race, timeout or partial write, retire the previous
            // selection and read back. Never infer success or retry here.
            Err(error) => (
                format_renice_err_msg(loc, priority_issue(loc, &error)),
                true,
            ),
        };
        if refresh {
            self.env.dirty_flag.set(true);
        }
        let visible = self.env.publish_feedback(&message, refresh);
        if refresh
            && (!visible || !self.active())
            && let Some(slot) = self.refresh.upgrade()
            && let Some(run) = slot.borrow().clone()
        {
            run();
        }
    }
}

pub(super) fn wire_priority_actions(env: &ActionEnv, ctx: &PopoverActionsCtx<'_>, name: &str) {
    let controller = Rc::new(Controller {
        env: env.clone(),
        refresh: ctx.refresh_slot.clone(),
        name: name.to_owned(),
        serial: Cell::new(0),
        pending: RefCell::default(),
    });
    for (nice, button) in ctx.prio_btns.borrow().iter() {
        let nice = *nice;
        let controller = Rc::clone(&controller);
        button.connect_clicked(move |_| controller.start(nice));
    }
    let action = Rc::clone(&controller);
    ctx.pop_refresh_btn
        .connect_clicked(move |_| action.retire());
    ctx.root.connect_unmap(move |_| controller.retire());
}
