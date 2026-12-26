//! Collapsible `/etc/locale.conf` & `/etc/vconsole.conf` editor for `users_biometrics_ui`.
//!
//! - **What this file owns**: Constructing the `LANG`, `KEYMAP`, and `FONT` entries inside a
//!   collapsed disclosure, marking entries `.nd-user-content`, and wiring the confirmed async
//!   Polkit save button.
//! - **Explicitly does NOT own**: Account group toggles (`users_section.rs`), `fprintd` PAM
//!   switches (`fprintd_section.rs`), or atomic file rewriting (`niridesk-sys`).
//! - **Safety & degradation boundaries**: Read-only mode disables all entries and the save button;
//!   the click handler captures `glib::WeakRef` handles and `WeakRefreshSlot` so destroyed widgets
//!   never leak or form reference cycles.

use std::fmt::Display;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::save_system_locale_vconsole_via_polkit;

use crate::domains::{
    DomainCoordinator, build_disclosure, confirm_action, labeled_field, make_pill_button,
};
use crate::runtime::StudioRuntime;

use super::sanitize::format_error_toast;
use super::{WeakRefreshSlot, trigger_refresh};

pub(super) fn format_locale_failed_toast(loc: UiLocale, err: &dyn Display) -> String {
    format_error_toast(
        loc,
        "保存系统语言与 TTY 配置失败",
        "Failed saving locale.conf and vconsole.conf",
        err,
    )
}

pub(super) struct LocaleSection {
    pub(super) disclosure: gtk4::Box,
    pub(super) lang_entry: gtk4::Entry,
    pub(super) keymap_entry: gtk4::Entry,
    pub(super) font_entry: gtk4::Entry,
}

pub(super) fn build_locale_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    refresh: WeakRefreshSlot,
) -> LocaleSection {
    let editable = !runtime.read_only_mode;

    let lang_entry = gtk4::Entry::new();
    lang_entry.add_css_class("nd-user-content");
    lang_entry.set_placeholder_text(Some("en_US.UTF-8"));
    lang_entry.set_sensitive(editable);

    let keymap_entry = gtk4::Entry::new();
    keymap_entry.add_css_class("nd-user-content");
    keymap_entry.set_placeholder_text(Some("us"));
    keymap_entry.set_sensitive(editable);

    let font_entry = gtk4::Entry::new();
    font_entry.add_css_class("nd-user-content");
    font_entry.set_placeholder_text(Some("Lat2-Terminus16"));
    font_entry.set_sensitive(editable);

    let save_locale_btn = make_pill_button(tr(loc, "保存系统配置", "Save System Config"), false);
    save_locale_btn.set_sensitive(editable);

    let locale_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    locale_box.set_margin_top(6);
    locale_box.append(&labeled_field(tr(loc, "系统 LANG", "System LANG"), &lang_entry));
    locale_box.append(&labeled_field(
        tr(loc, "TTY 键盘 KEYMAP", "TTY KEYMAP"),
        &keymap_entry,
    ));
    locale_box.append(&labeled_field(
        tr(loc, "TTY 字体 FONT", "TTY FONT"),
        &font_entry,
    ));
    let save_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    save_row.set_halign(gtk4::Align::End);
    save_row.append(&save_locale_btn);
    locale_box.append(&save_row);

    let disclosure = build_disclosure(
        tr(loc, "系统语言与 TTY 控制台", "System Locale & TTY Console"),
        Some("locale.conf"),
        false,
        &locale_box,
    );

    let rt = runtime.clone();
    let cd = coord.clone();
    let le_w = lang_entry.downgrade();
    let ke_w = keymap_entry.downgrade();
    let fe_w = font_entry.downgrade();
    save_locale_btn.connect_clicked(move |btn| {
        let (Some(le), Some(ke), Some(fe)) = (le_w.upgrade(), ke_w.upgrade(), fe_w.upgrade())
        else {
            return;
        };
        let lang = le.text().to_string();
        let keymap = ke.text().to_string();
        let font = fe.text().to_string();
        let rt_c = rt.clone();
        let cd_c = cd.clone();
        let rf_c = refresh.clone();
        confirm_action(
            Some(btn),
            tr(loc, "保存系统语言与控制台配置", "Save System Locale & Console"),
            tr(
                loc,
                "将先备份现有配置文件，再经 Polkit 原子更新 locale.conf 与 vconsole.conf。",
                "Back up existing files first, then atomically update /etc/locale.conf and /etc/vconsole.conf via Polkit.",
            ),
            tr(loc, "保存", "Save"),
            move || {
                let cd_end = cd_c.clone();
                let rf_end = rf_c.clone();
                cd_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            save_system_locale_vconsole_via_polkit(&lang, &keymap, &font)
                        })
                        .await
                    },
                    move |res| match res {
                        Ok(Ok(())) => {
                            cd_end.toast(tr(
                                loc,
                                "系统语言与 TTY 配置已保存。",
                                "Saved locale.conf and vconsole.conf.",
                            ));
                            trigger_refresh(&rf_end);
                        }
                        Ok(Err(e)) => cd_end.toast(&format_locale_failed_toast(loc, &e)),
                        Err(e) => cd_end.toast(&format_locale_failed_toast(loc, &e)),
                    },
                );
            },
        );
    });

    LocaleSection {
        disclosure,
        lang_entry,
        keymap_entry,
        font_entry,
    }
}
