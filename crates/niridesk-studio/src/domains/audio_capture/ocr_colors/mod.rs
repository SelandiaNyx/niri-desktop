//! Domain 4 Submodule (Sub-tab 4 `"ocr-colors"`) — Offline Screen OCR (`niridesk-capture` /
//! `tesseract`) & 24-Color Picked Swatch Ring Buffer (`"capture-ocr-swatches"`).
//!
//! - **What this module owns**:
//!   - Offline Screen OCR (`run_screen_ocr` with `chi_sim+eng` / `eng` auto language selection),
//!     editable result buffer, and 1-click clipboard copy.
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
mod swatch_detail;
mod wiring;

#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::build_icon_pill;
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_group_label, build_section_card, build_tile_grid,
    make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use copy_and_sanitize::{
    format_ocr_engine_badge, format_swatch_count_badge, ocr_engine_tooltip,
};
use swatch_detail::{
    OCR_COLUMN_MIN_WIDTH, OCR_TEXT_MIN_HEIGHT, SWATCH_GRID_MAX_COLS, SWATCH_GRID_MIN_COLS,
    SwatchDetail, populate_swatch_flow,
};
use wiring::{OcrCapabilities, OcrColorsWidgets, wire_ocr_colors_widgets};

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
    let native_capture_available = initial.wallpaper_library.backends.niridesk_capture;
    let has_tesseract = !initial.tesseract_langs.is_empty();
    let has_chi_sim = initial.tesseract_langs.iter().any(|l| l == "chi_sim");
    let ocr_ready = native_capture_available || has_tesseract;

    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "离线屏幕识字与 24 色取色盘",
            "Offline Screen OCR & 24-Color Swatches",
        ),
        Some(tr(
            loc,
            "离线框选识别屏幕中英文文字并支持编辑复制，同时保存最近 24 个屏幕吸管取色记录。",
            "Run offline screen OCR across Chinese and English text and copy any of the 24 recent picked screen color swatches.",
        )),
    );

    let (ocr_badge_kind, ocr_badge_txt) =
        format_ocr_engine_badge(native_capture_available, has_tesseract, has_chi_sim, loc);
    let ocr_lang_badge = gtk4::Label::new(None);
    set_badge_state(&ocr_lang_badge, ocr_badge_kind, ocr_badge_txt);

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

    // Left pane: Offline Screen OCR
    let ocr_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    ocr_pane.set_valign(gtk4::Align::Start);
    let ocr_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let ocr_title = build_group_label(tr(loc, "屏幕识字", "Screen OCR"));
    ocr_title.set_hexpand(true);
    ocr_title.set_valign(gtk4::Align::Center);
    ocr_title.set_tooltip_text(Some(ocr_engine_tooltip(native_capture_available, loc)));

    let copy_ocr_btn = build_icon_pill(
        "edit-copy-symbolic",
        "edit-copy-symbolic",
        tr(loc, "复制识别文本", "Copy recognized text"),
    );

    let run_ocr_btn = gtk4::Button::with_label(tr(loc, "框选识字", "Capture OCR"));
    run_ocr_btn.add_css_class("nd-action-primary");
    run_ocr_btn.set_valign(gtk4::Align::Center);
    if !ocr_ready {
        run_ocr_btn.set_sensitive(false);
        run_ocr_btn.set_tooltip_text(Some(tr(
            loc,
            "未检测到 niridesk-capture 或离线 OCR 语言包",
            "niridesk-capture or offline OCR language packs not detected",
        )));
    } else if runtime.read_only_mode {
        run_ocr_btn.set_sensitive(false);
        run_ocr_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&run_ocr_btn);

    let ocr_install_btn = make_pill_button(tr(loc, "前往仓库安装", "Install OCR"), false);
    ocr_install_btn.set_valign(gtk4::Align::Center);
    ocr_install_btn.set_visible(!ocr_ready);
    ocr_install_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到仓库搜索安装 tesseract 与离线语言包",
        "Open Repo Search to install tesseract and language packs",
    )));

    ocr_hdr.append(&ocr_title);
    ocr_hdr.append(&ocr_install_btn);
    ocr_hdr.append(&copy_ocr_btn);
    ocr_hdr.append(&run_ocr_btn);

    let ocr_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(OCR_TEXT_MIN_HEIGHT)
        .hexpand(true)
        .build();
    ocr_scroll.add_css_class("nd-inset");
    let ocr_view = gtk4::TextView::builder()
        .editable(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(2)
        .bottom_margin(2)
        .left_margin(2)
        .right_margin(2)
        .build();
    ocr_view.add_css_class("nd-code-editor");
    ocr_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "识别文本",
        "Recognized text",
    ))]);
    ocr_scroll.set_child(Some(&ocr_view));

    ocr_pane.append(&ocr_hdr);
    ocr_pane.append(&ocr_scroll);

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
        ocr_lang_badge: &ocr_lang_badge,
        ocr_title: &ocr_title,
        copy_ocr_btn: &copy_ocr_btn,
        run_ocr_btn: &run_ocr_btn,
        ocr_install_btn: &ocr_install_btn,
        ocr_view: &ocr_view,
        pick_color_btn: &pick_color_btn,
        detail: &detail,
        swatch_flow: &swatch_flow,
        swatch_count_badge: &swatch_count_badge,
        status_lbl: &status_lbl,
    };
    let caps = OcrCapabilities {
        native_capture_available,
        has_tesseract,
        has_chi_sim,
    };
    wire_ocr_colors_widgets(&widgets, caps, runtime, coord, loc);

    card
}
