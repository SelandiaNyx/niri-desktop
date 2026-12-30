//! Async appearance probe and `glib::WeakRef`-guarded snapshot applier for Card
//! `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: Weak GTK widget handle bundle ([`WeakSnapshotTargets`]), shared
//!   data cache bundle ([`SnapshotCaches`]), panic-safe `updating_ui` guard, sanitized snapshot
//!   application, and [`build_trigger_probe`].
//! - **Explicitly does NOT own**: Widget layout construction (`typography_group.rs`,
//!   `assets_group.rs`) or interactive signal/apply handlers (`fonts_actions.rs`).
//! - **Lifecycle invariant**: Every GTK widget captured inside the probe callback is stored as a
//!   [`glib::WeakRef`], so an in-flight probe completing after card teardown safely skips dead
//!   widgets without keeping GTK objects alive.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopAppearanceSnapshot, probe_desktop_appearance_snapshot, visible_icon_themes,
};

use crate::domains::{DomainCoordinator, set_badge_state, set_pill_active};
use crate::runtime::StudioRuntime;

use super::super::helpers::{apply_pango_font_preview, populate_dropdown_with_selection};
use super::assets_group::AssetsWidgets;
use super::sanitize::{
    MAX_DISPLAY_TEXT_CHARS, clamp_cursor_size_f64, clamp_font_size_pt, effective_apply_sensitive,
    format_discovery_summary, format_font_badge_text, format_icon_badge_text,
    format_icon_meta_text, format_nerd_badge_state, sanitize_display_text,
};
use super::typography_group::TypographyWidgets;

/// Shared non-widget state caches populated by async appearance probes and read by `fonts_actions`.
#[derive(Clone)]
pub(super) struct SnapshotCaches {
    pub(super) ui_font_list: Rc<RefCell<Vec<String>>>,
    pub(super) mono_font_list: Rc<RefCell<Vec<String>>>,
    pub(super) icon_id_list: Rc<RefCell<Vec<String>>>,
    pub(super) icon_meta_map: Rc<RefCell<Vec<(String, String)>>>,
    pub(super) cursor_id_list: Rc<RefCell<Vec<String>>>,
    pub(super) updating_ui: Rc<Cell<bool>>,
}

/// Weak references to all GTK widgets updated when an appearance snapshot completes.
#[derive(Clone)]
pub(super) struct WeakSnapshotTargets {
    nerd_badge: glib::WeakRef<gtk4::Label>,
    ui_dd: glib::WeakRef<gtk4::DropDown>,
    ui_size_spin: glib::WeakRef<gtk4::SpinButton>,
    apply_ui_btn: glib::WeakRef<gtk4::Button>,
    ui_active_badge: glib::WeakRef<gtk4::Label>,
    ui_specimen: glib::WeakRef<gtk4::Label>,
    mono_dd: glib::WeakRef<gtk4::DropDown>,
    mono_size_spin: glib::WeakRef<gtk4::SpinButton>,
    apply_mono_btn: glib::WeakRef<gtk4::Button>,
    mono_active_badge: glib::WeakRef<gtk4::Label>,
    mono_specimen: glib::WeakRef<gtk4::Label>,
    icon_dd: glib::WeakRef<gtk4::DropDown>,
    apply_icon_btn: glib::WeakRef<gtk4::Button>,
    icon_active_badge: glib::WeakRef<gtk4::Label>,
    icon_meta_lbl: glib::WeakRef<gtk4::Label>,
    cursor_dd: glib::WeakRef<gtk4::DropDown>,
    cursor_size_spin: glib::WeakRef<gtk4::SpinButton>,
    apply_cursor_btn: glib::WeakRef<gtk4::Button>,
    cursor_active_badge: glib::WeakRef<gtk4::Label>,
    status_lbl: glib::WeakRef<gtk4::Label>,
    size_pills: Vec<(u32, glib::WeakRef<gtk4::Button>)>,
}

impl WeakSnapshotTargets {
    /// Downgrade all card widgets into `glib::WeakRef` handles for closure capture.
    pub(super) fn from_widgets(
        nerd_badge: &gtk4::Label,
        typo: &TypographyWidgets,
        assets: &AssetsWidgets,
        status_lbl: &gtk4::Label,
    ) -> Self {
        let size_pills = assets
            .size_pills
            .borrow()
            .iter()
            .map(|(sz, btn)| (*sz, btn.downgrade()))
            .collect();
        Self {
            nerd_badge: nerd_badge.downgrade(),
            ui_dd: typo.ui_dd.downgrade(),
            ui_size_spin: typo.ui_size_spin.downgrade(),
            apply_ui_btn: typo.apply_ui_btn.downgrade(),
            ui_active_badge: typo.ui_active_badge.downgrade(),
            ui_specimen: typo.ui_specimen.downgrade(),
            mono_dd: typo.mono_dd.downgrade(),
            mono_size_spin: typo.mono_size_spin.downgrade(),
            apply_mono_btn: typo.apply_mono_btn.downgrade(),
            mono_active_badge: typo.mono_active_badge.downgrade(),
            mono_specimen: typo.mono_specimen.downgrade(),
            icon_dd: assets.icon_dd.downgrade(),
            apply_icon_btn: assets.apply_icon_btn.downgrade(),
            icon_active_badge: assets.icon_active_badge.downgrade(),
            icon_meta_lbl: assets.icon_meta_lbl.downgrade(),
            cursor_dd: assets.cursor_dd.downgrade(),
            cursor_size_spin: assets.cursor_size_spin.downgrade(),
            apply_cursor_btn: assets.apply_cursor_btn.downgrade(),
            cursor_active_badge: assets.cursor_active_badge.downgrade(),
            status_lbl: status_lbl.downgrade(),
            size_pills,
        }
    }
}

/// Ensures `updating_ui` is always restored to `false` when snapshot application returns.
struct UpdateGuard(Rc<Cell<bool>>);

impl UpdateGuard {
    fn enter(flag: &Rc<Cell<bool>>) -> Self {
        flag.set(true);
        Self(Rc::clone(flag))
    }
}

impl Drop for UpdateGuard {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Create the reusable async probe closure bound to weak widget handles.
pub(super) fn build_trigger_probe(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    targets: WeakSnapshotTargets,
    caches: SnapshotCaches,
) -> Rc<dyn Fn()> {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let ro = runtime.read_only_mode;
    let epoch = Rc::new(Cell::new(0u64));
    Rc::new(move || {
        let current = epoch.get().saturating_add(1);
        epoch.set(current);
        let request = epoch.clone();
        let editor = Rc::downgrade(&rt.appearance);
        let targets_done = targets.clone();
        let caches_done = caches.clone();
        coord_c.spawn_scoped(&rt, probe_desktop_appearance_snapshot(), move |snap| {
            if request.get() != current {
                return;
            }
            // A delayed desktop probe must not overwrite the preference
            // saved while fonts were being enumerated.
            let document = editor.upgrade().and_then(|e| e.reviewed());
            apply_appearance_snapshot(
                &snap,
                document.as_ref().map(|doc| doc.values()),
                &targets_done,
                &caches_done,
                loc,
                ro,
            );
        });
    })
}

fn apply_appearance_snapshot(
    snap: &DesktopAppearanceSnapshot,
    preferences: Option<&niridesk_sys::AppearanceConfigFile>,
    targets: &WeakSnapshotTargets,
    caches: &SnapshotCaches,
    loc: UiLocale,
    read_only_mode: bool,
) {
    let _guard = UpdateGuard::enter(&caches.updating_ui);

    if let Some(nerd_badge) = targets.nerd_badge.upgrade() {
        let (kind, txt) = format_nerd_badge_state(
            snap.fonts.fontconfig_available,
            snap.fonts.has_nerd_font,
            snap.fonts.nerd_fonts.len(),
            loc,
        );
        set_badge_state(&nerd_badge, kind, &txt);
        if !snap.fonts.fontconfig_available {
            nerd_badge.set_tooltip_text(Some(tr(
                loc,
                "无法读取字体目录。现有字体设置保持不变。",
                "Font discovery is unavailable. Existing font preferences are unchanged.",
            )));
        } else {
            nerd_badge.set_tooltip_text(None);
        }
    }

    let ui = preferences.map_or("", |v| v.font.as_str());
    let mono = preferences.map_or("", |v| v.mono_font.as_str());
    let icon = preferences
        .and_then(|v| v.icon_theme.as_deref())
        .unwrap_or_default();
    // UI Font
    let ui_size = clamp_font_size_pt(preferences.map_or(11, |v| v.font_size.round() as u32));
    let ui_count = if let Some(ui_dd) = targets.ui_dd.upgrade() {
        let items = populate_dropdown_with_selection(
            &ui_dd,
            &snap.fonts.ui_fonts,
            ui,
            tr(loc, "未检测到可用字体", "No fonts detected"),
        );
        let len = items.len();
        *caches.ui_font_list.borrow_mut() = items;
        len
    } else {
        caches.ui_font_list.borrow().len()
    };
    if let Some(spin) = targets.ui_size_spin.upgrade() {
        spin.set_value(f64::from(ui_size));
    }
    if let Some(badge) = targets.ui_active_badge.upgrade() {
        badge.set_text(&format_font_badge_text(ui, ui_size, loc));
    }
    if let Some(spec) = targets.ui_specimen.upgrade() {
        // A missing local preference stays in the badge. The specimen
        // must match the draft selected in the dropdown.
        let items = caches.ui_font_list.borrow();
        let selected = targets
            .ui_dd
            .upgrade()
            .and_then(|dd| items.get(dd.selected() as usize))
            .map_or("", String::as_str);
        let clean_fam = sanitize_display_text(selected, MAX_DISPLAY_TEXT_CHARS);
        apply_pango_font_preview(&spec, &clean_fam, ui_size);
    }
    if let Some(btn) = targets.apply_ui_btn.upgrade() {
        update_review(&btn, read_only_mode, ui_count, loc);
    }

    // Monospace Font
    let mono_size = clamp_font_size_pt(preferences.map_or(12, |v| v.mono_size.round() as u32));
    let mono_count = if let Some(mono_dd) = targets.mono_dd.upgrade() {
        let items = populate_dropdown_with_selection(
            &mono_dd,
            &snap.fonts.mono_fonts,
            mono,
            tr(loc, "未检测到等宽字体", "No monospace fonts"),
        );
        let len = items.len();
        *caches.mono_font_list.borrow_mut() = items;
        len
    } else {
        caches.mono_font_list.borrow().len()
    };
    if let Some(spin) = targets.mono_size_spin.upgrade() {
        spin.set_value(f64::from(mono_size));
    }
    if let Some(badge) = targets.mono_active_badge.upgrade() {
        badge.set_text(&format_font_badge_text(mono, mono_size, loc));
    }
    if let Some(spec) = targets.mono_specimen.upgrade() {
        // A missing local preference stays in the badge. The specimen
        // must match the draft selected in the dropdown.
        let items = caches.mono_font_list.borrow();
        let selected = targets
            .mono_dd
            .upgrade()
            .and_then(|dd| items.get(dd.selected() as usize))
            .map_or("", String::as_str);
        let clean_fam = sanitize_display_text(selected, MAX_DISPLAY_TEXT_CHARS);
        apply_pango_font_preview(&spec, &clean_fam, mono_size);
    }
    if let Some(btn) = targets.apply_mono_btn.upgrade() {
        update_review(&btn, read_only_mode, mono_count, loc);
    }

    // XDG Icon Themes
    let active_icon = (!icon.is_empty()).then_some(icon);
    let visible_icons = visible_icon_themes(&snap.icon_themes, active_icon);
    let icon_ids: Vec<String> = visible_icons.iter().map(|t| t.id.clone()).collect();
    let icon_metas: Vec<(String, String)> = visible_icons
        .iter()
        .map(|t| {
            let path_text = t.path.display().to_string();
            let desc = format_icon_meta_text(t.comment.as_deref(), &path_text);
            (t.id.clone(), desc)
        })
        .collect();
    let sel_icon_meta = icon_metas
        .iter()
        .find(|(id, _)| id == icon)
        .or_else(|| icon_metas.first())
        .map(|(_, d)| d.as_str())
        .unwrap_or("XDG")
        .to_string();
    *caches.icon_meta_map.borrow_mut() = icon_metas;

    let icon_count = if let Some(icon_dd) = targets.icon_dd.upgrade() {
        let populated = populate_dropdown_with_selection(
            &icon_dd,
            &icon_ids,
            icon,
            tr(loc, "未检测到图标主题", "No icon themes"),
        );
        let len = populated.len();
        *caches.icon_id_list.borrow_mut() = populated;
        len
    } else {
        caches.icon_id_list.borrow().len()
    };
    if let Some(badge) = targets.icon_active_badge.upgrade() {
        badge.set_text(&format_icon_badge_text(icon, loc));
    }
    if let Some(meta_lbl) = targets.icon_meta_lbl.upgrade() {
        meta_lbl.set_text(&sel_icon_meta);
    }
    if let Some(btn) = targets.apply_icon_btn.upgrade() {
        update_review(&btn, read_only_mode, icon_count, loc);
    }

    // XCursor Theme & Size
    // Pointer targets may disagree. Never label the spin's draft as a
    // value read from an application, portal or compositor.
    let cursor_size = targets
        .cursor_size_spin
        .upgrade()
        .map_or(24, |spin| clamp_cursor_size_f64(spin.value(), 24));
    let cursor_ids: Vec<String> = snap.cursor_themes.iter().map(|t| t.id.clone()).collect();
    let cursor_count = if let Some(cursor_dd) = targets.cursor_dd.upgrade() {
        let populated = populate_dropdown_with_selection(
            &cursor_dd,
            &cursor_ids,
            "",
            tr(loc, "未检测到指针主题", "No cursor themes"),
        );
        let len = populated.len();
        *caches.cursor_id_list.borrow_mut() = populated;
        len
    } else {
        caches.cursor_id_list.borrow().len()
    };
    if let Some(spin) = targets.cursor_size_spin.upgrade() {
        spin.set_value(f64::from(cursor_size));
    }
    for (sz, pill_weak) in &targets.size_pills {
        if let Some(btn) = pill_weak.upgrade() {
            set_pill_active(&btn, *sz == cursor_size);
        }
    }
    if let Some(badge) = targets.cursor_active_badge.upgrade() {
        badge.set_text(tr(loc, "按目标查看", "Review by destination"));
    }
    if let Some(btn) = targets.apply_cursor_btn.upgrade() {
        update_review(&btn, read_only_mode, cursor_count, loc);
    }

    if let Some(status_lbl) = targets.status_lbl.upgrade() {
        status_lbl.set_text(&format_discovery_summary(
            snap.fonts.ui_fonts.len(),
            snap.fonts.mono_fonts.len(),
            visible_icons.len(),
            snap.cursor_themes.len(),
            loc,
        ));
    }
}

fn update_review(btn: &gtk4::Button, read_only: bool, count: usize, loc: UiLocale) {
    btn.set_sensitive(!read_only);
    if !read_only {
        btn.set_tooltip_text((!effective_apply_sensitive(read_only, count)).then(|| {
            tr(
                loc,
                "未找到可应用的资源，仍可预览撤销或恢复默认值。",
                "No resource to apply. Review undo or reset instead.",
            )
        }));
    }
}
