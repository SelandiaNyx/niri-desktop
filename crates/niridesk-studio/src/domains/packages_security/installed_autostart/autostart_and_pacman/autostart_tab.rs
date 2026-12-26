//! XDG Autostart tab renderer for `packages_security::installed_autostart::autostart_and_pacman`.
//!
//! - **Owns**: Building autostart rows with resolved icons, origin badges, accessible switches,
//!   and off-thread `set_app_autostart` persistence with rollback on failure.
//! - **Does NOT own**: Installed Arch packages browser (`pacman_tab.rs`), pure filtering and Bidi
//!   sanitization helpers (`helpers.rs`), or the card shell (`browser_card.rs`).
//! - **Safety & lifecycle**: Async `spawn_on_main` callbacks hold `glib::WeakRef` handles to the
//!   row switch and summary label so rebuilt/destroyed tabs never retain or mutate dead widgets;
//!   `rt.read_only_mode` disables switches and blocks writes; display text and errors pass through
//!   `sanitize_display_text` while raw `desktop_id` values are sent to the backend.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AutostartEntry, scan_autostart_entries_for_locale, set_app_autostart};

use super::super::super::shared::{
    AppControlShared, BrowserRenderState, PKG_BROWSER_DEFAULT_LIMIT,
};
use super::super::helpers::{
    format_autostart_summary, resolve_autostart_icon, synthesize_fallback_desktop_entry,
};
use super::helpers::{
    MAX_ENTRY_NAME_CHARS, MAX_ERROR_CHARS, autostart_subtext, autostart_toggle_toast,
    autostart_tooltip, filter_and_sort_autostart_entries, sanitize_display_text,
};
use crate::domains::{
    DomainCoordinator, app_icon_widget, build_list, configure_ellipsize, set_pointer,
};
use crate::runtime::StudioRuntime;

// Single internal call site (`browser_card.rs`); mirrors the 9-arg sibling tab builder signature without a wrapper struct.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::packages_security::installed_autostart) fn populate_autostart_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    shared: &AppControlShared,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let entries = shared.autostart_entries.borrow();
    let desktop_apps = shared.desktop_apps.borrow();
    let app_index = shared.app_index.borrow();

    let matched = filter_and_sort_autostart_entries(&entries, state.query);
    let total = matched.len();
    let display_cap = if state.show_all || !state.query.is_empty() {
        total
    } else {
        total.min(PKG_BROWSER_DEFAULT_LIMIT)
    };
    let enabled_total = entries.iter().filter(|e| e.enabled).count();

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 项"),
        UiLocale::EnUs => format!("{total} Items"),
    });
    summary_lbl.set_text(&format_autostart_summary(
        display_cap,
        total,
        enabled_total,
        entries.len(),
        locale,
    ));
    expand_btn.set_visible(display_cap < total);

    if matched.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未找到匹配的开机自启项目。",
            "No matching autostart entries found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let sum_weak = summary_lbl.downgrade();
    let auto_list = build_list();
    for (_, entry) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = resolve_autostart_icon(entry, &desktop_apps, &app_index);
        let icon_w = app_icon_widget(
            resolved_icon.as_deref(),
            "application-x-executable-symbolic",
            24,
        );
        row.append(&icon_w);

        let display_name = sanitize_display_text(&entry.name, MAX_ENTRY_NAME_CHARS);
        let sub_text = autostart_subtext(entry);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let title_lbl = gtk4::Label::new(Some(&display_name));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.add_css_class("nd-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 40);

        let sub_lbl = gtk4::Label::new(Some(&sub_text));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 58);

        let tip = autostart_tooltip(entry);
        col.set_tooltip_text(Some(&tip));
        col.append(&title_lbl);
        col.append(&sub_lbl);
        row.append(&col);

        let origin_badge = if entry.is_system_provided {
            let b = gtk4::Label::new(Some(tr(locale, "系统自启", "System")));
            b.add_css_class("nd-badge");
            b
        } else {
            let b = gtk4::Label::new(Some(tr(locale, "用户自启", "User")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            b
        };
        row.append(&origin_badge);

        let sw = gtk4::Switch::builder()
            .active(entry.enabled)
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            title_lbl.upcast_ref(),
        ])]);
        set_pointer(&sw);
        if rt.read_only_mode {
            sw.set_sensitive(false);
            sw.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            sw.set_tooltip_text(Some(tr(
                locale,
                "开启或关闭此应用的开机自启",
                "Enable or disable login autostart for this entry",
            )));
        }

        let sw_guard = Rc::new(Cell::new(false));
        let did = entry.desktop_id.clone();
        let fallback_app = desktop_apps
            .iter()
            .find(|a| a.desktop_id == entry.desktop_id)
            .cloned()
            .unwrap_or_else(|| synthesize_fallback_desktop_entry(entry));
        let entries_ref = Rc::clone(&shared.autostart_entries);
        let sum_weak_c = sum_weak.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let loc_code = locale.as_code().to_string();

        sw.connect_state_set(move |sw_w, want| {
            if sw_guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt_c.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw_w.set_sensitive(false);
            let did_bg = did.clone();
            let app_bg = fallback_app.clone();
            let loc_bg = loc_code.clone();
            let sw_weak = sw_w.downgrade();
            let guard_done = Rc::clone(&sw_guard);
            let entries_done = Rc::clone(&entries_ref);
            let sum_weak_done = sum_weak_c.clone();
            let name_done = display_name.clone();
            let coord_done = coord_c.clone();

            rt_c.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let new_state = set_app_autostart(&did_bg, want, Some(&app_bg))
                            .map_err(|e| e.to_string())?;
                        let refreshed = scan_autostart_entries_for_locale(&loc_bg);
                        Ok::<(bool, Vec<AutostartEntry>), String>((new_state, refreshed))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok((new_state, refreshed)) => {
                        let enabled_cnt = refreshed.iter().filter(|e| e.enabled).count();
                        let pool_cnt = refreshed.len();
                        *entries_done.borrow_mut() = refreshed;
                        if let Some(sw_w) = sw_weak.upgrade() {
                            sw_w.set_sensitive(true);
                            guard_done.set(true);
                            sw_w.set_active(new_state);
                            sw_w.set_state(new_state);
                            guard_done.set(false);
                        }
                        if let Some(sum_w) = sum_weak_done.upgrade() {
                            sum_w.set_text(&format_autostart_summary(
                                display_cap,
                                total,
                                enabled_cnt,
                                pool_cnt,
                                locale,
                            ));
                        }
                        coord_done.toast(&autostart_toggle_toast(new_state, &name_done, locale));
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
                        let msg = match locale {
                            UiLocale::ZhCn => format!("修改开机自启失败：{clean_err}"),
                            UiLocale::EnUs => format!("Failed updating autostart: {clean_err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
            glib::Propagation::Stop
        });

        row.append(&sw);
        auto_list.append(&row);
    }
    container.append(&auto_list);
}
