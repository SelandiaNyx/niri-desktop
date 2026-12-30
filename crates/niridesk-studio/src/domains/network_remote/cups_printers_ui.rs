//! Native net-cups-printers card. Only an explicit read may wake the
//! local scheduler. No card visit, search, preview or repaint probes it.
//! Queue changes require system authorization. Own-job cancellation
//! never uses the administrator and has no recoverable document data.

mod actions;
mod confirm;
mod copy;
mod rows;
#[cfg(test)]
mod tests;

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::cups_printers::{
    CupsAction, CupsIssue, CupsSnapshot, PrintError, PrintJobState, PrintRequest, PrintReview,
    PrinterState, probe_cups_snapshot,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Default)]
struct State {
    epoch: Cell<u64>,
    busy: Cell<bool>,
    prompt: confirm::Prompt,
    undo: RefCell<Option<PrintRequest>>,
    outcome: Cell<Option<&'static str>>,
}

/// Buttons own the controller. All reverse widget references must be
/// weak, including the active dialog and temporary job rows.
#[derive(Clone)]
struct Card {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    state: Rc<State>,
    refresh: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    feedback: glib::WeakRef<gtk4::Label>,
    badge: glib::WeakRef<gtk4::Label>,
    rows: glib::WeakRef<gtk4::Box>,
}

impl Card {
    fn current(&self, epoch: u64) -> bool {
        self.state.epoch.get() == epoch
            && !self.runtime.read_only_mode
            && self
                .refresh
                .upgrade()
                .is_some_and(|button| button.is_mapped())
    }

    fn sensitive(&self) {
        let enabled = !self.state.busy.get() && !self.runtime.read_only_mode;
        if let Some(list) = self.rows.upgrade() {
            list.set_sensitive(enabled);
        }
        for widget in [&self.refresh, &self.undo]
            .into_iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            widget.set_sensitive(enabled);
        }
    }

    fn status(&self, kind: BadgeKind, message: &str) {
        if let Some(badge) = self.badge.upgrade() {
            set_badge_state(&badge, kind, message);
        }
    }
    fn notice(&self, message: &str) {
        if let Some(label) = self.feedback.upgrade() {
            label.set_text(message);
            label.set_visible(!message.is_empty());
        }
    }

    fn reset(&self) -> u64 {
        self.state.epoch.set(self.state.epoch.get().wrapping_add(1));
        self.state.prompt.withdraw();
        if let Some(rows) = self.rows.upgrade() {
            clear_box_children(&rows);
        }
        if let Some(undo) = self.undo.upgrade() {
            undo.set_visible(false);
        }
        self.state.epoch.get()
    }

    fn idle(&self) {
        self.sensitive();
        if self.state.busy.get() {
            self.status(BadgeKind::Neutral, tr(self.loc, "核对中", "Checking"));
            self.notice(tr(
                self.loc,
                "正在核对上一项操作…",
                "Checking the previous action…",
            ));
        } else {
            self.status(BadgeKind::Neutral, tr(self.loc, "待读取", "Not loaded"));
            self.notice(self.state.outcome.take().unwrap_or_else(||tr(self.loc,
                "读取可能会启动本机打印服务。仅显示已核实的队列和本人的未完成作业。",
                "Loading may start the local print service. Only verified queues and your unfinished jobs are shown.")));
        }
    }
}

fn caption(message: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(message));
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_hexpand(true);
    label
}

pub(super) fn build_cups_printers_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    controls(runtime, coord, loc).0
}

fn controls(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Card) {
    let (card, actions, body) = build_section_card(
        tr(loc, "本机打印机与队列", "Local Printers & Queues"),
        Some(tr(
            loc,
            "管理系统默认打印机和队列，取消本人的作业。不搜索远端打印机，不提交文档。",
            "Manage the system default and local queues, or cancel your jobs. No remote discovery or document submission.",
        )),
    );
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    actions.append(&badge);
    let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
    undo.set_visible(false);
    actions.append(&undo);
    let refresh = make_pill_button(tr(loc, "读取队列", "Load queues"), false);
    actions.append(&refresh);
    let feedback = caption("");
    body.append(&feedback);
    let rows = build_list();
    body.append(&rows);

    let view = Card {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        state: Rc::default(),
        refresh: refresh.downgrade(),
        undo: undo.downgrade(),
        feedback: feedback.downgrade(),
        rows: rows.downgrade(),
        badge: badge.downgrade(),
    };
    view.sensitive();
    if runtime.read_only_mode {
        view.status(BadgeKind::Neutral, tr(loc, "只读预览", "Preview"));
        view.notice(tr(
            loc,
            "预览不会访问本机打印服务。",
            "Preview does not access the print service.",
        ));
        return (card, view);
    }

    let on_map = view.clone();
    refresh.connect_map(move |_| on_map.idle());
    let off = view.clone();
    refresh.connect_unmap(move |_| {
        off.reset();
    });
    let closing = view.clone();
    card.connect_destroy(move |_| {
        closing.reset();
    });
    let fetch = view.clone();
    refresh.connect_clicked(move |_| fetch.load());
    let restore = view.clone();
    undo.connect_clicked(move |button| {
        // An inverse becomes visible only after validation against a
        // fresh snapshot. Retained hidden buttons must not trigger it.
        if button.is_mapped() {
            let inverse = restore.state.undo.borrow().clone();
            if let Some(request) = inverse {
                restore.review(request, true, restore.state.epoch.get());
            }
        }
    });
    (card, view)
}
