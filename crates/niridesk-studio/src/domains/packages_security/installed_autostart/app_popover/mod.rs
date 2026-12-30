//! Installed application dialog. Reuse the same persisted routing, history
//! and live window controls as the performance page. Package ownership and
//! autostart are independent of each other and of the window manager.

mod autostart_section;
mod cpu_section;
mod package_section;
pub(in crate::domains::packages_security) use package_section::package_caption;
mod sanitize;
mod services;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use crate::domains::app_controls::Controls;
use gtk4::prelude::*;
use libadwaita::prelude::AdwDialogExt;
use niridesk_design::tr;

use self::autostart_section::build_autostart_section;
use self::cpu_section::build_cpu_section;
use self::sanitize::{MAX_APP_TITLE_CHARS, MAX_DESKTOP_ID_CHARS, sanitize_display_text};
use super::super::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, app_icon_widget, configure_ellipsize};

/// Software and performance both call this entrypoint. The activation
/// borrows only view models and weak window handles. Dropping the row leaves
/// an already presented editor usable during a catalog refresh.
pub(in crate::domains::packages_security) fn manage_button(
    controls: &Rc<Controls>,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    coord: &DomainCoordinator,
) -> gtk4::Button {
    let loc = controls.loc;
    let button = gtk4::Button::builder()
        .label(tr(loc, "控制", "Manage"))
        .valign(gtk4::Align::Center)
        .build();
    button.add_css_class("nd-pill-btn");
    crate::domains::set_pointer(&button);
    controls.describe(
        &button,
        tr(
            loc,
            "管理窗口、自启、启动设置、关联服务和门户权限",
            "Manage windows, login, launch settings, services and portal permissions",
        ),
    );
    let (controls, shared, hooks, coord) = (
        controls.clone(),
        shared.clone(),
        hooks.clone(),
        coord.clone(),
    );
    button.connect_clicked(move |anchor| open_controls(anchor, &controls, &shared, &hooks, &coord));
    button
}

/// Store selections and installed rows must share the same editor, including
/// its per-application state, feedback lifetime and action guards.
pub(in crate::domains::packages_security) fn open_controls(
    anchor: &gtk4::Button,
    controls: &Rc<Controls>,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    coord: &DomainCoordinator,
) {
    controls.present(
        anchor,
        tr(controls.loc, "应用控制", "Application controls"),
        |local, dialog| {
            // Window and package information arrives asynchronously. Reserve
            // room so a button cannot move under the pointer during a click.
            dialog.set_content_height(492);
            build_app_controls(local, shared, hooks, coord, dialog)
        },
    );
}

fn build_app_controls(
    controls: &Rc<Controls>,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    coord: &DomainCoordinator,
    dialog: &libadwaita::Dialog,
) -> gtk4::Box {
    let (app, rt, loc) = (&controls.app, &controls.rt, controls.loc);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(320, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);
    let app_title = sanitize_display_text(app.localized_name(loc.as_code()), MAX_APP_TITLE_CHARS);
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nd-nav-title");
    app_lbl.add_css_class("nd-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let display_id = sanitize_display_text(&app.desktop_id, MAX_DESKTOP_ID_CHARS);
    let id_lbl = gtk4::Label::new(Some(&display_id));
    id_lbl.add_css_class("nd-caption");
    id_lbl.add_css_class("nd-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 34);

    title_col.append(&app_lbl);
    title_col.append(&id_lbl);
    controls.help_on(&id_lbl);
    head.append(&title_col);
    head.append(&controls.launch_button());
    root.append(&head);

    let pages = gtk4::Stack::builder().vhomogeneous(false).build();
    let weak = pages.downgrade();
    let tabs = crate::domains::build_segmented(
        &[
            ("overview", tr(loc, "概览", "Overview"), None),
            ("settings", tr(loc, "启动", "Launch"), None),
            ("services", tr(loc, "服务", "Services"), None),
            ("privacy", tr(loc, "隐私", "Privacy"), None),
        ],
        "overview",
        move |name| {
            if let Some(pages) = weak.upgrade() {
                pages.set_visible_child_name(name);
            }
        },
    );
    root.append(&tabs.container);
    let overview = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    overview.append(&controls.windows());
    overview.append(&build_autostart_section(
        controls, &app_title, shared, coord, dialog,
    ));
    overview.append(&package_section::build(
        &app.desktop_path,
        shared,
        hooks,
        rt,
        coord,
        loc,
    ));
    pages.add_named(&overview, Some("overview"));

    let settings = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let gpu = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    gpu.add_css_class("nd-inset");
    let title = gtk4::Label::new(Some(tr(loc, "显卡运行策略", "GPU routing")));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Start);
    gpu.append(&title);
    gpu.append(&controls.gpu_flow(true));
    settings.append(&gpu);
    settings.append(&build_cpu_section(controls, &shared.cpu_topo));
    let tools = crate::domains::app_controls::build_recipe_row(controls, shared.tools, None);
    tools.add_css_class("nd-inset");
    settings.append(&tools);
    pages.add_named(&settings, Some("settings"));
    let services = services::build(app, rt, coord, loc);
    pages.add_named(&services, Some("services"));
    let privacy = crate::domains::app_controls::portal::editor(rt, coord, loc, app);
    pages.add_named(&privacy, Some("privacy"));
    root.append(&pages);
    root.append(&controls.history());
    root
}
