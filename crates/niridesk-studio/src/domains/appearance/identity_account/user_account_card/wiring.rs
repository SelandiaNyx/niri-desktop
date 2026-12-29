//! Session-only login shell state. A new read, dialog or write owns one
//! ticket. Confirmation consumes its exact review once. Every response
//! checks both the card ticket and the enclosing Studio UI generation.
//! No live account lookups or command execution occur on the GTK thread.

use super::apply::{self, Projection};
use super::controls::{Controls, confirmation, explanation};
use super::layout::UserAccountWidgets;
use super::sanitize::{format_shell_changed_msg, format_shell_failed_msg};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{LoginShellError, LoginShellOverview, LoginShellReview, probe_login_shell};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
struct Gate {
    next: Cell<u64>,
    active: Cell<Option<u64>>,
}

impl Gate {
    fn begin(&self) -> Option<u64> {
        if self.active.get().is_some() {
            return None;
        }
        let ticket = self.next.get().checked_add(1)?;
        self.next.set(ticket);
        self.active.set(Some(ticket));
        Some(ticket)
    }

    fn ready(&self, ticket: u64) -> bool {
        self.active.get() == Some(ticket)
    }
}

struct Session {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    gate: Gate,
    loc: UiLocale,
    controls: Controls,
    identity: Projection,
    source: RefCell<Option<LoginShellOverview>>,
    undo: RefCell<Option<LoginShellReview>>,
}

impl Session {
    fn begin(&self) -> Option<u64> {
        if self.generation != self.coord.generation() {
            return None;
        }
        let ticket = self.gate.begin()?;
        self.sync();
        Some(ticket)
    }

    fn ready(&self, ticket: u64) -> bool {
        self.generation == self.coord.generation() && self.gate.ready(ticket)
    }

    fn finish(&self) {
        self.gate.active.set(None);
        self.sync();
    }

    fn selected_review(&self) -> Option<LoginShellReview> {
        let index = self.controls.selected()?;
        let source = self.source.borrow();
        let current = source.as_ref()?;
        let target = current.shells().nth(index)?;
        current.review(target).ok()
    }

    fn sync(&self) {
        let editable = !self.runtime.read_only_mode
            && self
                .source
                .borrow()
                .as_ref()
                .is_some_and(|s| s.helper_available() && s.shells().count() > 1);
        let changed = editable && self.selected_review().is_some();
        let undo = editable && self.undo.borrow().is_some();
        self.controls
            .sync(self.gate.active.get().is_some(), editable, changed, undo);
    }

    fn render(&self, source: LoginShellOverview) {
        let available: Vec<_> = source.shells().collect();
        // Setting a model emits selected-notify synchronously. Do not
        // hold a mutable RefCell borrow across either GTK operation.
        self.controls.display(&source.account().shell, &available);
        self.source.replace(Some(source));
    }

    fn reload(self: &Rc<Self>, initial_greeter: Option<Projection>) {
        let Some(ticket) = self.begin() else { return };
        let loc = self.loc;
        self.controls.message(
            tr(loc, "正在核对当前账户…", "Checking your account…"),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.runtime, probe_login_shell(), move |(info,result)| {
            let Some(state) = weak.upgrade().filter(|state|state.ready(ticket)) else { return };
            (state.identity)(&info);
            if let Some(greeter) = initial_greeter {
                greeter(&info);
            }
            match result {
                Ok(source) => {
                    let invalidated = state.undo.borrow().as_ref().is_some_and(|u| !u.valid_for(&source));
                    if invalidated {
                        state.undo.take();
                    }
                    let note = if state.runtime.read_only_mode {
                        tr(loc,"只读预览模式","Read-only preview")
                    } else if !source.helper_available() {
                        explanation(loc,LoginShellError::MissingHelper)
                    } else if invalidated {
                        tr(loc,"账户或程序已变化，上次撤销记录已失效。","The account or programs changed. The prior undo is no longer valid.")
                    } else if source.shells().count() < 2 {
                        tr(loc,"当前没有其他通过核实的登录终端。","No other verified login shell is available.")
                    } else {
                        tr(loc,"修改需要管理员授权，可在当前会话撤销。","Changes require administrator authorization and can be undone in this session.")
                    };
                    state.render(source);
                    state.controls.message(note,false);
                }
                Err(error) => {
                    state.source.take();
                    state.undo.take();
                    state.controls.display(&info.login_shell,&[]);
                    state.controls.message(explanation(loc,error),error == LoginShellError::Unreadable);
                }
            }
            state.finish();
        });
    }

    fn confirm(self: &Rc<Self>, button: &gtk4::Button, undo: bool) {
        if self.runtime.read_only_mode || !button.is_mapped() || !button.is_sensitive() {
            return;
        }
        let review = if undo {
            self.undo.borrow().clone()
        } else {
            self.selected_review()
        };
        let Some(review) = review else { return };
        let Some(ticket) = self.begin() else { return };
        let dialog = confirmation(
            self.loc,
            review.username(),
            review.uid(),
            review.previous(),
            review.target(),
            undo,
        );
        let slot = RefCell::new(Some(review));
        let weak = Rc::downgrade(self);
        let anchor = button.downgrade();
        dialog.connect_response(None, move |_, reply| {
            let Some(state) = weak.upgrade().filter(|s| s.ready(ticket)) else {
                return;
            };
            let Some(review) = slot.take() else { return };
            if reply != "confirm"
                || state.runtime.read_only_mode
                || !anchor.upgrade().is_some_and(|button| button.is_mapped())
                || !state
                    .source
                    .borrow()
                    .as_ref()
                    .is_some_and(|source| review.valid_for(source))
                || (!undo
                    && !state
                        .selected_review()
                        .is_some_and(|s| s.target() == review.target()))
            {
                state.finish();
                return;
            }
            state.commit(review, undo, ticket);
        });
        dialog.present(Some(button));
    }

    fn commit(self: &Rc<Self>, review: LoginShellReview, undo: bool, ticket: u64) {
        let loc = self.loc;
        self.controls.message(
            tr(
                loc,
                "正在等待授权并核实登录终端…",
                "Waiting for authorization and verifying the login shell…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.runtime, review.apply(), move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.ready(ticket)) else {
                    return;
                };
                let (message, error) = match result {
                    Ok(update) => {
                        let mut message =
                            format_shell_changed_msg(&update.snapshot.account().shell, loc);
                        if !undo && update.undo.is_none() {
                            message.push_str(tr(
                                loc,
                                " 当前无法撤销。",
                                " Undo is currently unavailable.",
                            ));
                        }
                        state.undo.replace(if undo { None } else { update.undo });
                        state.render(update.snapshot);
                        (message, false)
                    }
                    Err(reason @ (LoginShellError::Cancelled | LoginShellError::Denied)) => (
                        explanation(loc, reason).to_owned(),
                        reason == LoginShellError::Denied,
                    ),
                    Err(reason) => {
                        // A delayed write or external edit may have invalidated
                        // both the old selection and its undo receipt. A fresh
                        // explicit read is required. Never silently replay.
                        state.source.take();
                        state.undo.take();
                        state.controls.display("", &[]);
                        (format_shell_failed_msg(explanation(loc, reason), loc), true)
                    }
                };
                state.finish();
                state.controls.message(&message, error);
                state.coord.toast(&message);
            });
    }
}

pub(super) fn connect(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    widgets: &UserAccountWidgets,
    loc: UiLocale,
    greeter: &Projection,
) {
    let session = Rc::new(Session {
        runtime: runtime.clone(),
        coord: coord.clone(),
        generation: coord.generation(),
        gate: Gate::default(),
        loc,
        controls: Controls::new(widgets),
        identity: apply::identity(loc, widgets),
        source: RefCell::new(None),
        undo: RefCell::new(None),
    });
    let state = Rc::clone(&session);
    widgets
        .shell_dropdown
        .connect_selected_notify(move |_| state.sync());
    for (button, undo) in [
        (&widgets.apply_shell_btn, false),
        (&widgets.undo_shell_btn, true),
    ] {
        let state = Rc::clone(&session);
        button.connect_clicked(move |button| state.confirm(button, undo));
    }
    let state = Rc::clone(&session);
    widgets.reload_shell_btn.connect_clicked(move |button| {
        if button.is_sensitive() && button.is_mapped() {
            state.reload(None);
        }
    });
    session.reload(Some(Rc::clone(greeter)));
}

#[cfg(test)]
mod tests;
