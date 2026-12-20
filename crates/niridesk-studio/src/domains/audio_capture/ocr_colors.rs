//! Domain 4 Submodule (Sub-tab 4 `"ocr-colors"`) — Offline Screen OCR (`niridesk-capture` /
//! `tesseract`) & 24-Color Picked Swatch Ring Buffer (`"capture-ocr-swatches"`).
//!
//! - **What this file owns**:
//!   - Offline Screen OCR (`run_screen_ocr` with `chi_sim+eng` / `eng` auto language selection),
//!     editable result buffer, and 1-click clipboard copy.
//!   - Screen Color Picker (`NiriClient::pick_color` + `record_picked_color_swatch` persisted to
//!     SQLite WAL + JSON), a live "current color" detail strip (well + HEX + RGB), and a compact
//!     6×4 (up to 12×2) grid of 28px swatch chips with 1-click `#RRGGBB` clipboard copy.
//! - **Does NOT own**: Audio controls (`devices_profiles.rs`, `mixer_guard.rs`) or screenshots /
//!   VA-API recording (`capture_record.rs`).
//! - **Fault-isolation boundaries**: Disables capture/OCR mutations cleanly in `read_only_mode` or
//!   when OCR backends are missing; dynamically recognizes `Niri` IPC unavailability without crashing.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PickedColorSwatch, StateStore, default_color_swatches_json_path, default_state_db_path,
    is_niridesk_capture_available, load_swatches_json, record_picked_color_swatch, run_screen_ocr,
};

use super::build_icon_pill;
use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_group_label, build_section_card,
    build_tile_grid, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) enum PickColorErr {
    Cancelled,
    Failed(String),
}

pub(super) fn format_pick_color_error(err: &PickColorErr, loc: UiLocale) -> String {
    match (err, loc) {
        (PickColorErr::Cancelled, UiLocale::ZhCn) => "已取消屏幕取色。".to_string(),
        (PickColorErr::Cancelled, UiLocale::EnUs) => "Color pick cancelled.".to_string(),
        (PickColorErr::Failed(msg), UiLocale::ZhCn) => format!("屏幕取色失败：{msg}"),
        (PickColorErr::Failed(msg), UiLocale::EnUs) => format!("Color pick failed: {msg}"),
    }
}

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

    let swatch_count_badge = gtk4::Label::new(Some(&format_swatch_count_badge(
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
    let ocr_engine_tip = |native: bool| {
        if native {
            tr(
                loc,
                "离线屏幕识字 OCR (niridesk-capture)",
                "Offline Screen OCR (niridesk-capture)",
            )
        } else {
            tr(
                loc,
                "离线屏幕识字 OCR (tesseract)",
                "Offline Screen OCR (tesseract)",
            )
        }
    };
    let ocr_title = build_group_label(tr(loc, "屏幕识字", "Screen OCR"));
    ocr_title.set_hexpand(true);
    ocr_title.set_valign(gtk4::Align::Center);
    ocr_title.set_tooltip_text(Some(ocr_engine_tip(native_capture_available)));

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
    {
        let coord_ocr = coord.clone();
        ocr_install_btn.connect_clicked(move |_| {
            coord_ocr.navigate_to(niridesk_ipc::StudioTab::PackagesSecurity, "pkg-repo-search");
        });
    }
    ocr_hdr.append(&ocr_title);
    ocr_hdr.append(&ocr_install_btn);
    ocr_hdr.append(&copy_ocr_btn);
    ocr_hdr.append(&run_ocr_btn);

    if !native_capture_available {
        let badge_p = ocr_lang_badge;
        let title_p = ocr_title;
        let run_p = run_ocr_btn.clone();
        let inst_p = ocr_install_btn;
        let ro_p = runtime.read_only_mode;
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(is_niridesk_capture_available)
                    .await
                    .unwrap_or(false)
            },
            move |cap_ok| {
                if !cap_ok {
                    return;
                }
                let (bk, bt) = format_ocr_engine_badge(true, has_tesseract, has_chi_sim, loc);
                set_badge_state(&badge_p, bk, bt);
                title_p.set_tooltip_text(Some(tr(
                    loc,
                    "离线屏幕识字 OCR (niridesk-capture)",
                    "Offline Screen OCR (niridesk-capture)",
                )));
                inst_p.set_visible(false);
                if !ro_p {
                    run_p.set_sensitive(true);
                    run_p.set_tooltip_text(None);
                }
            },
        );
    }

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

    populate_swatch_flow(&swatch_flow, &initial.color_swatches, &status_lbl, &detail, loc);

    swatch_pane.append(&swatch_hdr);
    swatch_pane.append(&detail.root);
    swatch_pane.append(&swatch_flow);

    append_tile_to_grid(&ocr_swatch_grid, &ocr_pane, OCR_COLUMN_MIN_WIDTH);
    append_tile_to_grid(&ocr_swatch_grid, &swatch_pane, OCR_COLUMN_MIN_WIDTH);
    body.append(&ocr_swatch_grid);
    body.append(&status_lbl);

    // Wire Copy OCR Text
    {
        let buf = ocr_view.buffer();
        let st_lbl = status_lbl.clone();
        let coord_c = coord.clone();
        copy_ocr_btn.connect_clicked(move |_| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            if text.trim().is_empty() {
                coord_c.toast(tr(loc, "当前没有可复制的识别文本。", "No OCR text to copy."));
                return;
            }
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&text);
            }
            let msg = tr(loc, "已复制识字文本至剪贴板。", "Copied OCR text to clipboard.");
            st_lbl.set_text(msg);
            coord_c.toast(msg);
        });
    }

    // Wire Offline Screen OCR
    {
        let rt = runtime.clone();
        let buf = ocr_view.buffer();
        let st_lbl = status_lbl.clone();
        let coord_c = coord.clone();
        run_ocr_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let ocr_lang = if has_chi_sim { "chi_sim+eng" } else { "eng" };
            let buf_done = buf.clone();
            let st_done = st_lbl.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { run_screen_ocr(Some(ocr_lang), true).await.map_err(|e| e.to_string()) },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(out) => {
                            buf_done.set_text(&out.text);
                            let msg = tr(
                                loc,
                                "识字完成，文本已自动复制至剪贴板。",
                                "OCR complete; recognized text copied to clipboard.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("屏幕识字未完成：{err}"),
                                UiLocale::EnUs => format!("Screen OCR failed: {err}"),
                            };
                            st_done.set_text(&msg);
                            st_done.set_tooltip_text(Some(&msg));
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Wire Screen Color Picker
    {
        let rt = runtime.clone();
        let flow_c = swatch_flow;
        let st_lbl = status_lbl;
        let cnt_badge = swatch_count_badge;
        let detail_c = detail;
        let coord_c = coord.clone();
        pick_color_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                let msg = tr(
                    loc,
                    "未连接到 Niri 合成器，无法取色。",
                    "Niri compositor IPC unavailable for color picking.",
                );
                st_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            };
            btn.set_sensitive(false);
            let flow_done = flow_c.clone();
            let st_done = st_lbl.clone();
            let badge_done = cnt_badge.clone();
            let detail_done = detail_c.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let picked_rgb = client
                        .pick_color()
                        .await
                        .map_err(|e| PickColorErr::Failed(e.to_string()))?;
                    let (r, g, b) = picked_rgb.ok_or(PickColorErr::Cancelled)?;
                    tokio::task::spawn_blocking(move || {
                        let json_path = default_color_swatches_json_path();
                        let store = StateStore::open_wal(default_state_db_path())
                            .map_err(|e| PickColorErr::Failed(e.to_string()))?;
                        let picked =
                            record_picked_color_swatch(&store, Some(&json_path), r, g, b, 255)
                                .map_err(|e| PickColorErr::Failed(e.to_string()))?;
                        let list = load_swatches_json(&json_path);
                        Ok::<_, PickColorErr>((picked, list))
                    })
                    .await
                    .map_err(|e| PickColorErr::Failed(e.to_string()))?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((picked, list)) => {
                            if let Some(display) = gdk4::Display::default() {
                                display.clipboard().set_text(&picked.info.hex);
                            }
                            populate_swatch_flow(&flow_done, &list, &st_done, &detail_done, loc);
                            badge_done.set_text(&format_swatch_count_badge(list.len().min(24), loc));
                            st_done.set_text(&picked.info.hex);
                            st_done.set_tooltip_text(Some(&picked.info.hex));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("已取色并复制：{}", picked.info.hex),
                                UiLocale::EnUs => format!("Picked & copied {}", picked.info.hex),
                            });
                        }
                        Err(err) => {
                            let msg = format_pick_color_error(&err, loc);
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    card
}

/// Live "current color" strip above the swatch grid: a 32px color well + mono HEX + RGB readout.
/// Shows the most recent pick on load and whichever swatch the user clicks afterwards.
#[derive(Clone)]
struct SwatchDetail {
    root: gtk4::Box,
    well: gtk4::DrawingArea,
    color: Rc<RefCell<Option<gdk4::RGBA>>>,
    hex_lbl: gtk4::Label,
    rgb_lbl: gtk4::Label,
    locale: UiLocale,
}

impl SwatchDetail {
    fn new(locale: UiLocale) -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        root.add_css_class("nd-inset");

        let color: Rc<RefCell<Option<gdk4::RGBA>>> = Rc::new(RefCell::new(None));
        let well = gtk4::DrawingArea::builder()
            .content_width(SWATCH_WELL_PX)
            .content_height(SWATCH_WELL_PX)
            .valign(gtk4::Align::Center)
            .build();
        {
            let color_r = Rc::clone(&color);
            well.set_draw_func(move |_, cr, w, h| {
                paint_swatch(cr, f64::from(w), f64::from(h), *color_r.borrow());
            });
        }

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.set_valign(gtk4::Align::Center);
        col.set_hexpand(true);
        let hex_lbl = gtk4::Label::new(None);
        hex_lbl.add_css_class("nd-metric-sm");
        hex_lbl.add_css_class("nd-tabular");
        hex_lbl.set_halign(gtk4::Align::Start);
        let rgb_lbl = gtk4::Label::new(None);
        rgb_lbl.add_css_class("nd-caption");
        rgb_lbl.add_css_class("nd-tabular");
        rgb_lbl.set_halign(gtk4::Align::Start);
        col.append(&hex_lbl);
        col.append(&rgb_lbl);

        root.append(&well);
        root.append(&col);
        let detail = Self {
            root,
            well,
            color,
            hex_lbl,
            rgb_lbl,
            locale,
        };
        detail.show(None);
        detail
    }

    /// Display `swatch` (or a calm empty state when `None`).
    fn show(&self, swatch: Option<&PickedColorSwatch>) {
        match swatch {
            Some(s) => {
                *self.color.borrow_mut() = gdk4::RGBA::parse(&s.info.hex).ok();
                self.hex_lbl.set_text(&s.info.hex);
                self.hex_lbl.add_css_class("nd-user-content");
                self.rgb_lbl.set_text(&s.rgb_css);
                self.rgb_lbl.add_css_class("nd-user-content");
            }
            None => {
                *self.color.borrow_mut() = None;
                self.hex_lbl.remove_css_class("nd-user-content");
                self.hex_lbl
                    .set_text(tr(self.locale, "尚无取色记录", "No colors picked yet"));
                self.rgb_lbl.remove_css_class("nd-user-content");
                self.rgb_lbl.set_text(tr(
                    self.locale,
                    "点击「屏幕吸管取色」从屏幕任意位置取色",
                    "Use Pick Color to sample any pixel on screen",
                ));
            }
        }
        self.well.queue_draw();
    }
}

/// Fill a swatch rectangle with `rgba` (neutral grey when unknown / empty).
fn paint_swatch(cr: &gtk4::cairo::Context, w: f64, h: f64, rgba: Option<gdk4::RGBA>) {
    match rgba {
        Some(c) => cr.set_source_rgba(
            f64::from(c.red()),
            f64::from(c.green()),
            f64::from(c.blue()),
            f64::from(c.alpha()),
        ),
        None => cr.set_source_rgba(0.5, 0.5, 0.5, 0.25),
    }
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();
}

/// Size (px) of the large color well in the detail strip.
const SWATCH_WELL_PX: i32 = 32;
/// Size (px) of each compact swatch inside its 28px icon-only chip.
const SWATCH_CHIP_PX: i32 = 18;
/// Swatch grid columns: 6×4 at minimum (24 slots), widening to 12×2 on roomy columns.
const SWATCH_GRID_MIN_COLS: u32 = 6;
const SWATCH_GRID_MAX_COLS: u32 = 12;
/// Minimum width of the OCR / color history columns before reflowing to one column.
const OCR_COLUMN_MIN_WIDTH: i32 = 320;
/// Comfortable minimum height of the editable OCR text inset.
const OCR_TEXT_MIN_HEIGHT: i32 = 200;

fn populate_swatch_flow(
    flow: &gtk4::FlowBox,
    swatches: &[PickedColorSwatch],
    status_lbl: &gtk4::Label,
    detail: &SwatchDetail,
    locale: UiLocale,
) {
    while let Some(c) = flow.first_child() {
        flow.remove(&c);
    }

    // Newest-first ring buffer: slot 0 is the most recent pick.
    detail.show(swatches.first());
    flow.set_visible(!swatches.is_empty());

    for swatch in swatches.iter().take(24) {
        let hex = swatch.info.hex.clone();
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-pill-btn");
        btn.add_css_class("icon-only");
        btn.add_css_class("nd-user-content");
        btn.set_tooltip_text(Some(&hex));
        btn.update_property(&[gtk4::accessible::Property::Label(&hex)]);
        set_pointer(&btn);

        let preview = gtk4::DrawingArea::builder()
            .content_width(SWATCH_CHIP_PX)
            .content_height(SWATCH_CHIP_PX)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .build();
        let parsed = gdk4::RGBA::parse(&hex).ok();
        preview.set_draw_func(move |_, cr, w, h| {
            paint_swatch(cr, f64::from(w), f64::from(h), parsed);
        });
        btn.set_child(Some(&preview));

        let hex_c = hex.clone();
        let st_c = status_lbl.clone();
        let detail_c = detail.clone();
        let swatch_c = swatch.clone();
        btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&hex_c);
            }
            detail_c.show(Some(&swatch_c));
            let msg = match locale {
                UiLocale::ZhCn => format!("已复制颜色代码 {hex_c}"),
                UiLocale::EnUs => format!("Copied color {hex_c}"),
            };
            st_c.set_text(&msg);
            st_c.set_tooltip_text(Some(&msg));
        });
        append_tile_to_grid(flow, &btn, 0);
    }
}

pub(super) fn format_swatch_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("已存 {count} / 24 色"),
        UiLocale::EnUs => format!("{count} / 24 Swatches"),
    }
}

pub(super) fn format_ocr_engine_badge(
    native_capture: bool,
    has_tesseract: bool,
    has_chi_sim: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str) {
    match (native_capture, has_tesseract, has_chi_sim) {
        (true, _, true) => (
            BadgeKind::Ok,
            tr(locale, "原生中英双语就绪", "Native ZH+EN Ready"),
        ),
        (true, true, false) => (
            BadgeKind::Ok,
            tr(locale, "原生英文识字就绪", "Native EN Ready"),
        ),
        (true, false, false) => (
            BadgeKind::Ok,
            tr(
                locale,
                "niridesk-capture OCR 就绪",
                "niridesk-capture OCR Ready",
            ),
        ),
        (false, _, true) => (
            BadgeKind::Ok,
            tr(locale, "中英双语包已就绪", "Chinese + English Ready"),
        ),
        (false, true, false) => (
            BadgeKind::Accent,
            tr(locale, "英文识别包已就绪", "English Pack Ready"),
        ),
        (false, false, false) => (
            BadgeKind::Warn,
            tr(locale, "未安装 OCR 语言包", "OCR Language Pack Missing"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_and_swatch_badges_obey_single_language_copy() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };
            for (native, tess, chi) in [
                (true, true, true),
                (true, true, false),
                (true, false, false),
                (false, true, true),
                (false, true, false),
                (false, false, false),
            ] {
                let (_kind, txt) = format_ocr_engine_badge(native, tess, chi, loc);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, txt),
                    Ok(())
                );
            }
            for n in [0, 5, 24] {
                let stxt = format_swatch_count_badge(n, loc);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &stxt),
                    Ok(())
                );
            }
            let cancelled = format_pick_color_error(&PickColorErr::Cancelled, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &cancelled),
                Ok(())
            );
        }
    }
}
