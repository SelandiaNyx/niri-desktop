//! Card `"appearance-fonts-themes"` submodule directory.
//!
//! - **What this module owns**: Cohesive layout, Bidi/control sanitization, finite size clamps,
//!   `glib::WeakRef`-guarded async snapshot application, and unit tests for UI/monospace fonts,
//!   XDG icon themes, and XCursor theme/size controls.
//! - **Submodules**:
//!   - `sanitize`: Whitespace-first Bidi/control sanitization, finite font/cursor clamps, and pure
//!     single-language badge/summary formatters.
//!   - `typography_group`: UI and monospace `.nd-list` row construction.
//!   - `assets_group`: XDG icon theme and cursor theme/size `.nd-list` row construction.
//!   - `snapshot`: `glib::WeakRef` snapshot target bundle, panic-safe update guard, snapshot
//!     applier, and scoped async probe trigger.
//!   - `tests`: Pure headless unit tests for sanitization, clamps, formatting, and read-only gates.
//! - **Explicitly does NOT own**: Interactive signal/apply callbacks (`fonts_actions.rs`),
//!   shared dropdown/preview helpers (`helpers.rs`), or ecosystem theme sync (`ecosystem_card.rs`).
//! - **Lifecycle & safety invariants**:
//!   - Snapshot and probe closures hold only [`glib::WeakRef`] handles to GTK widgets so tearing
//!     down the card cannot create reference cycles or keep widgets alive.
//!   - External Fontconfig/XDG strings are whitespace-collapsed before `is_control()`, stripped of
//!     Unicode Bidi/zero-width marks, and length-bounded before rendering into labels.
//!   - Apply buttons remain disabled while `read_only_mode` is active or discovered lists are empty.

mod assets_group;
mod sanitize;
mod snapshot;
mod typography_group;

pub(super) use sanitize::{
    MAX_META_TEXT_CHARS, clamp_cursor_size_f64, clamp_font_size_f64, format_cursor_badge_text,
    format_font_badge_text, format_icon_badge_text, sanitize_display_text,
};

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{DomainCoordinator, build_section_card, set_pointer};
use crate::runtime::StudioRuntime;

use super::fonts_actions::wire_fonts_card_actions;
use super::helpers::FontsCardRefs;

use self::assets_group::build_assets_group;
use self::snapshot::{SnapshotCaches, WeakSnapshotTargets, build_trigger_probe};
use self::typography_group::build_typography_group;

/// Build Card `"appearance-fonts-themes"` for UI/monospace fonts, XDG icon themes, and cursor
/// theme/size governance.
pub(in crate::domains::appearance) fn build_fonts_themes_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "系统字体、图标与指针主题", "System Fonts, Icons & Cursor Theme"),
        Some(tr(
            loc,
            "动态枚举本机 Fontconfig 字体族、XDG 图标包与鼠标指针主题，同步写入 GTK3/GTK4 settings.ini、gsettings 与 Niri input.kdl。",
            "Enumerate installed Fontconfig fonts, XDG icon packs, and cursor themes; synchronize safely to GTK3/GTK4 settings.ini, gsettings, and Niri input.kdl.",
        )),
    );

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let nerd_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    nerd_badge.add_css_class("nd-badge");
    actions.append(&nerd_badge);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新探测", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&refresh_btn);

    let typo = build_typography_group(&body, loc, runtime.read_only_mode, ro_tip);
    let assets = build_assets_group(&body, loc, runtime.read_only_mode, ro_tip);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在探测系统字体与主题目录…",
        "Scanning installed fonts, icon packs, and cursor themes...",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let caches = SnapshotCaches {
        ui_font_list: Rc::new(RefCell::new(Vec::new())),
        mono_font_list: Rc::new(RefCell::new(Vec::new())),
        icon_id_list: Rc::new(RefCell::new(Vec::new())),
        icon_meta_map: Rc::new(RefCell::new(Vec::new())),
        cursor_id_list: Rc::new(RefCell::new(Vec::new())),
        updating_ui: Rc::new(Cell::new(false)),
    };

    let targets = WeakSnapshotTargets::from_widgets(&nerd_badge, &typo, &assets, &status_lbl);
    let trigger_probe = build_trigger_probe(runtime, coord, loc, targets, caches.clone());
    trigger_probe();

    wire_fonts_card_actions(
        runtime,
        coord,
        loc,
        trigger_probe,
        FontsCardRefs {
            refresh_btn,
            status_lbl,
            ui_dd: typo.ui_dd,
            ui_size_spin: typo.ui_size_spin,
            ui_specimen: typo.ui_specimen,
            ui_active_badge: typo.ui_active_badge,
            apply_ui_btn: typo.apply_ui_btn,
            mono_dd: typo.mono_dd,
            mono_size_spin: typo.mono_size_spin,
            mono_specimen: typo.mono_specimen,
            mono_active_badge: typo.mono_active_badge,
            apply_mono_btn: typo.apply_mono_btn,
            icon_dd: assets.icon_dd,
            icon_meta_lbl: assets.icon_meta_lbl,
            icon_active_badge: assets.icon_active_badge,
            apply_icon_btn: assets.apply_icon_btn,
            cursor_dd: assets.cursor_dd,
            cursor_size_spin: assets.cursor_size_spin,
            cursor_active_badge: assets.cursor_active_badge,
            apply_cursor_btn: assets.apply_cursor_btn,
            size_pills: assets.size_pills,
            ui_font_list: caches.ui_font_list,
            mono_font_list: caches.mono_font_list,
            icon_id_list: caches.icon_id_list,
            icon_meta_map: caches.icon_meta_map,
            cursor_id_list: caches.cursor_id_list,
            updating_ui: caches.updating_ui,
        },
    );

    card
}
