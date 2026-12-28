//! Application popover login controls. All mutations and undo share the list's
//! generation guard and worker. Retain only weak references to status labels.

use super::super::super::shared::AppControlShared;
use super::super::autostart_controls::LoginControl;
use super::super::helpers::autostart_status_caption;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::DesktopAppEntry;
use std::rc::Rc;

pub(super) fn build_autostart_section(
    app: &DesktopAppEntry,
    app_title: &str,
    shared: &AppControlShared,
    sync_row_badges: Rc<dyn Fn()>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let auto_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    auto_card.add_css_class("nd-inset");
    let auto_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    auto_col.set_hexpand(true);
    let auto_title = gtk4::Label::new(Some(tr(loc, "开机自启", "Autostart on Login")));
    auto_title.add_css_class("nd-row-title");
    auto_title.set_halign(gtk4::Align::Start);

    let initial_auto_entry = shared
        .autostart
        .entries
        .borrow()
        .iter()
        .find(|e| e.desktop_id == app.desktop_id)
        .cloned();
    let auto_cap = gtk4::Label::new(Some(autostart_status_caption(
        initial_auto_entry.as_ref(),
        loc,
    )));
    auto_cap.add_css_class("nd-caption");
    auto_cap.set_halign(gtk4::Align::Start);
    auto_col.append(&auto_title);
    auto_col.append(&auto_cap);

    auto_card.append(&auto_col);
    let cap = auto_cap.downgrade();
    let state = Rc::clone(&shared.autostart);
    let id = app.desktop_id.clone();
    let refresh = Rc::new(move || {
        if let Some(label) = cap.upgrade() {
            let entries = state.entries.borrow();
            label.set_text(autostart_status_caption(
                entries.iter().find(|e| e.desktop_id == id),
                loc,
            ));
        }
        sync_row_badges();
    });
    LoginControl {
        id: &app.desktop_id,
        title: app_title,
        entry: initial_auto_entry.as_ref(),
        app: Some(app),
        state: &shared.autostart,
        refresh_popover: Some(refresh),
    }
    .append(&auto_card, &auto_title, rt, coord, loc);
    auto_card
}
