//! Native mirror card. The stable pkg-mirrorlist entry is registered by
//! Packages & Security. Loading reads the two fixed files on a worker only.
//! Network requests and privileged writes have separate explicit approvals.

mod actions;
mod helpers;
mod load_preset;
mod rows;
#[cfg(test)]
mod tests;

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::MirrorWorkspace;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use self::helpers::{Gate, caption};
use crate::domains::{DomainCoordinator, build_section_card, clear_box_children, make_pill_button};
use crate::runtime::StudioRuntime;

struct View {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    gate: Gate,
    draft: RefCell<Option<MirrorWorkspace>>,
    page: Cell<usize>,
    count: gtk4::Label,
    message: gtk4::Label,
    content: gtk4::Box,
    panel: gtk4::Box,
    reload: glib::WeakRef<gtk4::Button>,
}

impl View {
    fn sensitive(&self, enabled: bool) {
        self.content.set_sensitive(enabled);
        if let Some(button) = self.reload.upgrade() {
            button.set_sensitive(enabled)
        }
    }
    fn begin(&self, message: &str) -> Option<u64> {
        let ticket = self.gate.start()?;
        self.sensitive(false);
        self.message.set_text(message);
        Some(ticket)
    }
    fn finish(&self, ticket: u64) -> bool {
        if !self.gate.finish(ticket) {
            return false;
        }
        self.sensitive(true);
        true
    }
    fn clear_review(&self) {
        self.gate.revoke();
        self.panel.set_visible(false);
        clear_box_children(&self.panel);
        self.sensitive(self.gate.idle());
    }

    // Rows are rebuilt only once per local edit. Never tear down a switch
    // inside its own state-set signal. Tickets also reject a second signal
    // from a recycled control or a stale page after a load or undo.
    fn queue_redraw(self: &Rc<Self>) {
        let ticket = self.gate.advance();
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(view) = weak.upgrade().filter(|v| v.gate.current(ticket)) {
                view.render();
            }
        });
    }
}

pub(super) fn build_mirrorlist_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, view) = assemble(runtime, coord, loc);
    view.load();
    card
}

fn assemble(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<View>) {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "软件源镜像与响应时间",
            "Repository mirrors and response time",
        ),
        Some(tr(
            loc,
            "仅在检查时连接镜像。可调整已有加密镜像，保存前可逐行核对，保存后可撤销。",
            "Mirrors are contacted only on request. Adjust existing HTTPS mirrors, review each change and undo a saved edit.",
        )),
    );
    let count = gtk4::Label::new(None);
    count.add_css_class("nd-tabular");
    let reload = make_pill_button(tr(loc, "重新读取", "Reload"), false);
    actions.append(&count);
    actions.append(&reload);
    let message = caption("");
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    panel.set_visible(false);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.append(&message);
    body.append(&panel);
    body.append(&content);
    let view = Rc::new(View {
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        gate: Gate::default(),
        draft: RefCell::new(None),
        page: Cell::new(0),
        count,
        message,
        panel,
        content,
        reload: reload.downgrade(),
    });
    let weak = Rc::downgrade(&view);
    card.connect_unmap(move |_| {
        // Invalidate a pending approval on navigation. An operation already
        // submitted still completes and must report its readback outcome.
        if let Some(view) = weak.upgrade() {
            view.clear_review()
        }
    });
    // The sole owning callback is attached to a button held weakly by View.
    // Child callbacks cannot retain a discarded card or its runtime.
    let owner = Rc::clone(&view);
    reload.connect_clicked(move |button| owner.request_reload(button));
    (card, view)
}
