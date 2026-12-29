//! Confirmation and one-shot submission. The exact immutable review used
//! by the dialog enters the transaction. A stale or dismissed dialog cannot
//! submit, and a failed readback never triggers a speculative retry.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::net_control::{RemoteChange, RemoteField};
use std::rc::Rc;

use super::{Phase, View, copy};
use crate::domains::make_pill_button;
use crate::domains::network_remote::sync_hooks::confirm_destructive_with_cancel;

impl View {
    pub(super) fn change_button(self: &Rc<Self>, change: RemoteChange, undo: bool) -> gtk4::Button {
        let (_, _, label) =
            copy::confirmation(change.kind(), change.field(), change.enabled(), self.loc);
        let text = if undo {
            tr(self.loc, "撤销", "Undo")
        } else {
            label
        };
        let button = make_pill_button(text, false);
        let tip = match change.field() {
            RemoteField::Running => {
                copy::remote_service_tooltip(change.kind(), change.enabled(), self.loc)
            }
            RemoteField::Startup => copy::startup_tip(change.kind(), change.enabled(), self.loc),
        };
        button.set_tooltip_text(Some(tip));
        button.update_property(&[gtk4::accessible::Property::Description(tip)]);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |button| {
            if let Some(view) = weak.upgrade() {
                view.confirm(button, change.clone(), undo);
            }
        });
        button
    }

    fn confirm(self: &Rc<Self>, button: &gtk4::Button, change: RemoteChange, undo: bool) {
        if self.rt.read_only_mode || !button.is_mapped() || self.phase.get() != Phase::Ready {
            return;
        }
        let ticket = self.transition(Phase::Review);
        let (heading, body, accept) =
            copy::confirmation(change.kind(), change.field(), change.enabled(), self.loc);
        let body = copy::detail(&change, body, undo, self.loc);
        let confirmed = Rc::downgrade(self);
        let cancelled = confirmed.clone();
        let anchor = button.downgrade();
        let generation = self.coord.generation();
        confirm_destructive_with_cancel(
            Some(button),
            heading,
            &body,
            accept,
            self.loc,
            move || {
                let Some(view) = confirmed
                    .upgrade()
                    .filter(|v| v.current(Phase::Review, ticket))
                else {
                    return;
                };
                if view.coord.generation() != generation
                    || !view.mapped()
                    || !anchor.upgrade().is_some_and(|btn| btn.is_mapped())
                    || view.rt.read_only_mode
                {
                    view.transition(Phase::Ready);
                    return;
                }
                view.apply(change, undo);
            },
            move || {
                if let Some(view) = cancelled
                    .upgrade()
                    .filter(|v| v.current(Phase::Review, ticket))
                {
                    view.transition(Phase::Ready);
                }
            },
        );
    }

    fn apply(self: &Rc<Self>, change: RemoteChange, undo: bool) {
        let ticket = self.transition(Phase::Applying);
        self.say(tr(
            self.loc,
            "正在复核登录状态和服务定义…",
            "Verifying sessions and the unit definition…",
        ));
        let kind = change.kind();
        let field = change.field();
        let enabled = change.enabled();
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.rt, change.apply(), move |result| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.current(Phase::Applying, ticket))
                else {
                    return;
                };
                let loc = view.loc;
                let text = match result {
                    Ok(inverse) => {
                        let mut text = copy::success(kind, field, enabled, loc).to_owned();
                        if !undo && inverse.is_none() {
                            text.push_str(tr(
                                loc,
                                " 当前无法安全撤销。",
                                " Safe undo is unavailable.",
                            ));
                        }
                        if field == RemoteField::Running {
                            view.live_undo.borrow_mut()[Self::slot(kind)] =
                                if undo { None } else { inverse };
                        }
                        text
                    }
                    Err(issue) => copy::reason(&issue, loc).to_owned(),
                };
                view.transition(Phase::Ready);
                view.coord.toast(&text);
                if view.mapped() {
                    view.read(Some(text));
                }
            });
    }
}
