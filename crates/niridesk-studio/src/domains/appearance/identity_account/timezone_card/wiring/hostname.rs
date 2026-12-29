//! Hostname edits keep the draft during a recheck and an authorization
//! cancellation. The local display value never substitutes for a validated
//! static record. A newly created file has an explicit deletion review on
//! undo. Unknown source or ambiguous completion requires a fresh check.

use super::super::format::{PolkitOutcome, hostname_apply_feedback, hostname_confirm_body};
use super::{
    DomainCoordinator, Gate, StudioRuntime, TimezoneCardWidgets, UiLocale, WeakRef, message,
    messages, review, tr,
};
use gtk4::prelude::*;
use niridesk_sys::{HostnameChange, HostnameIssue as E, HostnameState, read_hostname_state};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

type Read = (Result<HostnameState, E>, Option<String>);

async fn inspect() -> Read {
    let fresh = read_hostname_state().await;
    let fallback = if fresh.is_err() {
        HostnameState::display_only().await
    } else {
        None
    };
    (fresh, fallback)
}

struct View {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    owner: Cell<u64>,
    generation: u64,
    gate: Gate,
    state: RefCell<Option<HostnameState>>,
    entry: WeakRef<gtk4::Entry>,
    apply: WeakRef<gtk4::Button>,
    read: WeakRef<gtk4::Button>,
    undo: WeakRef<gtk4::Button>,
    summary: WeakRef<gtk4::Label>,
    feedback: WeakRef<gtk4::Label>,
}

impl View {
    fn current(&self) -> bool {
        self.coord.generation() == self.generation
            && self.rt.hostname_history.owns(self.owner.get())
    }
    fn inverse(&self) -> Option<HostnameChange> {
        self.rt
            .hostname_history
            .inverse()
            .filter(|p| Some(p.before()) == self.state.borrow().as_ref())
    }
    fn controls(&self) {
        let ready = self.current() && !self.gate.busy.get() && !self.rt.hostname_history.pending();
        let enabled = ready && !self.rt.read_only_mode && self.state.borrow().is_some();
        if let Some(button) = self.read.upgrade() {
            button.set_sensitive(ready);
        }
        if let Some(button) = self.undo.upgrade() {
            let exists = self.inverse().is_some();
            button.set_visible(exists && !self.rt.read_only_mode);
            button.set_sensitive(enabled && exists);
        }
        if let Some(entry) = self.entry.upgrade() {
            entry.set_sensitive(enabled);
            if let Some(button) = self.apply.upgrade() {
                button.set_sensitive(
                    enabled
                        && self.state.borrow().as_ref().is_some_and(|s| {
                            let draft = entry.text();
                            !draft.trim().is_empty() && draft.trim() != s.current()
                        }),
                );
            }
        }
    }

    fn render(&self, (fresh, fallback): Read, reset: bool) {
        let loc = self.loc;
        match fresh {
            Ok(s) => {
                let caption = if s.saved().is_some() {
                    tr(loc, "固定名称", "Static name")
                } else {
                    tr(
                        loc,
                        "当前名称，待核对来源",
                        "Current name, source to be checked",
                    )
                };
                let mut summary = format!("{caption} · {}", s.current());
                if s.has_host_mapping() {
                    summary.push('\n');
                    summary.push_str(tr(
                        loc,
                        "现有名称映射会保留。",
                        "Existing name mappings will be preserved.",
                    ));
                }
                message(&self.summary, &summary, false);
                let name = s.current().to_owned();
                self.state.replace(Some(s));
                if reset && let Some(entry) = self.entry.upgrade() {
                    entry.set_text(&name);
                }
            }
            Err(e) => {
                self.state.take();
                let reason = messages::host(loc, e);
                let text = if let Some(name) = fallback {
                    let caption = tr(loc, "当前名称", "Current name");
                    format!("{caption} · {name}\n{reason}")
                } else {
                    reason.to_owned()
                };
                message(&self.summary, &text, true);
            }
        }
        self.controls();
    }

    fn read(self: &Rc<Self>) {
        if !self.current() || self.rt.hostname_history.pending() {
            return;
        }
        let Some(epoch) = self.gate.begin() else {
            return;
        };
        self.controls();
        let reset = self.entry.upgrade().is_some_and(|e| {
            e.text().is_empty()
                || self
                    .state
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| s.current() == e.text())
        });
        message(&self.feedback, "", false);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.rt, inspect(), move |fresh| {
            let Some(view) = weak
                .upgrade()
                .filter(|v| v.current() && v.gate.current(epoch))
            else {
                return;
            };
            view.gate.release();
            view.render(fresh, reset);
        });
    }

    fn start(self: &Rc<Self>, undo: bool) {
        if self.rt.read_only_mode || !self.current() || self.rt.hostname_history.pending() {
            return;
        }
        let Some(entry) = self.entry.upgrade().filter(|e| e.is_mapped()) else {
            return;
        };
        let Some(state) = self.state.borrow().clone() else {
            return;
        };
        let Some(epoch) = self.gate.begin() else {
            return;
        };
        self.controls();
        message(&self.feedback, "", false);
        if undo {
            self.review(epoch, self.inverse().ok_or(E::Changed), true);
            return;
        }
        let draft = entry.text().to_string();
        let proposed = draft.clone();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move { state.prepare(&proposed).await },
            move |result| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.current() && v.gate.current(epoch))
                else {
                    return;
                };
                if view
                    .entry
                    .upgrade()
                    .is_some_and(|entry| entry.text() == draft)
                {
                    view.review(epoch, result, false);
                } else {
                    view.gate.release();
                    view.controls();
                }
            },
        );
    }

    fn review(self: &Rc<Self>, epoch: u64, plan: Result<HostnameChange, E>, undo: bool) {
        let loc = self.loc;
        let plan = match plan {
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
            tr(loc, "撤销主机名更改", "Undo hostname change")
        } else {
            tr(loc, "更改主机名", "Change hostname")
        };
        let mut body = if plan.desired().is_none() {
            tr(
                loc,
                "移除上次更改创建的名称文件，恢复系统默认名称。",
                "Remove the name file created by the last change and restore the system default.",
            )
            .to_owned()
        } else if undo {
            tr(
                loc,
                "恢复上次更改前保存的固定名称。",
                "Restore the static name saved before the last change.",
            )
            .to_owned()
        } else {
            hostname_confirm_body(plan.resulting_name(), loc)
        };
        if plan.before().has_host_mapping() {
            body.push('\n');
            body.push_str(tr(
                loc,
                "旧名称的本机地址映射保持不变。",
                "Local address mappings for the old name stay unchanged.",
            ));
        }
        let detail = format!("{} → {}", plan.before().current(), plan.resulting_name());
        let weak = Rc::downgrade(self);
        review(
            anchor.upcast_ref(),
            loc,
            heading,
            &body,
            &detail,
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

    fn commit(&self, plan: HostnameChange, undo: bool) {
        let slot = self.rt.hostname_history.clone();
        let Some(ticket) = slot.begin(self.owner.get()) else {
            self.gate.release();
            self.controls();
            return;
        };
        message(
            &self.feedback,
            tr(
                self.loc,
                "正在等待授权并核对结果…",
                "Waiting for authorization and checking the result…",
            ),
            false,
        );
        // A confirmed mutation must finish even if the requesting page has
        // since been rebuilt. Only its window-local receipt is retained.
        self.rt.spawn_on_main(
            async move {
                let result = plan.apply().await;
                let fresh = match &result {
                    Ok(inverse) => (Ok(inverse.before().clone()), None),
                    Err(_) => inspect().await,
                };
                (fresh, result)
            },
            move |(fresh, result)| {
                let preserve = matches!(
                    result,
                    Err(E::Cancelled | E::Unauthorized | E::Busy | E::TimedOut | E::Unavailable)
                );
                let inverse = if undo {
                    None
                } else {
                    result.as_ref().ok().cloned()
                };
                slot.finish(ticket, preserve, inverse, (fresh, result.map(|_| ())));
            },
        );
    }

    fn failure(&self, issue: E) {
        if matches!(
            issue,
            E::Changed | E::Unconfirmed | E::Transient | E::Custom | E::AliasesUnavailable
        ) {
            self.state.take();
        }
        message(
            &self.feedback,
            messages::host(self.loc, issue),
            !matches!(issue, E::Cancelled | E::Same),
        );
        self.controls();
    }
    fn finish(&self, fresh: Read, outcome: Result<(), E>) {
        self.gate.release();
        self.render(
            fresh,
            outcome.is_ok() || self.entry.upgrade().is_some_and(|e| e.text().is_empty()),
        );
        match outcome {
            Ok(()) => {
                let fb = hostname_apply_feedback(PolkitOutcome::Applied, self.loc);
                message(&self.feedback, fb.message, fb.is_error);
            }
            Err(issue) => self.failure(issue),
        }
    }
}

pub(super) fn wire(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    ui: &TimezoneCardWidgets,
    loc: UiLocale,
) {
    let view = Rc::new(View {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        owner: Cell::new(0),
        generation: coord.generation(),
        gate: Gate::default(),
        state: RefCell::new(None),
        entry: ui.host_entry.downgrade(),
        apply: ui.apply_host_btn.downgrade(),
        read: ui.reload_host.downgrade(),
        undo: ui.undo_host.downgrade(),
        summary: ui.host_summary.downgrade(),
        feedback: ui.host_message.downgrade(),
    });
    let weak = Rc::downgrade(&view);
    let owner = rt.hostname_history.attach(move |(fresh, result)| {
        let Some(view) = weak.upgrade().filter(|v| v.current()) else {
            return false;
        };
        view.finish(fresh, result);
        true
    });
    view.owner.set(owner);
    let weak = Rc::downgrade(&view);
    ui.host_entry.connect_changed(move |_| {
        if let Some(v) = weak.upgrade() {
            v.controls()
        }
    });
    let weak = Rc::downgrade(&view);
    ui.host_entry.connect_activate(move |_| {
        if let Some(v) = weak.upgrade() {
            v.start(false)
        }
    });
    for (button, undo) in [(&ui.apply_host_btn, false), (&ui.undo_host, true)] {
        let weak = Rc::downgrade(&view);
        button.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.start(undo)
            }
        });
    }
    if let Some((fresh, result)) = rt.hostname_history.take_unread(owner) {
        view.finish(fresh, result);
    } else if rt.hostname_history.pending() {
        view.controls();
        message(
            &view.summary,
            tr(
                loc,
                "正在等待主机名更改结果…",
                "Waiting for the hostname change…",
            ),
            false,
        );
    } else {
        view.read();
    }
    // This button owns the view. The view holds only weak widget handles.
    ui.reload_host.connect_clicked(move |_| view.read());
}
