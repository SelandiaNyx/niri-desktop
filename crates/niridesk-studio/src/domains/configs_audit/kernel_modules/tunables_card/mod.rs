//! Memory and transparent huge pages, within the existing kernel-tunables
//! search target. Each section owns a separate draft, worker generation,
//! confirmation and undo path. This card never probes package settings.

mod actions;
mod labels;
mod snapshot;
mod state;
use snapshot::Snapshot;
#[cfg(test)]
mod tests;
mod widgets;

use super::{super::ConfigsAuditHooks, gate::Gate};
use crate::{
    domains::{DomainCoordinator, build_section_card},
    runtime::StudioRuntime,
};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::kernel_tunables::{Edit, Field, Group, Issue, Review, Scope, Workspace};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use widgets::{Input, Widgets};

struct View {
    group: Group,
    loc: UiLocale,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    hooks: ConfigsAuditHooks,
    gate: Gate,
    syncing: Cell<bool>,
    stale: Cell<bool>,
    baseline: RefCell<Option<Snapshot>>,
    review: RefCell<Option<Review>>,
    ui: Widgets,
    reload: glib::WeakRef<gtk4::Button>,
}

pub(in crate::domains::configs_audit) fn build_kernel_tunables_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, _, body) = build_section_card(
        tr(loc, "内存与透明大页", "Memory and transparent huge pages"),
        Some(tr(
            loc,
            "选预设或逐项调整，再预览即时调整或开机设置。两种更改可以分别撤销。",
            "Pick a preset or individual values. Review live and startup changes separately, each with its own undo.",
        )),
    );
    let mut views = Vec::new();
    for group in [Group::HugePages, Group::VirtualMemory] {
        if !views.is_empty() {
            body.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        }
        let (section, view) = assemble(group, runtime, coord, hooks, loc);
        body.append(&section);
        views.push(Rc::downgrade(&view));
        view.load();
    }
    hooks.sync_tunables.replace(Some(Rc::new(move |id| {
        for weak in &views {
            if let Some(v) = weak.upgrade().filter(|v| v.group.target().id() == id) {
                if v.dirty() || v.review.borrow().is_some() || !v.gate.idle() {
                    v.mark_stale();
                } else {
                    v.load();
                }
            }
        }
    })));
    card
}

fn assemble(
    group: Group,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> (gtk4::Box, Rc<View>) {
    let (body, reload, ui) = widgets::build(group, loc);
    let v = Rc::new(View {
        group,
        loc,
        rt: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        gate: Gate::default(),
        syncing: Cell::new(false),
        stale: Cell::new(false),
        baseline: RefCell::new(None),
        review: RefCell::new(None),
        ui,
        reload: reload.downgrade(),
    });
    // The reload button is the only strong signal owner. No widget held
    // by View can own it or the containing box. Sibling signals stay weak.
    let owner = Rc::clone(&v);
    reload.connect_clicked(move |button| owner.reload_request(button));
    let weak = Rc::downgrade(&v);
    body.connect_unmap(move |_| {
        if let Some(v) = weak.upgrade() {
            v.leave_review();
        }
    });
    for (button, preset) in &v.ui.presets {
        let weak = Rc::downgrade(&v);
        let edit = preset.clone();
        button.connect_clicked(move |btn| {
            if let Some(v) = weak
                .upgrade()
                .filter(|v| v.may_edit() && btn.is_sensitive())
            {
                v.message("");
                v.fill(Some(&edit));
            }
        });
    }
    for control in &v.ui.controls {
        let weak = Rc::downgrade(&v);
        control.selected.connect_toggled(move |_| {
            if let Some(v) = weak.upgrade() {
                v.edited();
            }
        });
        let weak = Rc::downgrade(&v);
        let check = control.selected.downgrade();
        let on_change = move || {
            if let Some(v) = weak.upgrade().filter(|v| v.may_edit())
                && let Some(button) = check.upgrade()
            {
                if button.is_active() {
                    v.edited();
                } else {
                    button.set_active(true);
                }
            }
        };
        match &control.input {
            Input::Decimal(e) => {
                e.connect_changed(move |_| on_change());
            }
            Input::Mode(m) => {
                m.connect_selected_notify(move |_| on_change());
            }
        }
    }
    let weak = Rc::downgrade(&v);
    v.ui.discard.connect_clicked(move |_| {
        if let Some(v) = weak
            .upgrade()
            .filter(|v| v.gate.idle() && v.review.borrow().is_none())
        {
            if v.stale.get() {
                v.load();
            } else {
                v.message("");
                v.fill(None);
            }
        }
    });
    for (button, scope, undo) in v.ui.targets() {
        let weak = Rc::downgrade(&v);
        button.connect_clicked(move |btn| {
            if let Some(v) = weak.upgrade().filter(|_| btn.is_sensitive()) {
                v.prepare(scope, undo);
            }
        });
    }
    let weak = Rc::downgrade(&v);
    v.ui.back.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade() {
            v.leave_review();
        }
    });
    let weak = Rc::downgrade(&v);
    v.ui.approve.connect_clicked(move |btn| {
        if let Some(v) = weak
            .upgrade()
            .filter(|_| btn.is_sensitive() && btn.is_mapped())
        {
            v.submit();
        }
    });
    v.refresh();
    (body, v)
}
