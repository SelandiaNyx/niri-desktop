//! Domain 4 Submodule (Sub-tab 4 `"ocr-colors"`) — Offline Screen OCR (`selandia-capture` /
//! `tesseract`) & 24-Color Picked Swatch Ring Buffer (`"capture-ocr-swatches"`).
//!
//! - **What this file owns**:
//!   - Offline Screen OCR (`run_screen_ocr` with `chi_sim+eng` / `eng` auto language selection),
//!     editable result buffer, and 1-click clipboard copy.
//!   - Screen Color Picker (`NiriClient::pick_color` + `record_picked_color_swatch` persisted to
//!     SQLite WAL + JSON) and 24-slot Cairo swatch chip grid with 1-click `#RRGGBB` clipboard copy.
//! - **Does NOT own**: Audio controls (`devices_profiles.rs`, `mixer_guard.rs`) or screenshots /
//!   VA-API recording (`capture_record.rs`).
//! - **Fault-isolation boundaries**: Disables capture/OCR mutations cleanly in `read_only_mode` or
//!   when OCR backends are missing; dynamically recognizes `Niri` IPC unavailability without crashing.

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    PickedColorSwatch, StateStore, default_color_swatches_json_path, default_state_db_path,
    is_selandia_capture_available, load_swatches_json, record_picked_color_swatch, run_screen_ocr,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
    set_pointer,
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
    let native_capture_available = initial.wallpaper_library.backends.selandia_capture;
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
    swatch_count_badge.add_css_class("nyx-badge");
    swatch_count_badge.add_css_class("nyx-tabular");

    actions.append(&ocr_lang_badge);
    actions.append(&swatch_count_badge);

    let ocr_swatch_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    // Left pane: Offline Screen OCR
    let ocr_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    ocr_pane.add_css_class("nyx-subcard");
    let ocr_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ocr_title = gtk4::Label::new(Some(if native_capture_available {
        tr(
            loc,
            "离线屏幕识字 OCR (selandia-capture)",
            "Offline Screen OCR (selandia-capture)",
        )
    } else {
        tr(
            loc,
            "离线屏幕识字 OCR (tesseract)",
            "Offline Screen OCR (tesseract)",
        )
    }));
    ocr_title.add_css_class("nyx-nav-title");
    ocr_title.set_halign(gtk4::Align::Start);
    ocr_title.set_hexpand(true);

    let copy_ocr_btn = gtk4::Button::with_label(tr(loc, "复制", "Copy"));
    copy_ocr_btn.add_css_class("nyx-pill-btn");
    copy_ocr_btn.set_tooltip_text(Some(tr(loc, "复制识别文本", "Copy recognized text")));
    set_pointer(&copy_ocr_btn);

    let run_ocr_btn = gtk4::Button::with_label(tr(loc, "框选识字", "Capture OCR"));
    run_ocr_btn.add_css_class("nyx-action-primary");
    if !ocr_ready {
        run_ocr_btn.set_sensitive(false);
        run_ocr_btn.set_tooltip_text(Some(tr(
            loc,
            "未检测到 selandia-capture 或离线 OCR 语言包",
            "selandia-capture or offline OCR language packs not detected",
        )));
    } else if runtime.read_only_mode {
        run_ocr_btn.set_sensitive(false);
        run_ocr_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&run_ocr_btn);

    let ocr_install_btn = make_pill_button(tr(loc, "前往仓库安装", "Install OCR"), false);
    ocr_install_btn.set_visible(!ocr_ready);
    ocr_install_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到仓库搜索安装 tesseract 与离线语言包",
        "Open Repo Search to install tesseract and language packs",
    )));
    {
        let coord_ocr = coord.clone();
        ocr_install_btn.connect_clicked(move |_| {
            coord_ocr.navigate_to(selandia_ipc::StudioTab::PackagesSecurity, "pkg-repo-search");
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
                tokio::task::spawn_blocking(is_selandia_capture_available)
                    .await
                    .unwrap_or(false)
            },
            move |cap_ok| {
                if !cap_ok {
                    return;
                }
                let (bk, bt) = format_ocr_engine_badge(true, has_tesseract, has_chi_sim, loc);
                set_badge_state(&badge_p, bk, bt);
                title_p.set_text(tr(
                    loc,
                    "离线屏幕识字 OCR (selandia-capture)",
                    "Offline Screen OCR (selandia-capture)",
                ));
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
        .min_content_height(120)
        .hexpand(true)
        .build();
    ocr_scroll.add_css_class("nyx-code-scroll");
    let ocr_view = gtk4::TextView::builder()
        .editable(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .build();
    ocr_view.add_css_class("nyx-code-editor");
    ocr_scroll.set_child(Some(&ocr_view));

    ocr_pane.append(&ocr_hdr);
    ocr_pane.append(&ocr_scroll);

    // Right pane: 24-Color Swatch Ring Buffer
    let swatch_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    swatch_pane.add_css_class("nyx-subcard");
    let swatch_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let swatch_title = gtk4::Label::new(Some(tr(
        loc,
        "屏幕取色与 24 色历史记录",
        "Screen Color Picker & 24-Swatch History",
    )));
    swatch_title.add_css_class("nyx-nav-title");
    swatch_title.set_halign(gtk4::Align::Start);
    swatch_title.set_hexpand(true);

    let pick_color_btn = gtk4::Button::with_label(tr(loc, "屏幕吸管取色", "Pick Color"));
    pick_color_btn.add_css_class("nyx-action-primary");
    if runtime.read_only_mode {
        pick_color_btn.set_sensitive(false);
        pick_color_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&pick_color_btn);
    swatch_hdr.append(&swatch_title);
    swatch_hdr.append(&pick_color_btn);

    let swatch_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(3)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "点击任意历史色块即可复制 HEX 颜色代码至剪贴板。",
        "Click any swatch chip to copy its HEX color code to the clipboard.",
    )));
    status_lbl.add_css_class("nyx-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_hexpand(true);
    status_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
    status_lbl.set_max_width_chars(76);

    populate_swatch_flow(&swatch_flow, &initial.color_swatches, &status_lbl, loc);

    swatch_pane.append(&swatch_hdr);
    swatch_pane.append(&swatch_flow);

    ocr_swatch_grid.attach(&ocr_pane, 0, 0, 1, 1);
    ocr_swatch_grid.attach(&swatch_pane, 1, 0, 1, 1);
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
                            populate_swatch_flow(&flow_done, &list, &st_done, loc);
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

fn populate_swatch_flow(
    flow: &gtk4::FlowBox,
    swatches: &[PickedColorSwatch],
    status_lbl: &gtk4::Label,
    locale: UiLocale,
) {
    while let Some(c) = flow.first_child() {
        flow.remove(&c);
    }

    if swatches.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "尚无取色记录",
            "No colors picked yet",
        )));
        empty.add_css_class("nyx-caption");
        flow.insert(&empty, -1);
        return;
    }

    for swatch in swatches.iter().take(24) {
        let hex = swatch.info.hex.clone();
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-swatch-chip");
        set_pointer(&btn);

        let chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let preview = gtk4::DrawingArea::builder()
            .content_width(16)
            .content_height(16)
            .valign(gtk4::Align::Center)
            .build();
        let parsed = gdk4::RGBA::parse(&hex).ok();
        preview.set_draw_func(move |_, cr, w, h| {
            if let Some(rgba) = parsed {
                cr.set_source_rgba(
                    f64::from(rgba.red()),
                    f64::from(rgba.green()),
                    f64::from(rgba.blue()),
                    f64::from(rgba.alpha()),
                );
            } else {
                cr.set_source_rgb(0.4, 0.4, 0.4);
            }
            cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
            let _ = cr.fill();
        });
        let hex_lbl = gtk4::Label::new(Some(&hex));
        hex_lbl.add_css_class("nyx-tabular");
        chip_box.append(&preview);
        chip_box.append(&hex_lbl);
        btn.set_child(Some(&chip_box));

        let hex_c = hex.clone();
        let st_c = status_lbl.clone();
        btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&hex_c);
            }
            let msg = match locale {
                UiLocale::ZhCn => format!("已复制颜色代码 {hex_c}"),
                UiLocale::EnUs => format!("Copied color {hex_c}"),
            };
            st_c.set_text(&msg);
            st_c.set_tooltip_text(Some(&msg));
        });
        flow.insert(&btn, -1);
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
                "selandia-capture OCR 就绪",
                "selandia-capture OCR Ready",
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
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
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
                    selandia_design::validate_single_language_copy(d_loc, txt),
                    Ok(())
                );
            }
            for n in [0, 5, 24] {
                let stxt = format_swatch_count_badge(n, loc);
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, &stxt),
                    Ok(())
                );
            }
            let cancelled = format_pick_color_error(&PickColorErr::Cancelled, loc);
            assert_eq!(
                selandia_design::validate_single_language_copy(d_loc, &cancelled),
                Ok(())
            );
        }
    }
}
