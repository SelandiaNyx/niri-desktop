//! Native Pacman options card for Configs & Audit. Only the two typed options
//! from one immutable package document can be edited. No package command,
//! service activation or direct filesystem access belongs in a GTK callback.

mod actions;
mod state;
#[cfg(test)]
mod tests;
mod widgets;

use self::widgets::Widgets;
use super::super::ConfigsAuditHooks;
use super::gate::Gate;
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use gtk4::{glib, prelude::*};
use niridesk_ipc::UiLocale;
use niridesk_sys::system_ops::config_manager::pacman_options::{
    Issue, MAX_DOWNLOADS, Review, Status, Values, Workspace,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct View {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    hooks: ConfigsAuditHooks,
    loc: UiLocale,
    gate: Gate,
    syncing: Cell<bool>,
    baseline: RefCell<Option<Workspace>>,
    review: RefCell<Option<Review>>,
    ui: Widgets,
    reload: glib::WeakRef<gtk4::Button>,
}

pub(in crate::domains::configs_audit) fn build_pacman_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, view) = assemble(runtime, coord, hooks, loc);
    let weak = Rc::downgrade(&view);
    hooks.sync_packages.replace(Some(Rc::new(move || {
        if let Some(v) = weak.upgrade().filter(|v| v.gate.idle()) {
            if v.dirty() || v.review.borrow().is_some() {
                v.leave_review();
                v.tell(niridesk_design::tr(
                    v.loc,
                    "文件已更改，保留了当前草稿。请重新读取后再保存。",
                    "The file changed. Your draft is intact. Reload before saving.",
                ));
            } else {
                v.load();
            }
        }
    })));
    view.load();
    card
}

fn assemble(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> (gtk4::Box, Rc<View>) {
    let (card, reload, ui) = widgets::build(loc);
    let view = Rc::new(View {
        rt: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        loc,
        gate: Gate::default(),
        syncing: Cell::new(false),
        baseline: RefCell::new(None),
        review: RefCell::new(None),
        ui,
        reload: reload.downgrade(),
    });
    // This weakly held button is the sole owner. The controller may hold
    // other widgets, which must never hold the controller in return.
    let owner = Rc::clone(&view);
    reload.connect_clicked(move |button| owner.request_reload(button));
    let weak = Rc::downgrade(&view);
    card.connect_unmap(move |_| {
        if let Some(v) = weak.upgrade() {
            // A submitted operation must finish and report its readback.
            // Revoke outstanding prompts, leaving that operation alone.
            v.leave_review();
        }
    });
    let weak = Rc::downgrade(&view);
    view.ui.number.connect_changed(move |_| {
        if let Some(v) = weak.upgrade() {
            v.edited()
        }
    });
    let weak = Rc::downgrade(&view);
    view.ui.color.connect_active_notify(move |_| {
        if let Some(v) = weak.upgrade() {
            v.edited()
        }
    });
    for (button, count) in &view.ui.presets {
        let count = *count;
        let weak = Rc::downgrade(&view);
        button.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade().filter(|v| v.can_edit()) {
                v.ui.number.set_value(f64::from(count));
            }
        });
    }
    for (button, undo) in [(&view.ui.save, false), (&view.ui.undo, true)] {
        let weak = Rc::downgrade(&view);
        button.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.prepare(undo)
            }
        });
    }
    let weak = Rc::downgrade(&view);
    view.ui.reset.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade().filter(|v| v.can_edit()) {
            v.reset_draft()
        }
    });
    let weak = Rc::downgrade(&view);
    view.ui.back.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade() {
            v.leave_review()
        }
    });
    let weak = Rc::downgrade(&view);
    view.ui.apply.connect_clicked(move |button| {
        if let Some(v) = weak.upgrade() {
            v.confirm(button)
        }
    });
    view.refresh();
    (card, view)
}
