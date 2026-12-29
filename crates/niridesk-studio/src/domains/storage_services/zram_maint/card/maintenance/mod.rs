//! Two independent maintenance controls inside the existing ZRAM card.
//! Keep each write and inverse in window-local history across page and
//! locale rebuilds. Profile reads never trigger authentication. Every
//! change, including a restore, presents its own effect and confirmation.

mod layout;
mod messages;
#[cfg(test)]
mod tests;
mod wiring;

use crate::{
    domains::{DomainCoordinator, build_list},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    MaintenanceChange as Change, MaintenanceField as Field, MaintenanceIssue as Issue,
    MaintenanceKind as Kind, MaintenanceStatus as Status,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct View {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    kind: Kind,
    generation: u64,
    owner: Cell<u64>,
    epoch: Cell<u64>,
    busy: Cell<bool>,
    updating: Cell<bool>,
    state: RefCell<Option<Status>>,
    row: glib::WeakRef<gtk4::Box>,
    running: glib::WeakRef<gtk4::Switch>,
    startup: glib::WeakRef<gtk4::Switch>,
    badge: glib::WeakRef<gtk4::Label>,
    hint: glib::WeakRef<gtk4::Label>,
    feedback: glib::WeakRef<gtk4::Label>,
    undo: glib::WeakRef<gtk4::Button>,
}

fn index(kind: Kind) -> usize {
    match kind {
        Kind::Memory => 0,
        Kind::Trim => 1,
    }
}

fn switch_value(sw: &gtk4::Switch, updating: &Cell<bool>, value: bool) {
    let prior = updating.replace(true);
    sw.set_active(value);
    sw.set_state(value);
    updating.set(prior);
}

fn connect(view: &Rc<View>, row: &layout::Row, refresh: &gtk4::Button) {
    let weak = Rc::downgrade(view);
    let history = &view.rt.maintenance_history[index(view.kind)];
    let owner = history.attach(move |(status, field, value, result)| {
        if let Some(view) = weak.upgrade().filter(|v| v.current()) {
            view.finish(status, field, value, result);
            return true;
        }
        false
    });
    view.owner.set(owner);
    for (sw, field) in [
        (&row.running, Field::Running),
        (&row.startup, Field::Startup),
    ] {
        let weak = Rc::downgrade(view);
        sw.connect_state_set(move |sw, want| {
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Stop;
            };
            if view.updating.get() {
                return glib::Propagation::Proceed;
            }
            let before = view
                .state
                .borrow()
                .as_ref()
                .and_then(|state| state.value(field));
            switch_value(sw, &view.updating, before.unwrap_or_else(|| sw.state()));
            if before == Some(!want) {
                view.start(Some((field, want)))
            }
            glib::Propagation::Stop
        });
    }
    let weak = Rc::downgrade(view);
    row.undo.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.start(None)
        }
    });
    if let Some((state, field, value, result)) = history.take_unread(owner) {
        view.finish(state, field, value, result);
    } else if history.pending() {
        view.waiting();
    } else {
        view.refresh();
    }
    // The refresh button owns the controller; callbacks within the row
    // and the history slot capture only weak references.
    let view = Rc::clone(view);
    refresh.connect_clicked(move |_| view.refresh());
}

pub(super) fn append(
    body: &gtk4::Box,
    refresh: &gtk4::Button,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let heading = gtk4::Label::new(Some(tr(loc, "系统后台维护", "Background maintenance")));
    heading.add_css_class("nd-overline");
    heading.set_halign(gtk4::Align::Start);
    body.append(&heading);
    let list = build_list();
    for kind in [Kind::Memory, Kind::Trim] {
        let row = layout::row(kind, loc);
        let view = Rc::new(View {
            rt: rt.clone(),
            coord: coord.clone(),
            generation: coord.generation(),
            kind,
            loc,
            owner: Cell::new(0),
            epoch: Cell::new(0),
            busy: Cell::new(false),
            updating: Cell::new(false),
            state: RefCell::new(None),
            row: row.root.downgrade(),
            running: row.running.downgrade(),
            startup: row.startup.downgrade(),
            badge: row.badge.downgrade(),
            hint: row.hint.downgrade(),
            feedback: row.feedback.downgrade(),
            undo: row.undo.downgrade(),
        });
        list.append(&row.root);
        connect(&view, &row, refresh);
    }
    body.append(&list);
}
