//! Per-app XDG autostart toggle section for `app_popover`.
//!
//! - **Owns**: Rendering the autostart row (`Switch` + status caption) and persisting toggle
//!   changes via `niridesk_sys::set_app_autostart` inside `tokio::task::spawn_blocking`.
//! - **Does NOT own**: GPU routing (`gpu_section.rs`), CPU affinity (`cpu_section.rs`), or the
//!   autostart overview tab (`autostart_and_pacman.rs`).
//! - **Safety & lifecycle**: Uses `glib::WeakRef` for `auto_sw` and `auto_cap` inside async
//!   callbacks so closing the popover while a toggle is in flight cannot retain or mutate dead
//!   widgets; validates `desktop_id` before hitting the backend and sanitizes toast text.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, DesktopAppEntry, scan_autostart_entries_for_locale, set_app_autostart,
};

use super::super::super::shared::AppControlShared;
use super::super::helpers::autostart_status_caption;
use super::sanitize::{MAX_ERROR_CHARS, sanitize_display_text, validate_app_desktop_id};
use crate::domains::{DomainCoordinator, set_pointer};
use crate::runtime::StudioRuntime;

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
        .autostart_entries
        .borrow()
        .iter()
        .find(|e| e.desktop_id == app.desktop_id)
        .cloned();
    let cur_auto_on = initial_auto_entry.as_ref().is_some_and(|e| e.enabled);
    let auto_cap = gtk4::Label::new(Some(autostart_status_caption(
        initial_auto_entry.as_ref(),
        loc,
    )));
    auto_cap.add_css_class("nd-caption");
    auto_cap.set_halign(gtk4::Align::Start);
    auto_col.append(&auto_title);
    auto_col.append(&auto_cap);

    let auto_sw = gtk4::Switch::builder()
        .active(cur_auto_on)
        .valign(gtk4::Align::Center)
        .build();
    auto_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        auto_title.upcast_ref(),
    ])]);
    set_pointer(&auto_sw);
    if rt.read_only_mode {
        auto_sw.set_sensitive(false);
    }

    {
        let sw_guard = Rc::new(Cell::new(false));
        let app_c = app.clone();
        let app_title_c = app_title.to_string();
        let auto_entries_ref = Rc::clone(&shared.autostart_entries);
        let cap_weak = auto_cap.downgrade();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let loc_code = loc.as_code().to_string();

        auto_sw.connect_state_set(move |sw, want| {
            if sw_guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt_c.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let did = app_c.desktop_id.clone();
            let did_done = did.clone();
            let app_bg = app_c.clone();
            let loc_bg = loc_code.clone();
            let sw_weak = sw.downgrade();
            let guard_done = Rc::clone(&sw_guard);
            let entries_done = Rc::clone(&auto_entries_ref);
            let cap_done = cap_weak.clone();
            let sync_done = Rc::clone(&sync_row_badges);
            let title_done = app_title_c.clone();
            let coord_done = coord_c.clone();

            rt_c.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        validate_app_desktop_id(&did)?;
                        let new_state = set_app_autostart(&did, want, Some(&app_bg))
                            .map_err(|e| e.to_string())?;
                        let refreshed = scan_autostart_entries_for_locale(&loc_bg);
                        Ok::<(bool, Vec<AutostartEntry>), String>((new_state, refreshed))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    match res {
                        Ok((new_state, refreshed)) => {
                            let matched =
                                refreshed.iter().find(|e| e.desktop_id == did_done).cloned();
                            *entries_done.borrow_mut() = refreshed;
                            if let Some(sw_w) = sw_weak.upgrade() {
                                sw_w.set_sensitive(true);
                                guard_done.set(true);
                                sw_w.set_active(new_state);
                                sw_w.set_state(new_state);
                                guard_done.set(false);
                            }
                            if let Some(cap_w) = cap_done.upgrade() {
                                cap_w.set_text(autostart_status_caption(matched.as_ref(), loc));
                            }
                            sync_done();
                            let msg = match (new_state, loc) {
                                (true, UiLocale::ZhCn) => format!("已开启开机自启：{title_done}"),
                                (false, UiLocale::ZhCn) => format!("已关闭开机自启：{title_done}"),
                                (true, UiLocale::EnUs) => {
                                    format!("Enabled autostart for {title_done}")
                                }
                                (false, UiLocale::EnUs) => {
                                    format!("Disabled autostart for {title_done}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            if let Some(sw_w) = sw_weak.upgrade() {
                                sw_w.set_sensitive(true);
                                guard_done.set(true);
                                sw_w.set_active(!want);
                                sw_w.set_state(!want);
                                guard_done.set(false);
                            }
                            let clean_err = sanitize_display_text(&err, MAX_ERROR_CHARS);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("修改开机自启失败：{clean_err}"),
                                UiLocale::EnUs => format!("Failed updating autostart: {clean_err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    auto_card.append(&auto_col);
    auto_card.append(&auto_sw);
    auto_card
}
