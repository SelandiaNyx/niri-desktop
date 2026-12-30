//! Domain 4 Submodule (Sub-tab 4 `"ocr-colors"`) — Offline Screen OCR (`niridesk-capture` /
//! `tesseract`) & 24-Color Picked Swatch Ring Buffer (`"capture-ocr-swatches"`).
//!
//! - **What this module owns**:
//!   - One offline region scan for text, codes or both. Plain-text buffers and clipboard
//!     preferences belong to this card and are never stored with the color history.
//!   - Screen Color Picker (`NiriClient::pick_color` + `record_picked_color_swatch` persisted to
//!     SQLite WAL + JSON), a live "current color" detail strip (well + HEX + RGB), and a compact
//!     6×4 (up to 12×2) grid of 28px swatch chips with 1-click `#RRGGBB` clipboard copy.
//!   - Submodules: [`copy_and_sanitize`], [`swatch_detail`], [`wiring`], and [`tests`].
//! - **Does NOT own**: Audio controls (`devices_profiles/`, `mixer_guard/`) or screenshots /
//!   VA-API recording (`capture_record/`).
//! - **Fault-isolation boundaries**: Disables capture/OCR mutations cleanly in `read_only_mode` or
//!   when OCR backends are missing; uses `glib::WeakRef` across all callbacks and async tasks to
//!   prevent GTK reference cycles; sanitizes untrusted display strings against control/Bidi chars.

mod copy_and_sanitize;
mod recognition;
mod swatch_detail;
mod wiring;

#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_group_label, build_section_card, build_tile_grid,
    set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use copy_and_sanitize::format_swatch_count_badge;
use swatch_detail::{
    OCR_COLUMN_MIN_WIDTH, SWATCH_GRID_MAX_COLS, SWATCH_GRID_MIN_COLS, SwatchDetail,
    populate_swatch_flow,
};
use wiring::{OcrColorsWidgets, wire_ocr_colors_widgets};

/// Capacity of the persisted color swatch ring buffer mirrored in SQLite WAL and JSON.
pub(super) const SWATCH_RING_CAPACITY: usize = 24;

/// Format the swatch counter badge clamped to [`SWATCH_RING_CAPACITY`] so oversized persisted
/// snapshots never display values above `24 / 24`.
pub(super) fn format_clamped_swatch_count_badge(count: usize, loc: UiLocale) -> String {
    format_swatch_count_badge(count.min(SWATCH_RING_CAPACITY), loc)
}

/// Build and wire the `"capture-ocr-swatches"` card for Domain 4 sub-tab `"ocr-colors"`.
pub(super) fn build_ocr_colors_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "屏幕识字、扫码与取色", "Screen OCR, Codes & Colors"),
        Some(tr(
            loc,
            "在本机识别框选区域内的文字和条码，或从最近 24 个取色记录中复制颜色。",
            "Read text and codes locally from one selection, or copy any of the last 24 sampled colors.",
        )),
    );

    let ocr_lang_badge = gtk4::Label::new(None);
    let swatch_count_badge = gtk4::Label::new(Some(&format_clamped_swatch_count_badge(
        initial.color_swatches.len(),
        loc,
    )));
    swatch_count_badge.add_css_class("nd-badge");
    swatch_count_badge.add_css_class("nd-tabular");

    actions.append(&ocr_lang_badge);
    actions.append(&swatch_count_badge);

    // Balanced 2-column layout (OCR | Color history) that reflows to 1 column on narrow windows.
    // Each column is a plain group label + content; no nested bordered `.nd-subcard` boxes.
    let ocr_swatch_grid = build_tile_grid(2);

    let ocr_pane = recognition::build(runtime, coord, loc, &ocr_lang_badge);

    // Right pane: picked-color detail strip + compact 24-slot swatch grid
    let swatch_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    swatch_pane.set_valign(gtk4::Align::Start);
    let swatch_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let swatch_title = build_group_label(tr(loc, "取色历史", "Color History"));
    swatch_title.set_hexpand(true);
    swatch_title.set_valign(gtk4::Align::Center);

    let pick_color_btn = gtk4::Button::with_label(tr(loc, "屏幕吸管取色", "Pick Color"));
    pick_color_btn.add_css_class("nd-action-primary");
    pick_color_btn.set_valign(gtk4::Align::Center);
    if runtime.read_only_mode {
        pick_color_btn.set_sensitive(false);
        pick_color_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&pick_color_btn);
    swatch_hdr.append(&swatch_title);
    swatch_hdr.append(&pick_color_btn);

    let detail = SwatchDetail::new(loc);

    let swatch_flow = gtk4::FlowBox::builder()
        .max_children_per_line(SWATCH_GRID_MAX_COLS)
        .min_children_per_line(SWATCH_GRID_MIN_COLS)
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .column_spacing(4)
        .row_spacing(4)
        .halign(gtk4::Align::Start)
        .build();
    swatch_flow.add_css_class("nd-tile-grid");

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "点击任意历史色块即可复制 HEX 颜色代码至剪贴板。",
        "Click any swatch chip to copy its HEX color code to the clipboard.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Fill);
    status_lbl.set_xalign(0.0);
    status_lbl.set_hexpand(true);
    status_lbl.set_single_line_mode(true);
    status_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
    status_lbl.set_width_chars(1);

    let st_weak = status_lbl.downgrade();
    let detail_weak = detail.downgrade();
    populate_swatch_flow(
        &swatch_flow,
        &initial.color_swatches,
        &st_weak,
        &detail_weak,
        loc,
    );

    swatch_pane.append(&swatch_hdr);
    swatch_pane.append(&detail.root);
    swatch_pane.append(&swatch_flow);

    append_tile_to_grid(&ocr_swatch_grid, &ocr_pane, OCR_COLUMN_MIN_WIDTH);
    append_tile_to_grid(&ocr_swatch_grid, &swatch_pane, OCR_COLUMN_MIN_WIDTH);
    body.append(&ocr_swatch_grid);
    body.append(&status_lbl);

    let widgets = OcrColorsWidgets {
        pick_color_btn: &pick_color_btn,
        detail: &detail,
        swatch_flow: &swatch_flow,
        swatch_count_badge: &swatch_count_badge,
        status_lbl: &status_lbl,
    };
    wire_ocr_colors_widgets(&widgets, runtime, coord, loc);

    card
}
