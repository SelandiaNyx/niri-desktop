//! Shared app privacy editor and privacy-card launcher selector. Selection,
//! visiting a tab and refreshing the app catalog never read PermissionStore.
//! The per-app history survives widget replacement, displayed values do not.

mod actions;
mod chooser;
mod confirm;
mod copy;
#[cfg(test)]
mod tests;

use crate::domains::{
    DomainCoordinator, build_list, build_list_row, clear_box_children, coordinator::Feedback,
    make_pill_button,
};
use crate::runtime::{StudioRuntime, applications::AppRecord};
pub(in crate::domains) use chooser::chooser;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopAppEntry,
    flatpak_containers::{
        FlatpakScope,
        portal::{Device, Issue, Preference, Report, Review, candidate_id, inspect},
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Default)]
struct Visit {
    epoch: Cell<u64>,
    reading: Cell<bool>,
    prompt: confirm::Prompt,
    report: RefCell<Option<Report>>,
}

// Closures on buttons own this controller. Every reverse GTK pointer is weak.
#[derive(Clone)]
struct Panel {
    runtime: StudioRuntime,
    feedback: Feedback,
    app: Rc<DesktopAppEntry>,
    record: Rc<AppRecord>,
    loc: UiLocale,
    visit: Rc<Visit>,
    load: glib::WeakRef<gtk4::Button>,
    status: glib::WeakRef<gtk4::Label>,
    rows: glib::WeakRef<gtk4::Box>,
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(48)
        .build();
    label.add_css_class("nd-caption");
    label
}

fn user_text(text: &str) -> gtk4::Label {
    let label = caption(text);
    label.add_css_class("nd-user-content");
    label
}

fn source(loc: UiLocale, report: &Report) -> String {
    let scope = match report.scope() {
        FlatpakScope::System => tr(loc, "系统安装", "System install"),
        _ => tr(loc, "个人安装", "User install"),
    };
    format!("{scope} · {} · {}", report.origin(), report.branch())
}

fn section(loc: UiLocale) -> gtk4::Box {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 7);
    root.add_css_class("nd-inset");
    let title = gtk4::Label::new(Some(copy::title(loc)));
    title.set_xalign(0.0);
    title.add_css_class("nd-row-title");
    root.append(&title);
    root.append(&caption(copy::scope(loc)));
    root
}

pub(in crate::domains) fn editor(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    app: &DesktopAppEntry,
) -> gtk4::Box {
    let root = section(loc);
    root.append(&controls(rt, coord, loc, app));
    root
}

fn controls(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    app: &DesktopAppEntry,
) -> gtk4::Box {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    if rt.read_only_mode || candidate_id(app).is_none() {
        root.append(&caption(if rt.read_only_mode {
            tr(
                loc,
                "预览模式不读取权限。",
                "Preview does not load permissions.",
            )
        } else {
            copy::issue(loc, Issue::Unsupported)
        }));
        return root;
    }
    let load = make_pill_button(tr(loc, "读取门户权限", "Check portal permissions"), false);
    load.set_halign(gtk4::Align::Start);
    root.append(&load);
    let status = caption(copy::idle(loc));
    root.append(&status);
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    root.append(&rows);
    let panel = Panel {
        runtime: rt.clone(),
        feedback: coord.feedback(),
        loc,
        app: Rc::new(app.clone()),
        record: rt.applications.record(&app.desktop_id),
        visit: Rc::default(),
        load: load.downgrade(),
        status: status.downgrade(),
        rows: rows.downgrade(),
    };
    let refresh: Rc<dyn Fn()> = {
        let panel = panel.clone();
        Rc::new(move || panel.reset())
    };
    panel.record.portal.changed.observe(&refresh);
    rt.applications.catalog_changed.observe(&refresh);
    refresh();
    root.connect_unmap(move |_| refresh());
    load.connect_clicked(move |_| panel.inspect());
    root
}
