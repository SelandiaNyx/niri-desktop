//! Domain 1 Sub-tab 1 (`"themes"`) — Portable Theme Pack Import/Export & Zero-Network Local
//! Day/Night Polarity Scheduler card.
//!
//! ## What This Module Owns
//! - Portable `.ndtheme` export (quick-save to `$XDG_DATA_HOME/niridesk/theme-packs/` and
//!   GTK 4.12 `FileDialog::save`) and strictly validated import (`FileDialog::open`, symlink-safe,
//!   auto-snapshot backup before applying).
//! - Zero-network local day/night polarity scheduler UI supporting Off, Fixed Clock (midnight
//!   wrap-around), and Solar Latitude (NOAA declination/equation-of-time approximation with safe
//!   polar-day/polar-night display and zero network calls).
//! - Live next-transition preview and 1-click "Apply Polarity Now" action.
//!
//! ## What This Module Does NOT Own
//! - Curated 19 static presets (`themes_presets/`), dynamic color remix (`dynamic_remix/`),
//!   or background timers (zero resident daemon cost).
//!
//! ## Copy Purity & Fault Isolation
//! - All `zh_CN` and `en_US` UI copy strictly passes `validate_single_language_copy`.
//! - Corrupt or missing schedule files safely degrade to `DayNightSchedule::Off`.
//! - Filesystem preparation for `FileDialog` runs off the GTK main thread via `spawn_blocking`.

mod helpers;
mod pack_actions;
mod schedule_ui;

#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::AppearanceSyncHooks;
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::StudioRuntime;

/// Build the compact Portable Theme Packs & Local Day/Night Polarity Scheduler card.
pub(super) fn build_theme_packs_and_schedule_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "便携主题包与昼夜自动极性", "Theme Packs & Day/Night Schedule"),
        Some(tr(
            loc,
            "支持安全校验的主题包导出导入，以及零联网纯本地时钟或太阳高度角深浅切换估算。",
            "Safely export/import portable .ndtheme packs and schedule Dark/Light polarity locally with zero network calls.",
        )),
    );

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let quick_save_btn = make_pill_button(tr(loc, "快速保存主题包", "Quick Save"), false);
    let export_btn = make_pill_button(tr(loc, "导出主题包", "Export .ndtheme"), false);
    let import_btn = make_pill_button(tr(loc, "导入主题包", "Import .ndtheme"), false);
    if ro {
        for b in [&quick_save_btn, &export_btn, &import_btn] {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(ro_tip));
        }
    }
    actions.append(&quick_save_btn);
    actions.append(&export_btn);
    actions.append(&import_btn);

    // Inline feedback row for theme pack path / hint
    let pack_hint = gtk4::Label::new(Some(tr(
        loc,
        "导入前自动保存当前外观快照，并严格拒绝符号链接、超大文件与非法色值。",
        "Imports save a rollback snapshot first and strictly reject symlinks, oversized files, and invalid colors.",
    )));
    pack_hint.add_css_class("nd-caption");
    pack_hint.set_halign(gtk4::Align::Start);
    pack_hint.set_wrap(true);
    body.append(&pack_hint);

    let sched_list = schedule_ui::build_schedule_section(runtime, coord, hooks, loc);
    body.append(&sched_list);

    pack_actions::wire_pack_export_import_buttons(
        &quick_save_btn,
        &export_btn,
        &import_btn,
        runtime,
        coord,
        hooks,
        loc,
    );

    card
}
