//! Widget construction and initial async probe for Card `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: The Typography (`UI` + `Monospace`) and Icons & Cursor `.nd-list`
//!   groups, snapshot applier, initial `probe_desktop_appearance_snapshot`, and delegation to
//!   [`super::fonts_actions::wire_fonts_card_actions`].
//! - **Explicitly does NOT own**: Interactive signal/apply callbacks (`fonts_actions.rs`) or the
//!   9-app cross-ecosystem theme sync matrix (`ecosystem_card.rs`).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopAppearanceSnapshot, probe_desktop_appearance_snapshot, visible_icon_themes,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_group_label, build_list, build_section_card,
    configure_ellipsize, make_pill_button, safe_icon, set_badge_state, set_pill_active,
    set_pointer,
};
use crate::runtime::StudioRuntime;

use super::fonts_actions::wire_fonts_card_actions;
use super::helpers::{
    CURSOR_SIZE_PRESETS, FontsCardRefs, apply_pango_font_preview, make_searchable_dropdown,
    populate_dropdown_with_selection,
};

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

    // ========================================================================
    // Group 1: UI Sans-Serif Font & Monospace Terminal Font (hairline `.nd-list`)
    // ========================================================================
    body.append(&build_group_label(tr(loc, "字体排版", "Typography")));
    let fonts_list = build_list();

    let ui_font_row = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    ui_font_row.add_css_class("nd-row");

    let ui_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ui_title = gtk4::Label::new(Some(tr(loc, "系统界面字体", "UI Interface Font")));
    ui_title.add_css_class("nd-row-title");
    ui_title.set_halign(gtk4::Align::Start);
    ui_title.set_hexpand(true);
    let ui_active_badge = gtk4::Label::new(Some("…"));
    ui_active_badge.add_css_class("nd-badge");
    ui_active_badge.add_css_class("nd-user-content");
    ui_hdr.append(&ui_title);
    ui_hdr.append(&ui_active_badge);
    ui_font_row.append(&ui_hdr);

    let ui_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    ui_row.set_hexpand(true);
    let ui_dd = make_searchable_dropdown();
    let ui_size_adj = gtk4::Adjustment::new(10.0, 6.0, 48.0, 1.0, 2.0, 0.0);
    let ui_size_spin = gtk4::SpinButton::new(Some(&ui_size_adj), 1.0, 0);
    ui_size_spin.set_width_chars(3);
    ui_size_spin.set_tooltip_text(Some(tr(
        loc,
        "设置 GTK3/GTK4 界面基准字号 (6–48pt)",
        "Set GTK3/GTK4 UI font size (6–48 pt)",
    )));
    set_pointer(&ui_size_spin);

    let apply_ui_btn = gtk4::Button::with_label(tr(loc, "应用界面字体", "Apply UI Font"));
    apply_ui_btn.add_css_class("nd-action-primary");
    apply_ui_btn.set_sensitive(false);
    set_pointer(&apply_ui_btn);
    if runtime.read_only_mode {
        apply_ui_btn.set_tooltip_text(Some(ro_tip));
    }

    ui_row.append(&ui_dd);
    ui_row.append(&ui_size_spin);
    ui_row.append(&apply_ui_btn);
    ui_font_row.append(&ui_row);

    let ui_specimen = gtk4::Label::new(Some(tr(
        loc,
        "天地玄黄 · 桌面界面字体示例 · 0123456789",
        "The quick brown fox jumps over the lazy dog · 0123456789",
    )));
    ui_specimen.add_css_class("nd-caption");
    ui_specimen.set_halign(gtk4::Align::Start);
    ui_specimen.set_xalign(0.0);
    ui_specimen.set_wrap(true);
    ui_font_row.append(&ui_specimen);
    fonts_list.append(&ui_font_row);

    let mono_font_row = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    mono_font_row.add_css_class("nd-row");

    let mono_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let mono_title = gtk4::Label::new(Some(tr(loc, "等宽与终端字体", "Monospace & Terminal Font")));
    mono_title.add_css_class("nd-row-title");
    mono_title.set_halign(gtk4::Align::Start);
    mono_title.set_hexpand(true);
    let mono_active_badge = gtk4::Label::new(Some("…"));
    mono_active_badge.add_css_class("nd-badge");
    mono_active_badge.add_css_class("nd-user-content");
    mono_hdr.append(&mono_title);
    mono_hdr.append(&mono_active_badge);
    mono_font_row.append(&mono_hdr);

    let mono_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    mono_row.set_hexpand(true);
    let mono_dd = make_searchable_dropdown();
    let mono_size_adj = gtk4::Adjustment::new(12.0, 6.0, 48.0, 1.0, 2.0, 0.0);
    let mono_size_spin = gtk4::SpinButton::new(Some(&mono_size_adj), 1.0, 0);
    mono_size_spin.set_width_chars(3);
    mono_size_spin.set_tooltip_text(Some(tr(
        loc,
        "设置桌面等宽字体字号 (6–48pt)",
        "Set system monospace font size (6–48 pt)",
    )));
    set_pointer(&mono_size_spin);

    let apply_mono_btn = gtk4::Button::with_label(tr(loc, "应用等宽字体", "Apply Monospace Font"));
    apply_mono_btn.add_css_class("nd-pill-btn");
    apply_mono_btn.set_sensitive(false);
    set_pointer(&apply_mono_btn);
    if runtime.read_only_mode {
        apply_mono_btn.set_tooltip_text(Some(ro_tip));
    }

    mono_row.append(&mono_dd);
    mono_row.append(&mono_size_spin);
    mono_row.append(&apply_mono_btn);
    mono_font_row.append(&mono_row);

    let mono_specimen = gtk4::Label::new(Some("0123456789 · -> != >= <= { } [ ]"));
    mono_specimen.add_css_class("nd-metric-sm");
    mono_specimen.set_halign(gtk4::Align::Start);
    mono_font_row.append(&mono_specimen);
    fonts_list.append(&mono_font_row);

    body.append(&fonts_list);

    // ========================================================================
    // Group 2: XDG Icon Theme & XCursor Theme/Size (hairline `.nd-list`)
    // ========================================================================
    body.append(&build_group_label(tr(loc, "图标与指针", "Icons & Cursor")));
    let assets_list = build_list();

    let icon_row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    icon_row_box.add_css_class("nd-row");

    let icon_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_title = gtk4::Label::new(Some(tr(loc, "XDG 图标主题", "XDG Icon Theme")));
    icon_title.add_css_class("nd-row-title");
    icon_title.set_halign(gtk4::Align::Start);
    icon_title.set_hexpand(true);
    let icon_active_badge = gtk4::Label::new(Some("…"));
    icon_active_badge.add_css_class("nd-badge");
    icon_active_badge.add_css_class("nd-user-content");
    icon_hdr.append(&icon_title);
    icon_hdr.append(&icon_active_badge);
    icon_row_box.append(&icon_hdr);

    let icon_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    icon_row.set_hexpand(true);
    let icon_dd = make_searchable_dropdown();
    let apply_icon_btn = gtk4::Button::with_label(tr(loc, "应用图标主题", "Apply Icon Theme"));
    apply_icon_btn.add_css_class("nd-action-primary");
    apply_icon_btn.set_sensitive(false);
    set_pointer(&apply_icon_btn);
    if runtime.read_only_mode {
        apply_icon_btn.set_tooltip_text(Some(ro_tip));
    }
    icon_row.append(&icon_dd);
    icon_row.append(&apply_icon_btn);
    icon_row_box.append(&icon_row);

    let icon_preview_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    for icon_name in [
        "folder-symbolic",
        "user-home-symbolic",
        "utilities-terminal-symbolic",
        "preferences-system-symbolic",
    ] {
        let img = safe_icon(Some(icon_name), "emblem-system-symbolic");
        img.set_pixel_size(16);
        icon_preview_row.append(&img);
    }
    let icon_meta_lbl = gtk4::Label::new(Some("…"));
    icon_meta_lbl.add_css_class("nd-caption");
    icon_meta_lbl.add_css_class("nd-user-content");
    icon_meta_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&icon_meta_lbl, 64);
    icon_preview_row.append(&icon_meta_lbl);
    icon_row_box.append(&icon_preview_row);
    assets_list.append(&icon_row_box);

    let cursor_row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    cursor_row_box.add_css_class("nd-row");

    let cursor_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cursor_title = gtk4::Label::new(Some(tr(loc, "鼠标指针主题与大小", "Cursor Theme & Size")));
    cursor_title.add_css_class("nd-row-title");
    cursor_title.set_halign(gtk4::Align::Start);
    cursor_title.set_hexpand(true);
    let cursor_active_badge = gtk4::Label::new(Some("…"));
    cursor_active_badge.add_css_class("nd-badge");
    cursor_active_badge.add_css_class("nd-user-content");
    cursor_hdr.append(&cursor_title);
    cursor_hdr.append(&cursor_active_badge);
    cursor_row_box.append(&cursor_hdr);

    let cursor_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    cursor_row.set_hexpand(true);
    let cursor_dd = make_searchable_dropdown();
    let apply_cursor_btn = gtk4::Button::with_label(tr(loc, "应用指针主题", "Apply Cursor Theme"));
    apply_cursor_btn.add_css_class("nd-action-primary");
    apply_cursor_btn.set_sensitive(false);
    set_pointer(&apply_cursor_btn);
    if runtime.read_only_mode {
        apply_cursor_btn.set_tooltip_text(Some(ro_tip));
    }
    cursor_row.append(&cursor_dd);
    cursor_row.append(&apply_cursor_btn);
    cursor_row_box.append(&cursor_row);

    let cursor_size_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cursor_size_lbl = gtk4::Label::new(Some(tr(loc, "指针尺寸：", "Cursor Size:")));
    cursor_size_lbl.add_css_class("nd-caption");
    cursor_size_row.append(&cursor_size_lbl);

    let size_pills: Rc<RefCell<Vec<(u32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for sz in CURSOR_SIZE_PRESETS {
        let btn = make_pill_button(&format!("{sz}px"), sz == 24);
        cursor_size_row.append(&btn);
        size_pills.borrow_mut().push((sz, btn));
    }
    let cursor_size_adj = gtk4::Adjustment::new(24.0, 16.0, 96.0, 2.0, 4.0, 0.0);
    let cursor_size_spin = gtk4::SpinButton::new(Some(&cursor_size_adj), 1.0, 0);
    cursor_size_spin.set_width_chars(3);
    cursor_size_spin.set_tooltip_text(Some(tr(
        loc,
        "设置指针像素大小 (16–96px)，同步写入 Niri input.kdl",
        "Set cursor pixel size (16–96 px) synced to Niri input.kdl",
    )));
    set_pointer(&cursor_size_spin);
    cursor_size_row.append(&cursor_size_spin);
    cursor_row_box.append(&cursor_size_row);
    assets_list.append(&cursor_row_box);

    body.append(&assets_list);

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

    // State caches populated by async probe
    let ui_font_list: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let mono_font_list: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let icon_id_list: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let icon_meta_map: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let cursor_id_list: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let updating_ui = Rc::new(Cell::new(false));

    let apply_snapshot: Rc<dyn Fn(&DesktopAppearanceSnapshot)> = {
        let nerd_b = nerd_badge;
        let ui_dd_w = ui_dd.clone();
        let ui_spin_w = ui_size_spin.clone();
        let ui_btn_w = apply_ui_btn.clone();
        let ui_badge_w = ui_active_badge.clone();
        let ui_spec_w = ui_specimen.clone();
        let mono_dd_w = mono_dd.clone();
        let mono_spin_w = mono_size_spin.clone();
        let mono_btn_w = apply_mono_btn.clone();
        let mono_badge_w = mono_active_badge.clone();
        let mono_spec_w = mono_specimen.clone();
        let icon_dd_w = icon_dd.clone();
        let icon_btn_w = apply_icon_btn.clone();
        let icon_badge_w = icon_active_badge.clone();
        let icon_meta_w = icon_meta_lbl.clone();
        let cursor_dd_w = cursor_dd.clone();
        let cursor_spin_w = cursor_size_spin.clone();
        let cursor_btn_w = apply_cursor_btn.clone();
        let cursor_badge_w = cursor_active_badge.clone();
        let pills_ref = Rc::clone(&size_pills);
        let ui_vec_ref = Rc::clone(&ui_font_list);
        let mono_vec_ref = Rc::clone(&mono_font_list);
        let icon_vec_ref = Rc::clone(&icon_id_list);
        let icon_meta_ref = Rc::clone(&icon_meta_map);
        let cursor_vec_ref = Rc::clone(&cursor_id_list);
        let guard_ref = Rc::clone(&updating_ui);
        let st_lbl = status_lbl.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |snap: &DesktopAppearanceSnapshot| {
            guard_ref.set(true);

            if !snap.fonts.fontconfig_available {
                set_badge_state(
                    &nerd_b,
                    BadgeKind::Warn,
                    tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable"),
                );
                nerd_b.set_tooltip_text(Some(tr(
                    loc,
                    "未检测到 fc-list 命令，已保留现有配置文件字体设置。",
                    "fc-list is not installed; existing config font values are preserved.",
                )));
            } else if snap.fonts.has_nerd_font {
                let count = snap.fonts.nerd_fonts.len();
                let txt = match loc {
                    UiLocale::ZhCn => format!("Nerd Font 已就绪 ({count})"),
                    UiLocale::EnUs => format!("Nerd Font Ready ({count})"),
                };
                set_badge_state(&nerd_b, BadgeKind::Ok, &txt);
            } else {
                set_badge_state(
                    &nerd_b,
                    BadgeKind::Neutral,
                    tr(loc, "未检测到 Nerd Font", "No Nerd Font"),
                );
            }

            let ui_items = populate_dropdown_with_selection(
                &ui_dd_w,
                &snap.fonts.ui_fonts,
                &snap.effective_ui_font_family,
                tr(loc, "未检测到可用字体", "No fonts detected"),
            );
            *ui_vec_ref.borrow_mut() = ui_items.clone();
            ui_spin_w.set_value(f64::from(snap.effective_ui_font_size_pt));
            let ui_badge_txt = if snap.effective_ui_font_family.is_empty() {
                tr(loc, "未设置", "Unset").to_string()
            } else {
                format!(
                    "{} {}",
                    snap.effective_ui_font_family, snap.effective_ui_font_size_pt
                )
            };
            ui_badge_w.set_text(&ui_badge_txt);
            apply_pango_font_preview(
                &ui_spec_w,
                &snap.effective_ui_font_family,
                snap.effective_ui_font_size_pt,
            );
            ui_btn_w.set_sensitive(!ro && !ui_items.is_empty());

            let mono_items = populate_dropdown_with_selection(
                &mono_dd_w,
                &snap.fonts.mono_fonts,
                &snap.effective_mono_font_family,
                tr(loc, "未检测到等宽字体", "No monospace fonts"),
            );
            *mono_vec_ref.borrow_mut() = mono_items.clone();
            mono_spin_w.set_value(f64::from(snap.effective_mono_font_size_pt));
            let mono_badge_txt = if snap.effective_mono_font_family.is_empty() {
                tr(loc, "未设置", "Unset").to_string()
            } else {
                format!(
                    "{} {}",
                    snap.effective_mono_font_family, snap.effective_mono_font_size_pt
                )
            };
            mono_badge_w.set_text(&mono_badge_txt);
            apply_pango_font_preview(
                &mono_spec_w,
                &snap.effective_mono_font_family,
                snap.effective_mono_font_size_pt,
            );
            mono_btn_w.set_sensitive(!ro && !mono_items.is_empty());

            let active_icon = (!snap.effective_icon_theme.is_empty())
                .then_some(snap.effective_icon_theme.as_str());
            let visible_icons = visible_icon_themes(&snap.icon_themes, active_icon);
            let icon_ids: Vec<String> = visible_icons.iter().map(|t| t.id.clone()).collect();
            let icon_metas: Vec<(String, String)> = visible_icons
                .iter()
                .map(|t| {
                    let desc = match t.comment.as_deref() {
                        Some(c) if !c.trim().is_empty() => {
                            format!("{c} ({})", t.path.display())
                        }
                        _ => t.path.display().to_string(),
                    };
                    (t.id.clone(), desc)
                })
                .collect();
            *icon_meta_ref.borrow_mut() = icon_metas.clone();

            let populated_icons = populate_dropdown_with_selection(
                &icon_dd_w,
                &icon_ids,
                &snap.effective_icon_theme,
                tr(loc, "未检测到图标主题", "No icon themes"),
            );
            *icon_vec_ref.borrow_mut() = populated_icons.clone();
            icon_badge_w.set_text(if snap.effective_icon_theme.is_empty() {
                tr(loc, "未设置", "Unset")
            } else {
                snap.effective_icon_theme.as_str()
            });
            let sel_icon_meta = icon_metas
                .iter()
                .find(|(id, _)| id == &snap.effective_icon_theme)
                .map(|(_, d)| d.as_str())
                .unwrap_or("XDG");
            icon_meta_w.set_text(sel_icon_meta);
            icon_btn_w.set_sensitive(!ro && !populated_icons.is_empty());

            let cursor_ids: Vec<String> =
                snap.cursor_themes.iter().map(|t| t.id.clone()).collect();
            let populated_cursors = populate_dropdown_with_selection(
                &cursor_dd_w,
                &cursor_ids,
                &snap.effective_cursor_theme,
                tr(loc, "未检测到指针主题", "No cursor themes"),
            );
            *cursor_vec_ref.borrow_mut() = populated_cursors.clone();
            cursor_spin_w.set_value(f64::from(snap.effective_cursor_size));
            for (sz, btn) in pills_ref.borrow().iter() {
                set_pill_active(btn, *sz == snap.effective_cursor_size);
            }
            let cursor_badge_txt = if snap.effective_cursor_theme.is_empty() {
                format!("{}px", snap.effective_cursor_size)
            } else {
                format!(
                    "{} · {}px",
                    snap.effective_cursor_theme, snap.effective_cursor_size
                )
            };
            cursor_badge_w.set_text(&cursor_badge_txt);
            cursor_btn_w.set_sensitive(!ro && !populated_cursors.is_empty());

            let summary = match loc {
                UiLocale::ZhCn => format!(
                    "已发现 {} 款界面字体、{} 款等宽字体、{} 套图标主题与 {} 套指针主题。",
                    snap.fonts.ui_fonts.len(),
                    snap.fonts.mono_fonts.len(),
                    visible_icons.len(),
                    snap.cursor_themes.len()
                ),
                UiLocale::EnUs => format!(
                    "Discovered {} UI fonts, {} monospace fonts, {} icon themes, and {} cursor themes.",
                    snap.fonts.ui_fonts.len(),
                    snap.fonts.mono_fonts.len(),
                    visible_icons.len(),
                    snap.cursor_themes.len()
                ),
            };
            st_lbl.set_text(&summary);
            guard_ref.set(false);
        })
    };

    let trigger_probe: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let applier = Rc::clone(&apply_snapshot);
        Rc::new(move || {
            let niri_dir = rt
                .niri_root_config
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let applier_done = Rc::clone(&applier);
            coord_c.spawn_scoped(
                &rt,
                async move { probe_desktop_appearance_snapshot(&niri_dir).await },
                move |snap| {
                    applier_done(&snap);
                },
            );
        })
    };
    trigger_probe();

    wire_fonts_card_actions(
        runtime,
        coord,
        loc,
        trigger_probe,
        FontsCardRefs {
            refresh_btn,
            status_lbl,
            ui_dd,
            ui_size_spin,
            ui_specimen,
            ui_active_badge,
            apply_ui_btn,
            mono_dd,
            mono_size_spin,
            mono_specimen,
            mono_active_badge,
            apply_mono_btn,
            icon_dd,
            icon_meta_lbl,
            icon_active_badge,
            apply_icon_btn,
            cursor_dd,
            cursor_size_spin,
            cursor_active_badge,
            apply_cursor_btn,
            size_pills,
            ui_font_list,
            mono_font_list,
            icon_id_list,
            icon_meta_map,
            cursor_id_list,
            updating_ui,
        },
    );

    card
}
