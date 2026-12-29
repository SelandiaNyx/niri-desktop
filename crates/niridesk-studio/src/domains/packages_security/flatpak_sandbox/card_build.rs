//! Existing Flatpak section and split-pane controls. A preview never
//! schedules probes. Catalog refreshes use the same cross-card sync hook
//! after confirmed updates and uninstalls as the installed-app browser.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use super::super::catalog_sync::sync_after_package_mutation;
use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::View;
use super::helpers::note;
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) fn build_flatpak_sandbox_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let sync = {
        let (rt, c, shared, hooks) = (
            runtime.clone(),
            coord.clone(),
            shared.clone(),
            hooks.clone(),
        );
        Rc::new(move || sync_after_package_mutation(&rt, &c, &shared, &hooks, loc, false))
    };
    attach(runtime, coord, loc, sync).0
}

pub(super) fn attach(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    sync: Rc<dyn Fn()>,
) -> (gtk4::Box, Rc<View>) {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "Flatpak 应用与沙盒权限控制",
            "Flatpak Apps & Sandbox Permissions",
        ),
        Some(tr(
            loc,
            "按安装位置和分支查看应用，调整下次启动时生效的权限。",
            "Choose an installation and branch. Permission changes apply on the next launch.",
        )),
    );
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-tabular");
    let update = make_pill_button(tr(loc, "全部更新", "Update All"), false);
    update.set_tooltip_text(Some(tr(
        loc,
        "更新列表中各安装位置的应用与运行时",
        "Update apps and runtimes in the listed installations",
    )));
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&badge);
    actions.append(&update);
    actions.append(&refresh);

    let message = note("");
    message.add_css_class("nd-user-content");
    message.set_visible(false);
    body.append(&message);
    let install = make_pill_button(tr(loc, "前往搜索安装", "Open Repo Search"), false);
    install.set_halign(gtk4::Align::Start);
    install.set_visible(false);
    let c = coord.clone();
    install.connect_clicked(move |_| c.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search"));
    body.append(&install);

    let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    split.set_hexpand(true);
    split.set_visible(false);
    let left = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    left.set_size_request(210, -1);
    let search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(loc, "筛选应用、分支或来源…", "Filter apps or branches…"))
        .build();
    left.append(&search);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(300)
        .max_content_height(460)
        .child(&list)
        .build();
    left.append(&scroll);
    split.append(&left);
    let inspector = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    inspector.set_hexpand(true);
    split.append(&inspector);
    body.append(&split);

    let view = Rc::new(View {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        sync,
        epoch: Cell::new(0),
        busy: Cell::new(false),
        report: RefCell::default(),
        selected: RefCell::default(),
        review: RefCell::default(),
        refresh: refresh.downgrade(),
        update: update.downgrade(),
        badge: badge.downgrade(),
        install: install.downgrade(),
        message: message.downgrade(),
        split: split.downgrade(),
        search: search.downgrade(),
        list: list.downgrade(),
        inspector: inspector.downgrade(),
    });
    let v = view.clone();
    refresh.connect_clicked(move |_| v.reload(true));
    let weak = Rc::downgrade(&view);
    update.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade() {
            v.confirm(None, v.epoch.get());
        }
    });
    let weak = Rc::downgrade(&view);
    search.connect_search_changed(move |_| {
        if let Some(v) = weak.upgrade()
            && !v.busy.get()
        {
            v.populate(false);
        }
    });

    view.set_busy(false);
    if runtime.read_only_mode {
        badge.set_text(tr(loc, "只读预览", "Read-only"));
        view.message(tr(
            loc,
            "预览模式不会扫描应用或更改权限。",
            "Preview mode skips app scans and permission changes.",
        ));
    } else {
        view.reload(true);
    }
    (card, view)
}
