//! The existing card hosts the private archive and factory reset panels.
//! Signals retain only the view model and weak widget handles. Both sections
//! share one busy gate, without a strong cycle through the rebuild callback.

use super::{View, helpers};
use crate::{
    domains::{
        DomainCoordinator, build_section_card,
        configs_audit::{
            ConfigsAuditHooks, backup_reset::factory_reset::append_factory_reset_section,
        },
        make_pill_button,
    },
    runtime::{StudioInitialData, StudioRuntime},
};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) fn label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_max_width_chars(55);
    label.add_css_class("nd-caption");
    label
}

pub(super) fn controls(
    l: UiLocale,
    read_only: bool,
) -> (gtk4::Box, gtk4::Entry, gtk4::Button, gtk4::Button) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let entry = gtk4::Entry::builder()
        .placeholder_text(tr(l, "快照名称（可选）", "Snapshot label (optional)"))
        .max_length(120)
        .hexpand(true)
        .build();
    entry.set_width_chars(5);
    entry.add_css_class("nd-user-content");
    entry.update_property(&[gtk4::accessible::Property::Label(tr(
        l,
        "快照名称",
        "Snapshot label",
    ))]);
    let create = make_pill_button(tr(l, "创建快照", "Create snapshot"), true);
    let refresh = make_pill_button(tr(l, "刷新", "Refresh"), false);
    if read_only {
        for control in [entry.upcast_ref::<gtk4::Widget>(), create.upcast_ref()] {
            control.set_sensitive(false);
            control.set_tooltip_text(Some(tr(l, "只读预览模式", "Read-only preview")));
        }
    }
    row.append(&entry);
    row.append(&create);
    row.append(&refresh);
    (row, entry, create, refresh)
}

pub(in crate::domains::configs_audit) fn build_snapshots_and_factory_card(
    runtime: &StudioRuntime,
    _initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, header, body) = build_section_card(
        tr(
            loc,
            "配置快照与恢复出厂设置",
            "Config Snapshots & Factory Defaults",
        ),
        Some(tr(
            loc,
            "在本机备份桌面配置，按文件查看和恢复。也可单独重置或撤销各类偏好。",
            "Back up desktop settings locally and review files before restoring. You can also reset or undo individual preferences.",
        )),
    );
    let count = gtk4::Label::new(Some("—"));
    count.add_css_class("nd-badge");
    count.add_css_class("nd-tabular");
    header.append(&count);
    let (toolbar, entry, create, refresh) = controls(loc, runtime.read_only_mode);
    let status = label(tr(
        loc,
        "打开此页时读取本地快照。",
        "Local snapshots load when you open this page.",
    ));
    let schedule = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let factory = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    for widget in [
        toolbar.upcast_ref::<gtk4::Widget>(),
        status.upcast_ref(),
        schedule.upcast_ref(),
        list.upcast_ref(),
        factory.upcast_ref(),
    ] {
        body.append(widget);
    }
    let view = Rc::new(View {
        loc,
        rt: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        busy: Rc::new(Cell::new(false)),
        revision: Cell::new(0),
        dialog: RefCell::new(None),
        toolbar: toolbar.downgrade(),
        entry: entry.downgrade(),
        status: status.downgrade(),
        count: count.downgrade(),
        list: list.downgrade(),
        schedule: schedule.downgrade(),
        factory: factory.downgrade(),
    });
    let sync: Rc<dyn Fn()> = {
        let view = view.clone();
        Rc::new(move || view.sync())
    };
    append_factory_reset_section(runtime, coord, hooks, &factory, &view.busy, &sync, loc);
    let action = view.clone();
    create.connect_clicked(move |_| {
        if let Some(entry) = action.entry.upgrade() {
            action.create(helpers::sanitize_snapshot_label(&entry.text(), loc));
        }
    });
    let action = view.clone();
    refresh.connect_clicked(move |_| action.load(None));
    let action = view.clone();
    status.connect_map(move |_| action.load(None));
    status.connect_unmap(move |_| {
        view.revision.set(view.revision.get().wrapping_add(1));
        let previous = view.dialog.borrow_mut().take();
        if let Some(dialog) = previous.and_then(|weak| weak.upgrade()) {
            dialog.force_close();
        }
    });
    card
}
