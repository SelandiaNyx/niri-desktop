//! Domain 1 — Appearance & Themes (`StudioTab::Appearance`):
//! - 3 Structural Archetype Cards with custom Cairo diagrams (`ArchitecturalCrisp` / `SoftTactile` / `TechnicalChamfer`)
//! - All 18 WCAG AAA Presets (`selandia_design::all_presets()`) × `Dark`/`Light` × `EyeCareMode`
//! - 4-Way `DockEdge` (`Left` / `Right` / `Top` / `Bottom`) sending full `DaemonRequest::ReloadTheme` + `SetDockEdge`
//! - Live UI Language Switcher (`简体中文` / `English`) immediately re-rendering Studio & sending `SetLocale` + `ReloadTheme`
//! - Surface Opacity (`65%..100%`) & Font Scale (`85%..135%`) sliders + Reduced Motion toggle
//! - System Identity, Hostname, NTP Sync & Dual Timezone (`appearance-timezone`)
//! - User Account, Login Shell (`chsh`) & `greetd` Greeter Wallpaper Sync (`appearance-user-account`)
//! - 9-App Cross-Ecosystem Theme Sync (`Niri`, `GTK3/GTK4`, `Qt6/KDE`, `Alacritty`, `Fcitx5`, `btop`, `cava`, `mpv`, `Fish`)

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{
    ColorMode, CornerProfile, EyeCareMode, Rgb, all_presets, tr,
};
#[cfg(test)]
use selandia_design::{UiLocale as DesignLocale, validate_single_language_copy};
use selandia_ipc::{DockEdge, UiLocale};
use selandia_sys::{
    LanguageConfigFile, SystemOpsError, UserAccountInfo, WallpaperItem, WallpaperStateFile,
    probe_system_identity, probe_user_account_info, read_system_timezone, set_ntp_sync,
    set_system_hostname, set_user_login_shell_via_polkit, sync_wallpaper_to_greeter_via_polkit,
    validate_rfc1123_hostname,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, configure_ellipsize,
    confirm_destructive, create_domain_scroller, make_pill_button, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::runtime::{EcoSyncState, StudioInitialData, StudioRuntime};
use crate::style::archetype_labels;

pub fn build_appearance_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let init_cfg = runtime.theme_state.borrow().clone();
    let loc = init_cfg.locale;

    let init_contrast = init_cfg
        .resolved
        .roles
        .ink
        .contrast_ratio(init_cfg.resolved.roles.surface_card);
    let init_hero_badge = format!("{} · WCAG AAA {:.1}:1", init_cfg.resolved.label(loc), init_contrast);

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "桌面个性化", "PERSONALIZATION"),
        tr(loc, "外观与主题", "Appearance & Themes"),
        tr(
            loc,
            "定制桌面几何圆角、高对比度主题配色、侧栏停靠方向、界面语言与跨生态应用同步。",
            "Customize structural geometry, WCAG AAA color themes, dock orientation, UI language, and cross-app theme sync.",
        ),
        &init_hero_badge,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: 3 Structural Archetype Cards (`ArchitecturalCrisp`, `SoftTactile`, `TechnicalChamfer`)
    // ========================================================================
    let (arch_card, arch_actions, arch_body) = build_section_card(
        tr(loc, "桌面几何风格", "Structural Geometry"),
        Some(tr(
            loc,
            "选择侧栏形态、窗口圆角曲率与卡片布局密度，全局界面立即生效。",
            "Select rail geometry, window corner curvature, and card spacing across the desktop.",
        )),
    );
    coord.register_card("appearance-archetypes", &scroller, &arch_card);

    let arch_readout = gtk4::Label::new(Some(&format_geometry_badge(&init_cfg.resolved, loc)));
    arch_readout.add_css_class("nyx-badge");
    arch_readout.add_css_class("nyx-tabular");
    arch_actions.append(&arch_readout);

    let arch_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    type ArchButtonItem = (CornerProfile, gtk4::Button, gtk4::DrawingArea);
    let arch_buttons: Rc<RefCell<Vec<ArchButtonItem>>> = Rc::new(RefCell::new(Vec::new()));

    for (idx, profile) in CornerProfile::ALL.into_iter().enumerate() {
        let (title_txt, desc_txt, badge_txt) = archetype_labels(profile, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-archetype-card");
        if init_cfg.resolved.corner_profile == profile {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        inner.set_hexpand(true);

        let diagram = gtk4::DrawingArea::builder()
            .content_width(200)
            .content_height(82)
            .hexpand(true)
            .build();
        let rt_for_draw = runtime.clone();
        diagram.set_draw_func(move |_area, cr, width, height| {
            let cfg = rt_for_draw.theme_state.borrow();
            draw_archetype_diagram(
                cr,
                f64::from(width),
                f64::from(height),
                profile,
                &cfg.resolved.roles.accent,
                &cfg.resolved.roles.secondary,
                cfg.mode.is_dark(),
            );
        });

        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let lbl_title = gtk4::Label::new(Some(title_txt));
        lbl_title.set_halign(gtk4::Align::Start);
        lbl_title.set_hexpand(true);
        lbl_title.add_css_class("nyx-nav-title");
        configure_ellipsize(&lbl_title, 24);

        let badge = gtk4::Label::new(Some(badge_txt));
        badge.add_css_class("nyx-badge");
        title_row.append(&lbl_title);
        title_row.append(&badge);

        let lbl_desc = gtk4::Label::new(Some(desc_txt));
        lbl_desc.add_css_class("nyx-caption");
        lbl_desc.set_halign(gtk4::Align::Start);
        lbl_desc.set_xalign(0.0);
        lbl_desc.set_wrap(true);

        inner.append(&diagram);
        inner.append(&title_row);
        inner.append(&lbl_desc);
        btn.set_child(Some(&inner));

        arch_grid.attach(&btn, idx as i32, 0, 1, 1);
        arch_buttons.borrow_mut().push((profile, btn, diagram));
    }

    arch_body.append(&arch_grid);
    page.append(&arch_card);

    // ========================================================================
    // Card 2: Language, Polarity, Eye-Care, 4-Way DockEdge, Opacity & Font Scale + All 18 Presets
    // ========================================================================
    let (preset_card, preset_actions, preset_body) = build_section_card(
        tr(loc, "配色方案、侧栏位置与界面语言", "Color Presets, Dock Edge & Language"),
        Some(tr(
            loc,
            "提供 18 款高对比度预设主题，支持四向边缘停靠、表面透明度与全局字号调节。",
            "Choose from 18 WCAG AAA theme presets with 4-way rail docking, surface opacity, and typography scaling.",
        )),
    );
    coord.register_card("appearance-presets", &scroller, &preset_card);

    let wcag_badge = gtk4::Label::new(Some(&format!("WCAG AAA {:.1}:1", init_contrast)));
    wcag_badge.add_css_class("nyx-badge");
    wcag_badge.add_css_class("nyx-badge-ok");
    preset_actions.append(&wcag_badge);

    // Row A: UI Language + Dark/Light Polarity + Eye-Care (wrapping FlowBox avoids horizontal overflow)
    let row_lang_mode = gtk4::FlowBox::builder()
        .min_children_per_line(1)
        .max_children_per_line(3)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(12)
        .row_spacing(8)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let lang_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let lang_lbl = gtk4::Label::new(Some(tr(loc, "界面语言", "Language")));
    lang_lbl.add_css_class("nyx-caption");
    let btn_lang_zh = make_pill_button(
        tr(loc, "简体中文", "Simplified Chinese"),
        loc == UiLocale::ZhCn,
    );
    let btn_lang_en = make_pill_button(tr(loc, "英文", "English"), loc == UiLocale::EnUs);
    lang_box.append(&lang_lbl);
    lang_box.append(&btn_lang_zh);
    lang_box.append(&btn_lang_en);

    let mode_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let mode_lbl = gtk4::Label::new(Some(tr(loc, "明暗模式", "Mode")));
    mode_lbl.add_css_class("nyx-caption");
    let btn_dark = make_pill_button(ColorMode::Dark.label(loc), init_cfg.mode == ColorMode::Dark);
    let btn_light =
        make_pill_button(ColorMode::Light.label(loc), init_cfg.mode == ColorMode::Light);
    mode_box.append(&mode_lbl);
    mode_box.append(&btn_dark);
    mode_box.append(&btn_light);

    let eye_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let eye_lbl = gtk4::Label::new(Some(tr(loc, "护眼色调", "Eye Care")));
    eye_lbl.add_css_class("nyx-caption");
    let btn_eye_std = make_pill_button(
        EyeCareMode::Standard.label(loc),
        init_cfg.eye_care == EyeCareMode::Standard,
    );
    let btn_eye_com = make_pill_button(
        EyeCareMode::Comfort.label(loc),
        init_cfg.eye_care == EyeCareMode::Comfort,
    );
    let btn_eye_warm = make_pill_button(
        EyeCareMode::NightWarm.label(loc),
        init_cfg.eye_care == EyeCareMode::NightWarm,
    );
    eye_box.append(&eye_lbl);
    eye_box.append(&btn_eye_std);
    eye_box.append(&btn_eye_com);
    eye_box.append(&btn_eye_warm);

    for item in [&lang_box, &mode_box, &eye_box] {
        row_lang_mode.insert(item, -1);
    }
    let mut flow_idx = 0;
    while let Some(child) = row_lang_mode.child_at_index(flow_idx) {
        child.set_focusable(false);
        flow_idx += 1;
    }
    preset_body.append(&row_lang_mode);

    // Row B: 4-Way Nyx Rail DockEdge (`Left` / `Right` / `Top` / `Bottom`) + Reduced Motion Switch
    let row_edge_motion = gtk4::FlowBox::builder()
        .min_children_per_line(1)
        .max_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(12)
        .row_spacing(8)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let edge_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let edge_lbl = gtk4::Label::new(Some(tr(loc, "侧栏停靠方向", "Dock Position")));
    edge_lbl.add_css_class("nyx-caption");
    edge_box.append(&edge_lbl);

    let edge_buttons: Rc<RefCell<Vec<(DockEdge, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for edge in DockEdge::ALL {
        let btn = make_pill_button(edge.label(loc), init_cfg.rail_edge == edge);
        edge_box.append(&btn);
        edge_buttons.borrow_mut().push((edge, btn));
    }

    let motion_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let motion_lbl = gtk4::Label::new(Some(tr(loc, "减弱动态效果", "Reduced Motion")));
    motion_lbl.add_css_class("nyx-caption");
    let motion_switch = gtk4::Switch::builder()
        .active(init_cfg.reduced_motion)
        .valign(gtk4::Align::Center)
        .build();
    motion_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        motion_lbl.upcast_ref(),
    ])]);
    motion_switch.set_tooltip_text(Some(tr(
        loc,
        "关闭界面平滑过渡动画并缩短提示展示延迟",
        "Disable smooth CSS/revealer transitions across Studio and Shell",
    )));
    set_pointer(&motion_switch);
    motion_box.append(&motion_lbl);
    motion_box.append(&motion_switch);

    row_edge_motion.insert(&edge_box, -1);
    row_edge_motion.insert(&motion_box, -1);
    let mut edge_flow_idx = 0;
    while let Some(child) = row_edge_motion.child_at_index(edge_flow_idx) {
        child.set_focusable(false);
        edge_flow_idx += 1;
    }
    preset_body.append(&row_edge_motion);

    // Row C: Surface Opacity (`65%..100%`) & Font Scale (`85%..135%`) Sliders
    let sliders_grid = gtk4::Grid::builder()
        .column_spacing(16)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let init_op_pct = (init_cfg.opacity_override.unwrap_or(0.95) * 100.0).round();
    let op_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let op_lbl = gtk4::Label::new(Some(tr(loc, "面板不透明度：", "Surface Opacity:")));
    op_lbl.add_css_class("nyx-caption");
    let op_adj = gtk4::Adjustment::new(f64::from(init_op_pct), 65.0, 100.0, 1.0, 5.0, 0.0);
    let op_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&op_adj));
    op_scale.add_css_class("nyx-tactile-slider");
    op_scale.set_draw_value(false);
    op_scale.set_hexpand(true);
    op_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "面板不透明度",
        "Surface Opacity",
    ))]);
    op_scale.set_tooltip_text(Some(tr(
        loc,
        "调节 Studio、侧栏与悬浮面板背景不透明度 (65%–100%)",
        "Adjust Studio, Rail, and Deck surface opacity (65%–100%)",
    )));
    set_pointer(&op_scale);
    let op_val_lbl = gtk4::Label::new(Some(&format!("{init_op_pct:.0}%")));
    op_val_lbl.add_css_class("nyx-metric-sm");
    op_val_lbl.set_width_chars(5);
    op_box.append(&op_lbl);
    op_box.append(&op_scale);
    op_box.append(&op_val_lbl);

    let init_fs_pct = (init_cfg.font_scale * 100.0).round();
    let fs_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let fs_lbl = gtk4::Label::new(Some(tr(loc, "界面字号缩放：", "Font Scale:")));
    fs_lbl.add_css_class("nyx-caption");
    let fs_adj = gtk4::Adjustment::new(f64::from(init_fs_pct), 85.0, 135.0, 5.0, 10.0, 0.0);
    let fs_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&fs_adj));
    fs_scale.add_css_class("nyx-tactile-slider");
    fs_scale.set_draw_value(false);
    fs_scale.set_hexpand(true);
    fs_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "界面字号缩放",
        "Font Scale",
    ))]);
    fs_scale.set_tooltip_text(Some(tr(
        loc,
        "按比例缩放界面基准字体大小 (85%–135%)",
        "Scale base UI typography proportionally (85%–135%)",
    )));
    set_pointer(&fs_scale);
    let fs_val_lbl = gtk4::Label::new(Some(&format!("{init_fs_pct:.0}%")));
    fs_val_lbl.add_css_class("nyx-metric-sm");
    fs_val_lbl.set_width_chars(5);
    fs_box.append(&fs_lbl);
    fs_box.append(&fs_scale);
    fs_box.append(&fs_val_lbl);

    sliders_grid.attach(&op_box, 0, 0, 1, 1);
    sliders_grid.attach(&fs_box, 1, 0, 1, 1);
    preset_body.append(&sliders_grid);

    // Live Typography, Action & Surface Elevation Preview Strip
    let preview_outer = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    preview_outer.add_css_class("nyx-rail-footer-card");
    let prev_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(
        loc,
        "实时排版与层级预览",
        "LIVE TYPOGRAPHY & ELEVATION PREVIEW",
    )));
    prev_title.add_css_class("nyx-overline");
    prev_title.set_halign(gtk4::Align::Start);
    prev_title.set_hexpand(true);
    let prev_meta = gtk4::Label::new(Some(&match loc {
        UiLocale::ZhCn => format!(
            "字号 {:.0}% · 不透明度 {:.0}%",
            init_cfg.font_scale * 100.0,
            init_cfg
                .opacity_override
                .unwrap_or(init_cfg.resolved.elevation.studio_opacity)
                * 100.0
        ),
        UiLocale::EnUs => format!(
            "Scale {:.0}% · Opacity {:.0}%",
            init_cfg.font_scale * 100.0,
            init_cfg
                .opacity_override
                .unwrap_or(init_cfg.resolved.elevation.studio_opacity)
                * 100.0
        ),
    }));
    prev_meta.add_css_class("nyx-badge");
    prev_meta.add_css_class("nyx-tabular");
    prev_hdr_row.append(&prev_title);
    prev_hdr_row.append(&prev_meta);

    {
        let meta_weak = prev_meta.downgrade();
        coord.on_theme_changed(move |new_cfg| {
            if let Some(lbl) = meta_weak.upgrade() {
                lbl.set_text(&match new_cfg.locale {
                    UiLocale::ZhCn => format!(
                        "字号 {:.0}% · 不透明度 {:.0}%",
                        new_cfg.font_scale * 100.0,
                        new_cfg
                            .opacity_override
                            .unwrap_or(new_cfg.resolved.elevation.studio_opacity)
                            * 100.0
                    ),
                    UiLocale::EnUs => format!(
                        "Scale {:.0}% · Opacity {:.0}%",
                        new_cfg.font_scale * 100.0,
                        new_cfg
                            .opacity_override
                            .unwrap_or(new_cfg.resolved.elevation.studio_opacity)
                            * 100.0
                    ),
                });
            }
        });
    }

    let prev_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    prev_card.add_css_class("nyx-subcard");
    let prev_text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    prev_text_col.set_hexpand(true);
    let prev_headline = gtk4::Label::new(Some(tr(
        loc,
        "桌面空间设计系统与等宽数字样本",
        "Spatial Surface Design & Tabular Readout",
    )));
    prev_headline.add_css_class("nyx-section-title");
    prev_headline.set_halign(gtk4::Align::Start);
    let prev_body = gtk4::Label::new(Some(tr(
        loc,
        "正文层级在低、卡片、高浮层三阶表面保持清晰对比度。",
        "Body copy maintains crisp readability across low, card, and elevated surfaces.",
    )));
    prev_body.add_css_class("nyx-caption");
    prev_body.set_halign(gtk4::Align::Start);
    prev_body.set_wrap(true);
    prev_body.set_xalign(0.0);
    let prev_mono = gtk4::Label::new(Some("3840x2160 @ 160Hz · 01:23:45 · WCAG AAA"));
    prev_mono.add_css_class("nyx-metric-sm");
    prev_mono.set_halign(gtk4::Align::Start);
    prev_text_col.append(&prev_headline);
    prev_text_col.append(&prev_body);
    prev_text_col.append(&prev_mono);

    let prev_samples_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    prev_samples_col.set_valign(gtk4::Align::Center);
    let prev_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    prev_btn_row.set_halign(gtk4::Align::End);
    let prev_primary = gtk4::Label::new(Some(tr(loc, "主操作", "Primary")));
    prev_primary.add_css_class("nyx-action-primary");
    prev_primary.set_can_target(false);
    let prev_danger = gtk4::Label::new(Some(tr(loc, "危险操作", "Danger")));
    prev_danger.add_css_class("nyx-action-danger");
    prev_danger.set_can_target(false);
    prev_btn_row.append(&prev_primary);
    prev_btn_row.append(&prev_danger);

    let prev_badge_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    prev_badge_row.set_halign(gtk4::Align::End);
    let prev_ok = gtk4::Label::new(Some(tr(loc, "正常", "Healthy")));
    prev_ok.add_css_class("nyx-badge");
    prev_ok.add_css_class("nyx-badge-ok");
    prev_ok.set_can_target(false);
    let prev_warn = gtk4::Label::new(Some(tr(loc, "警告", "Warning")));
    prev_warn.add_css_class("nyx-badge");
    prev_warn.add_css_class("nyx-badge-warn");
    prev_warn.set_can_target(false);
    let prev_err = gtk4::Label::new(Some(tr(loc, "异常", "Error")));
    prev_err.add_css_class("nyx-badge");
    prev_err.add_css_class("nyx-badge-err");
    prev_err.set_can_target(false);
    prev_badge_row.append(&prev_ok);
    prev_badge_row.append(&prev_warn);
    prev_badge_row.append(&prev_err);

    prev_samples_col.append(&prev_btn_row);
    prev_samples_col.append(&prev_badge_row);
    prev_card.append(&prev_text_col);
    prev_card.append(&prev_samples_col);
    preview_outer.append(&prev_hdr_row);
    preview_outer.append(&prev_card);
    preset_body.append(&preview_outer);

    // 3x6 Grid of ALL 18 Curated WCAG AAA Presets
    let preset_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    type PresetButtonItem = (
        &'static str,
        gtk4::Button,
        gtk4::DrawingArea,
        Rc<RefCell<selandia_design::ResolvedTheme>>,
    );
    let preset_buttons: Rc<RefCell<Vec<PresetButtonItem>>> = Rc::new(RefCell::new(Vec::new()));

    for (idx, preset) in all_presets().iter().enumerate() {
        let p_btn = gtk4::Button::new();
        p_btn.add_css_class("nyx-preset-card");
        if preset.id == init_cfg.preset_id {
            p_btn.add_css_class("selected");
        }
        set_pointer(&p_btn);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        vbox.set_hexpand(true);

        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let p_title = gtk4::Label::new(Some(preset.label(loc)));
        p_title.add_css_class("nyx-nav-title");
        p_title.set_halign(gtk4::Align::Start);
        p_title.set_hexpand(true);
        configure_ellipsize(&p_title, 16);

        let p_tag = gtk4::Label::new(Some(preset.corner_profile.label(loc)));
        p_tag.add_css_class("nyx-badge");
        top_row.append(&p_title);
        top_row.append(&p_tag);

        let p_tagline = gtk4::Label::new(Some(preset.tagline(loc)));
        p_tagline.add_css_class("nyx-caption");
        p_tagline.set_halign(gtk4::Align::Start);
        configure_ellipsize(&p_tagline, 24);

        let swatch_bar = gtk4::DrawingArea::builder()
            .content_width(136)
            .content_height(38)
            .hexpand(true)
            .build();
        let cached_resolved = Rc::new(RefCell::new(preset.resolve(
            init_cfg.mode,
            init_cfg.eye_care,
            false,
        )));
        let cached_draw = Rc::clone(&cached_resolved);
        swatch_bar.set_draw_func(move |_area, cr, w, h| {
            let resolved = cached_draw.borrow();
            draw_palette_strip(cr, f64::from(w), f64::from(h), &resolved);
        });

        vbox.append(&top_row);
        vbox.append(&p_tagline);
        vbox.append(&swatch_bar);
        p_btn.set_child(Some(&vbox));

        preset_grid.attach(&p_btn, (idx % 3) as i32, (idx / 3) as i32, 1, 1);
        preset_buttons
            .borrow_mut()
            .push((preset.id, p_btn, swatch_bar, cached_resolved));
    }

    preset_body.append(&preset_grid);
    page.append(&preset_card);

    // ========================================================================
    // Card 3: System Timezone & Independent Status-Bar Clock Timezone
    // ========================================================================
    let tz_card = build_timezone_card(runtime, initial, &scroller, coord, loc);
    page.append(&tz_card);

    // ========================================================================
    // Card 4: User Account, Login Shell & Greeter Wallpaper
    // ========================================================================
    let account_card = build_user_account_card(runtime, initial, &scroller, coord, loc);
    page.append(&account_card);

    // ========================================================================
    // Card 4: 9-App Cross-Ecosystem Theme Synchronization
    // ========================================================================
    let (eco_card, eco_actions, eco_body) = build_section_card(
        tr(loc, "跨生态应用主题同步", "Cross-Ecosystem Theme Sync"),
        Some(tr(
            loc,
            "切换主题时自动原子更新以下 9 类桌面组件与终端应用配置，保留用户既有功能选项。",
            "Switching themes atomically updates all 9 desktop toolkits and CLI applications while preserving user options.",
        )),
    );
    coord.register_card("appearance-ecosystem", &scroller, &eco_card);

    let sync_now_btn = gtk4::Button::with_label(tr(loc, "立即重新同步", "Sync All Targets"));
    sync_now_btn.add_css_class("nyx-action-primary");
    set_pointer(&sync_now_btn);
    eco_actions.append(&sync_now_btn);

    let eco_targets = [
        "Niri",
        "GTK3/GTK4",
        "Qt6/KDE",
        "Alacritty",
        "Fcitx5",
        "btop",
        "cava",
        "mpv",
        "Fish",
    ];
    let eco_flow = gtk4::FlowBox::builder()
        .max_children_per_line(5)
        .min_children_per_line(3)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .hexpand(true)
        .build();

    let eco_chip_labels: Rc<RefCell<Vec<(&'static str, gtk4::Label)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for target_name in eco_targets {
        let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        chip.add_css_class("nyx-subcard");
        let name_lbl = gtk4::Label::new(Some(target_name));
        name_lbl.add_css_class("nyx-nav-title");
        name_lbl.set_halign(gtk4::Align::Start);
        name_lbl.set_hexpand(true);
        let status_lbl = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
        status_lbl.add_css_class("nyx-badge");
        chip.append(&name_lbl);
        chip.append(&status_lbl);
        eco_flow.insert(&chip, -1);
        eco_chip_labels
            .borrow_mut()
            .push((target_name, status_lbl));
    }

    let sync_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "全部 9 项跨应用主题配置均处于实时联动状态。",
        "All 9 ecosystem targets are linked for atomic live synchronization.",
    )));
    sync_status_lbl.add_css_class("nyx-caption");
    sync_status_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sync_status_lbl, 96);

    eco_body.append(&eco_flow);
    eco_body.append(&sync_status_lbl);
    page.append(&eco_card);

    type EcoStatusApplier = Rc<dyn Fn(Vec<(&'static str, EcoSyncState)>, UiLocale)>;
    let apply_eco_statuses: EcoStatusApplier = {
        let chips_ref = Rc::clone(&eco_chip_labels);
        Rc::new(move |statuses: Vec<(&'static str, EcoSyncState)>, cur_loc: UiLocale| {
            let chips = chips_ref.borrow();
            for (target_name, st) in statuses {
                if let Some((_, lbl)) = chips.iter().find(|(n, _)| *n == target_name) {
                    match st {
                        EcoSyncState::Synced(path) => {
                            set_badge_state(
                                lbl,
                                BadgeKind::Ok,
                                tr(cur_loc, "已同步", "Synced"),
                            );
                            lbl.set_tooltip_text(Some(&path));
                        }
                        EcoSyncState::NotInstalled(path) => {
                            set_badge_state(
                                lbl,
                                BadgeKind::Warn,
                                tr(cur_loc, "未安装", "Not installed"),
                            );
                            let tip = match cur_loc {
                                UiLocale::ZhCn => {
                                    format!("未检测到可执行文件，配置已写入：{path}")
                                }
                                UiLocale::EnUs => {
                                    format!("Application binary not found; config staged at {path}")
                                }
                            };
                            lbl.set_tooltip_text(Some(&tip));
                        }
                        EcoSyncState::Failed(err) => {
                            set_badge_state(
                                lbl,
                                BadgeKind::Err,
                                tr(cur_loc, "失败", "Failed"),
                            );
                            lbl.set_tooltip_text(Some(&err));
                        }
                    }
                }
            }
        })
    };

    {
        let apply_fn = Rc::clone(&apply_eco_statuses);
        runtime.probe_eco_target_statuses(move |statuses| {
            apply_fn(statuses, loc);
        });
    }

    // Central theme state mutator + UI synchronizer
    let last_cached_palette = Rc::new(Cell::new((init_cfg.mode, init_cfg.eye_care)));
    let sync_visual_ui: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord = coord.clone();
        let hero_badge = hero_badge.clone();
        let arch_readout = arch_readout.clone();
        let wcag_badge = wcag_badge.clone();
        let sync_status_lbl = sync_status_lbl.clone();
        let prev_meta_lbl = prev_meta;
        let arch_buttons = Rc::clone(&arch_buttons);
        let preset_buttons = Rc::clone(&preset_buttons);
        let edge_buttons = Rc::clone(&edge_buttons);
        let last_pal = Rc::clone(&last_cached_palette);
        let btn_dark = btn_dark.clone();
        let btn_light = btn_light.clone();
        let btn_eye_std = btn_eye_std.clone();
        let btn_eye_com = btn_eye_com.clone();
        let btn_eye_warm = btn_eye_warm.clone();

        Rc::new(move |edge_changed: bool| {
            let cfg = {
                let mut guard = rt.theme_state.borrow_mut();
                guard.recompute();
                guard.clone()
            };
            let cur_loc = cfg.locale;
            let ratio = cfg
                .resolved
                .roles
                .ink
                .contrast_ratio(cfg.resolved.roles.surface_card);
            hero_badge.set_text(&format!(
                "{} · WCAG AAA {:.1}:1",
                cfg.resolved.label(cur_loc),
                ratio
            ));
            wcag_badge.set_text(&format!("WCAG AAA {:.1}:1", ratio));
            arch_readout.set_text(&format_geometry_badge(&cfg.resolved, cur_loc));
            prev_meta_lbl.set_text(&match cur_loc {
                UiLocale::ZhCn => format!(
                    "字号 {:.0}% · 不透明度 {:.0}%",
                    cfg.font_scale * 100.0,
                    cfg.opacity_override
                        .unwrap_or(cfg.resolved.elevation.studio_opacity)
                        * 100.0
                ),
                UiLocale::EnUs => format!(
                    "Scale {:.0}% · Opacity {:.0}%",
                    cfg.font_scale * 100.0,
                    cfg.opacity_override
                        .unwrap_or(cfg.resolved.elevation.studio_opacity)
                        * 100.0
                ),
            });

            set_pill_active(&btn_dark, cfg.mode == ColorMode::Dark);
            set_pill_active(&btn_light, cfg.mode == ColorMode::Light);
            set_pill_active(&btn_eye_std, cfg.eye_care == EyeCareMode::Standard);
            set_pill_active(&btn_eye_com, cfg.eye_care == EyeCareMode::Comfort);
            set_pill_active(&btn_eye_warm, cfg.eye_care == EyeCareMode::NightWarm);

            for (edge, btn) in edge_buttons.borrow().iter() {
                set_pill_active(btn, *edge == cfg.rail_edge);
            }

            for (prof, btn, diag) in arch_buttons.borrow().iter() {
                if *prof == cfg.resolved.corner_profile {
                    btn.add_css_class("selected");
                } else {
                    btn.remove_css_class("selected");
                }
                diag.queue_draw();
            }

            let palette_key = (cfg.mode, cfg.eye_care);
            let palette_dirty = last_pal.get() != palette_key;
            last_pal.set(palette_key);
            for (pid, btn, swatch, cached) in preset_buttons.borrow().iter() {
                if *pid == cfg.preset_id {
                    btn.add_css_class("selected");
                } else {
                    btn.remove_css_class("selected");
                }
                if palette_dirty
                    && let Some(preset) = selandia_design::find_preset(pid)
                {
                    *cached.borrow_mut() = preset.resolve(cfg.mode, cfg.eye_care, false);
                    swatch.queue_draw();
                }
            }

            sync_status_lbl.set_text(&match cur_loc {
                UiLocale::ZhCn => format!(
                    "当前生效：{}（{}，{}）· 侧栏位置：{}",
                    cfg.resolved.label(cur_loc),
                    cfg.mode.label(cur_loc),
                    cfg.eye_care.label(cur_loc),
                    cfg.rail_edge.label(cur_loc),
                ),
                UiLocale::EnUs => format!(
                    "Active: {} ({}, {}) · Dock: {}",
                    cfg.resolved.label(cur_loc),
                    cfg.mode.label(cur_loc),
                    cfg.eye_care.label(cur_loc),
                    cfg.rail_edge.label(cur_loc),
                ),
            });

            coord.notify_theme_changed(&cfg);
            if edge_changed {
                rt.persist_and_broadcast_dock_edge(&cfg);
            } else {
                rt.persist_and_broadcast_theme(&cfg);
            }
        })
    };

    // Wire Language Switcher (`简体中文` / `English`)
    {
        let coord_c = coord.clone();
        btn_lang_zh.connect_clicked(move |_| {
            coord_c.request_locale_switch(UiLocale::ZhCn);
        });
    }
    {
        let coord_c = coord.clone();
        btn_lang_en.connect_clicked(move |_| {
            coord_c.request_locale_switch(UiLocale::EnUs);
        });
    }

    // Wire Archetype buttons
    for (profile, btn, _) in arch_buttons.borrow().iter() {
        let prof = *profile;
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().corner_override = Some(prof);
            sync(false);
        });
    }

    // Wire 18 Preset buttons
    for (pid, btn, _, _) in preset_buttons.borrow().iter() {
        let preset_id = *pid;
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.corner_override = None;
            }
            sync(false);
        });
    }

    // Register Ctrl+K `ApplyThemePreset` hook
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        *coord.apply_preset_hook.borrow_mut() = Some(Box::new(move |preset_id: &str| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.corner_override = None;
            }
            sync(false);
        }));
    }

    // Wire Polarity, EyeCare, Reduced Motion, 4-Way DockEdge, Opacity & Font Scale
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn_dark.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().mode = ColorMode::Dark;
            sync(false);
        });
    }
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn_light.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().mode = ColorMode::Light;
            sync(false);
        });
    }
    for (btn, ec) in [
        (&btn_eye_std, EyeCareMode::Standard),
        (&btn_eye_com, EyeCareMode::Comfort),
        (&btn_eye_warm, EyeCareMode::NightWarm),
    ] {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().eye_care = ec;
            sync(false);
        });
    }
    for (edge, btn) in edge_buttons.borrow().iter() {
        let target_edge = *edge;
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().rail_edge = target_edge;
            sync(true);
        });
    }
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        motion_switch.connect_state_set(move |_, active| {
            rt.theme_state.borrow_mut().reduced_motion = active;
            sync(false);
            glib::Propagation::Proceed
        });
    }
    let slider_sync_seq = Rc::new(Cell::new(0_u64));
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        let seq_ref = Rc::clone(&slider_sync_seq);
        let val_lbl = op_val_lbl;
        op_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(65.0, 100.0);
            val_lbl.set_text(&format!("{pct:.0}%"));
            rt.theme_state.borrow_mut().opacity_override = Some((pct as f32) / 100.0);
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let sync_c = Rc::clone(&sync);
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    sync_c(false);
                }
            });
        });
    }
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        let seq_ref = Rc::clone(&slider_sync_seq);
        let val_lbl = fs_val_lbl;
        fs_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(85.0, 135.0);
            val_lbl.set_text(&format!("{pct:.0}%"));
            rt.theme_state.borrow_mut().font_scale = (pct as f32) / 100.0;
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let sync_c = Rc::clone(&sync);
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    sync_c(false);
                }
            });
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apply_fn = Rc::clone(&apply_eco_statuses);
        let st_lbl = sync_status_lbl.clone();
        sync_now_btn.connect_clicked(move |btn| {
            let cfg = {
                let mut guard = rt.theme_state.borrow_mut();
                guard.recompute();
                guard.clone()
            };
            let cur_loc = cfg.locale;
            if rt.read_only_mode {
                let msg = tr(
                    cur_loc,
                    "预览模式：已跳过写入跨生态主题配置。",
                    "Preview mode: skipped writing cross-ecosystem target files.",
                );
                st_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            btn.set_sensitive(false);
            let busy_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let spinner = gtk4::Spinner::new();
            spinner.start();
            let busy_lbl = gtk4::Label::new(Some(tr(cur_loc, "正在同步…", "Syncing…")));
            busy_box.append(&spinner);
            busy_box.append(&busy_lbl);
            btn.set_child(Some(&busy_box));

            let btn_done = btn.clone();
            let apply_done = Rc::clone(&apply_fn);
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            rt.sync_cross_app_themes_with_status(&cfg, move |statuses| {
                btn_done.set_label(tr(cur_loc, "立即重新同步", "Sync All Targets"));
                btn_done.set_sensitive(true);
                let failed_cnt = statuses
                    .iter()
                    .filter(|(_, s)| matches!(s, EcoSyncState::Failed(_)))
                    .count();
                let not_installed_cnt = statuses
                    .iter()
                    .filter(|(_, s)| matches!(s, EcoSyncState::NotInstalled(_)))
                    .count();
                apply_done(statuses, cur_loc);
                let msg = if failed_cnt > 0 {
                    match cur_loc {
                        UiLocale::ZhCn => {
                            format!("跨生态主题同步完成，其中 {failed_cnt} 项写入失败。")
                        }
                        UiLocale::EnUs => {
                            format!("Theme sync finished with {failed_cnt} failed target(s).")
                        }
                    }
                } else if not_installed_cnt > 0 {
                    match cur_loc {
                        UiLocale::ZhCn => {
                            format!("主题配置已写入（{not_installed_cnt} 项可选组件未安装）。")
                        }
                        UiLocale::EnUs => {
                            format!("Theme configs synced ({not_installed_cnt} optional app(s) not installed).")
                        }
                    }
                } else {
                    tr(
                        cur_loc,
                        "已完成全部 9 项跨应用主题原子同步。",
                        "Synchronized all 9 cross-ecosystem theme targets.",
                    )
                    .to_string()
                };
                st_done.set_text(&msg);
                coord_done.toast(&msg);
            });
        });
    }

    scroller
}

fn format_geometry_badge(resolved: &selandia_design::ResolvedTheme, locale: UiLocale) -> String {
    let g = &resolved.geometry;
    match locale {
        UiLocale::ZhCn => format!(
            "侧栏 {}px · 窗口 {}px · 卡片 {}px",
            g.rail_width_px, g.window_radius_px, g.card_radius_px
        ),
        UiLocale::EnUs => format!(
            "Rail {}px · Window {}px · Card {}px",
            g.rail_width_px, g.window_radius_px, g.card_radius_px
        ),
    }
}

fn set_rgb(cr: &cairo::Context, rgb: &Rgb, alpha: f64) {
    cr.set_source_rgba(
        f64::from(rgb.r) / 255.0,
        f64::from(rgb.g) / 255.0,
        f64::from(rgb.b) / 255.0,
        alpha,
    );
}

fn draw_palette_strip(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    theme: &selandia_design::ResolvedTheme,
) {
    let r = &theme.roles;
    let w = width.max(64.0);
    let h = height.max(24.0);
    let rad = f64::from(theme.geometry.control_radius_px.clamp(2, 8));

    // Rounded backdrop window (`surface_sunken`)
    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, rad);
    set_rgb(cr, &r.surface_sunken, 1.0);
    let _ = cr.fill_preserve();
    set_rgb(cr, &r.hairline_strong, 0.85);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Left rail (`surface_low`)
    let rail_w = (w * 0.19).clamp(16.0, 26.0);
    rounded_rect(cr, 3.0, 3.0, rail_w, h - 6.0, (rad - 1.5).max(1.5));
    set_rgb(cr, &r.surface_low, 1.0);
    let _ = cr.fill();

    // Active rail pip (`accent`)
    rounded_rect(cr, 6.0, 7.0, (rail_w - 6.0).max(6.0), 4.0, 2.0);
    set_rgb(cr, &r.accent, 1.0);
    let _ = cr.fill();

    // Main elevated preview card (`surface_card`)
    let card_x = rail_w + 6.0;
    let card_w = (w - card_x - 3.0).max(24.0);
    rounded_rect(cr, card_x, 3.0, card_w, h - 6.0, (rad - 1.5).max(1.5));
    set_rgb(cr, &r.surface_card, 1.0);
    let _ = cr.fill();

    // Accent structural spine along card left edge
    let spine_w = f64::from(theme.geometry.accent_spine_px.max(2));
    rounded_rect(cr, card_x, 5.0, spine_w, h - 10.0, 1.0);
    set_rgb(cr, &r.accent, 0.95);
    let _ = cr.fill();

    // Typographic bars (`ink` headline + `ink_muted` subtitle)
    let text_x = card_x + spine_w + 5.0;
    let bar_max_w = (card_w - spine_w - 10.0).max(12.0);
    rounded_rect(cr, text_x, 7.5, bar_max_w * 0.56, 3.5, 1.5);
    set_rgb(cr, &r.ink, 0.92);
    let _ = cr.fill();
    rounded_rect(cr, text_x, 14.0, bar_max_w * 0.78, 2.5, 1.2);
    set_rgb(cr, &r.ink_muted, 0.75);
    let _ = cr.fill();

    // Bottom semantic chips (`accent`, `secondary`, `success`)
    let chip_y = (h - 11.0).max(18.0);
    let chip_w = (bar_max_w * 0.24).clamp(10.0, 22.0);
    for (idx, col) in [&r.accent, &r.secondary, &r.success].into_iter().enumerate() {
        let cx = text_x + (idx as f64) * (chip_w + 4.0);
        if cx + chip_w <= w - 5.0 {
            rounded_rect(cr, cx, chip_y, chip_w, 5.5, 2.5);
            set_rgb(cr, col, 1.0);
            let _ = cr.fill();
        }
    }
}

fn draw_archetype_diagram(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    profile: CornerProfile,
    accent: &Rgb,
    secondary: &Rgb,
    dark: bool,
) {
    let bg = if dark {
        (0.05, 0.08, 0.11)
    } else {
        (0.92, 0.95, 0.97)
    };
    let surf = if dark {
        (0.11, 0.16, 0.21)
    } else {
        (1.0, 1.0, 1.0)
    };
    let line_alpha = if dark { 0.28 } else { 0.24 };

    cr.set_source_rgba(bg.0, bg.1, bg.2, 1.0);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    cr.set_source_rgba(0.5, 0.6, 0.7, 0.10);
    cr.set_line_width(1.0);
    let mut gx = 16.0;
    while gx < w {
        cr.move_to(gx, 0.0);
        cr.line_to(gx, h);
        gx += 16.0;
    }
    let _ = cr.stroke();

    match profile {
        CornerProfile::ArchitecturalCrisp => {
            cr.set_source_rgba(surf.0, surf.1, surf.2, 0.98);
            cr.rectangle(0.0, 0.0, 26.0, h);
            let _ = cr.fill();

            set_rgb(cr, accent, 1.0);
            cr.rectangle(0.0, 18.0, 3.0, 24.0);
            let _ = cr.fill();
            cr.rectangle(25.0, 0.0, 1.0, h);
            let _ = cr.fill();

            let col_w = (w - 26.0 - 24.0) / 2.0;
            for idx in 0..2 {
                let cx = 34.0 + (idx as f64) * (col_w + 8.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.95);
                rounded_rect(cr, cx, 8.0, col_w, h - 16.0, 4.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, accent, 0.9);
                    cr.set_line_width(1.5);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
        CornerProfile::SoftTactile => {
            cr.set_source_rgba(surf.0, surf.1, surf.2, 0.96);
            rounded_rect(cr, 6.0, 6.0, 28.0, h - 12.0, 10.0);
            let _ = cr.fill_preserve();
            set_rgb(cr, accent, 0.65);
            cr.set_line_width(1.2);
            let _ = cr.stroke();

            set_rgb(cr, accent, 0.90);
            rounded_rect(cr, 11.0, 18.0, 18.0, 24.0, 9.0);
            let _ = cr.fill();

            let col_w = (w - 42.0 - 26.0) / 2.0;
            for idx in 0..2 {
                let cx = 44.0 + (idx as f64) * (col_w + 10.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.94);
                rounded_rect(cr, cx, 10.0, col_w, h - 20.0, 11.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, secondary, 0.85);
                    cr.set_line_width(1.8);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
        CornerProfile::TechnicalChamfer => {
            cr.set_source_rgba(surf.0, surf.1, surf.2, 1.0);
            cr.rectangle(0.0, 0.0, 22.0, h);
            let _ = cr.fill();

            set_rgb(cr, accent, 1.0);
            cr.rectangle(0.0, 14.0, 4.0, 28.0);
            let _ = cr.fill();
            set_rgb(cr, secondary, 0.85);
            cr.rectangle(21.0, 0.0, 1.5, h);
            let _ = cr.fill();

            let col_w = (w - 22.0 - 18.0) / 2.0;
            for idx in 0..2 {
                let cx = 28.0 + (idx as f64) * (col_w + 6.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.98);
                chamfer_rect(cr, cx, 6.0, col_w, h - 12.0, 6.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, accent, 0.95);
                    cr.set_line_width(1.5);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha + 0.12);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -90.0 * deg, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, 90.0 * deg);
    cr.arc(x + rad, y + h - rad, rad, 90.0 * deg, 180.0 * deg);
    cr.arc(x + rad, y + rad, rad, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

fn chamfer_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, cut: f64) {
    let c = cut.min(w * 0.35).min(h * 0.35);
    cr.new_sub_path();
    cr.move_to(x + c, y);
    cr.line_to(x + w - c, y);
    cr.line_to(x + w, y + c);
    cr.line_to(x + w, y + h - c);
    cr.line_to(x + w - c, y + h);
    cr.line_to(x + c, y + h);
    cr.line_to(x, y + h - c);
    cr.line_to(x, y + c);
    cr.close_path();
}

const QUICK_TIMEZONES: &[(&str, &str, &str)] = &[
    ("Asia/Shanghai", "中国上海", "Shanghai"),
    ("America/New_York", "美国纽约", "New York"),
    ("America/Los_Angeles", "美国洛杉矶", "Los Angeles"),
    ("Asia/Tokyo", "日本东京", "Tokyo"),
    ("Asia/Singapore", "新加坡", "Singapore"),
    ("Asia/Hong_Kong", "中国香港", "Hong Kong"),
    ("Europe/London", "英国伦敦", "London"),
    ("UTC", "协调世界时", "UTC"),
];

fn localized_timezone_label(tz_id: &str, loc: UiLocale) -> String {
    for &(iana, zh, en) in QUICK_TIMEZONES {
        if iana == tz_id {
            return match loc {
                UiLocale::ZhCn => format!("{zh} ({iana})"),
                UiLocale::EnUs => format!("{en} ({iana})"),
            };
        }
    }
    tz_id.to_string()
}

fn format_live_clock_preview(tz_id: &str, loc: UiLocale) -> String {
    let tz = gtk4::glib::TimeZone::new(Some(tz_id));
    if let Ok(dt) = gtk4::glib::DateTime::now(&tz) {
        let (_, m, d) = dt.ymd();
        let hh = dt.hour();
        let mm = dt.minute();
        let ss = dt.second();
        let offset_secs = dt.utc_offset().as_seconds();
        let sign = if offset_secs >= 0 { '+' } else { '-' };
        let abs_secs = offset_secs.unsigned_abs();
        let off_h = abs_secs / 3600;
        let off_m = (abs_secs % 3600) / 60;
        let utc_str = if off_m == 0 {
            format!("UTC{sign}{off_h}")
        } else {
            format!("UTC{sign}{off_h}:{off_m:02}")
        };
        return match loc {
            UiLocale::ZhCn => format!("{hh:02}:{mm:02}:{ss:02} · {m:02}月{d:02}日 · {utc_str}"),
            UiLocale::EnUs => format!("{hh:02}:{mm:02}:{ss:02} · {m:02}-{d:02} · {utc_str}"),
        };
    }
    "--:--:--".to_string()
}

fn build_timezone_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    scroller: &gtk4::ScrolledWindow,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (tz_card, tz_actions, tz_body) = build_section_card(
        tr(loc, "系统身份、主机名与时间同步", "System Identity, Hostname & Time Sync"),
        Some(tr(
            loc,
            "查看操作系统与内核架构标识、配置系统主机名与网络自动校时，并独立控制全局与状态栏时钟时区。",
            "Inspect OS and kernel identity, configure hostname and network time sync, and independently manage OS and status bar timezones.",
        )),
    );
    coord.register_card("appearance-timezone", scroller, &tz_card);

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    // Read fresh state so locale rebuilds keep latest edits.
    let live_lang = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
    let init_sys_tz = read_system_timezone();
    let init_sync = live_lang.clock_sync_system_tz;
    let init_clock_tz = if !live_lang.clock_timezone.trim().is_empty() {
        live_lang.clock_timezone.trim().to_string()
    } else if !initial.clock_timezone.trim().is_empty() {
        initial.clock_timezone.trim().to_string()
    } else {
        init_sys_tz.clone()
    };

    let all_zones: Rc<Vec<String>> = Rc::new(if initial.available_timezones.is_empty() {
        QUICK_TIMEZONES.iter().map(|(z, _, _)| (*z).to_string()).collect()
    } else {
        initial.available_timezones.clone()
    });

    let active_sys_tz = Rc::new(RefCell::new(init_sys_tz.clone()));
    let selected_sys_tz = Rc::new(RefCell::new(init_sys_tz.clone()));
    let clock_sync_state = Rc::new(Cell::new(init_sync));
    let active_clock_tz = Rc::new(RefCell::new(init_clock_tz.clone()));
    let updating_ui = Rc::new(Cell::new(false));

    let mode_badge = gtk4::Label::new(Some(if init_sync {
        tr(loc, "时钟已同步系统", "Clock Synced")
    } else {
        tr(loc, "时钟独立显示", "Independent Clock")
    }));
    mode_badge.add_css_class("nyx-badge");
    if init_sync {
        mode_badge.add_css_class("nyx-badge-ok");
    }
    tz_actions.append(&mode_badge);

    // Universal System Identity, Hostname & NTP Sync Section (async non-blocking probe)
    let identity_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    identity_pane.add_css_class("nyx-subcard");

    let id_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_id_cell = |cap_txt: &str, init_val: &str, mono: bool| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nyx-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(init_val));
        val.add_css_class(if mono { "nyx-metric-sm" } else { "nyx-nav-title" });
        val.add_css_class("nyx-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 28);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (os_cell, os_val_lbl) = make_id_cell(tr(loc, "操作系统", "Operating System"), "…", false);
    let (kern_cell, kern_val_lbl) = make_id_cell(tr(loc, "内核版本", "Kernel Release"), "…", true);
    let (arch_cell, arch_val_lbl) =
        make_id_cell(tr(loc, "系统架构", "Architecture"), std::env::consts::ARCH, true);
    let (loc_cell, sys_loc_val_lbl) =
        make_id_cell(tr(loc, "系统区域设置", "System Locale"), "…", true);

    id_grid.attach(&os_cell, 0, 0, 1, 1);
    id_grid.attach(&kern_cell, 1, 0, 1, 1);
    id_grid.attach(&arch_cell, 2, 0, 1, 1);
    id_grid.attach(&loc_cell, 3, 0, 1, 1);
    identity_pane.append(&id_grid);

    let host_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    host_row.set_hexpand(true);
    let host_lbl = gtk4::Label::new(Some(tr(loc, "系统主机名：", "System Hostname:")));
    host_lbl.add_css_class("nyx-caption");
    let host_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入主机名（仅限字母、数字与连字符）",
            "Enter hostname (letters, digits, hyphens)",
        ))
        .hexpand(true)
        .build();
    host_entry.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        host_lbl.upcast_ref(),
    ])]);
    host_entry.set_tooltip_text(Some(tr(
        loc,
        "主机名长度 1 到 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符",
        "Hostname must be 1–63 characters of ASCII letters, digits, or hyphens (no leading/trailing hyphen)",
    )));

    let apply_host_btn = gtk4::Button::with_label(tr(loc, "应用主机名", "Apply Hostname"));
    apply_host_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_host_btn);
    if runtime.read_only_mode {
        host_entry.set_sensitive(false);
        apply_host_btn.set_sensitive(false);
        host_entry.set_tooltip_text(Some(ro_tip));
        apply_host_btn.set_tooltip_text(Some(ro_tip));
    }
    host_row.append(&host_lbl);
    host_row.append(&host_entry);
    host_row.append(&apply_host_btn);
    identity_pane.append(&host_row);

    let ntp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    ntp_row.set_hexpand(true);
    let ntp_text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    ntp_text_col.set_hexpand(true);
    let ntp_lbl = gtk4::Label::new(Some(tr(
        loc,
        "网络自动校时 (NTP)",
        "Network Time Sync (NTP)",
    )));
    ntp_lbl.add_css_class("nyx-nav-title");
    ntp_lbl.set_halign(gtk4::Align::Start);
    let ntp_sub = gtk4::Label::new(Some(tr(
        loc,
        "开启后系统将自动与网络时间服务器同步校准时钟",
        "Automatically synchronize the OS clock with network time servers",
    )));
    ntp_sub.add_css_class("nyx-caption");
    ntp_sub.set_halign(gtk4::Align::Start);
    ntp_sub.set_wrap(true);
    ntp_text_col.append(&ntp_lbl);
    ntp_text_col.append(&ntp_sub);

    let ntp_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    ntp_badge.add_css_class("nyx-badge");
    ntp_badge.set_valign(gtk4::Align::Center);

    let ntp_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    ntp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        ntp_lbl.upcast_ref(),
    ])]);
    ntp_switch.set_tooltip_text(Some(if runtime.read_only_mode {
        ro_tip
    } else {
        tr(
            loc,
            "启用或停用系统网络自动校时",
            "Enable or disable OS network time synchronization",
        )
    }));
    set_pointer(&ntp_switch);

    ntp_row.append(&ntp_text_col);
    ntp_row.append(&ntp_badge);
    ntp_row.append(&ntp_switch);
    identity_pane.append(&ntp_row);
    tz_body.append(&identity_pane);

    // Live Dual-Clock Preview Grid
    let preview_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let sys_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    sys_preview.add_css_class("nyx-subcard");
    let sys_p_title = gtk4::Label::new(Some(tr(
        loc,
        "系统全局时间（浏览器与应用）",
        "OS System Time (Browsers & Apps)",
    )));
    sys_p_title.add_css_class("nyx-caption");
    sys_p_title.set_halign(gtk4::Align::Start);
    let sys_p_time = gtk4::Label::new(Some(&format_live_clock_preview(&init_sys_tz, loc)));
    sys_p_time.add_css_class("nyx-nav-title");
    sys_p_time.add_css_class("nyx-tabular");
    sys_p_time.set_halign(gtk4::Align::Start);
    let sys_p_tz = gtk4::Label::new(Some(&localized_timezone_label(&init_sys_tz, loc)));
    sys_p_tz.add_css_class("nyx-caption");
    sys_p_tz.set_halign(gtk4::Align::Start);
    sys_preview.append(&sys_p_title);
    sys_preview.append(&sys_p_time);
    sys_preview.append(&sys_p_tz);

    let bar_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    bar_preview.add_css_class("nyx-subcard");
    let bar_p_title = gtk4::Label::new(Some(tr(
        loc,
        "状态栏、日历与锁屏显示时间",
        "Status Bar, Calendar & Lockscreen Time",
    )));
    bar_p_title.add_css_class("nyx-caption");
    bar_p_title.set_halign(gtk4::Align::Start);
    let init_eff_bar_tz = if init_sync { &init_sys_tz } else { &init_clock_tz };
    let bar_p_time = gtk4::Label::new(Some(&format_live_clock_preview(init_eff_bar_tz, loc)));
    bar_p_time.add_css_class("nyx-nav-title");
    bar_p_time.add_css_class("nyx-tabular");
    bar_p_time.set_halign(gtk4::Align::Start);
    let bar_p_tz = gtk4::Label::new(Some(&if init_sync {
        match loc {
            UiLocale::ZhCn => format!("跟随系统（{}）", localized_timezone_label(&init_sys_tz, loc)),
            UiLocale::EnUs => format!("Synced ({})", localized_timezone_label(&init_sys_tz, loc)),
        }
    } else {
        localized_timezone_label(&init_clock_tz, loc)
    }));
    bar_p_tz.add_css_class("nyx-caption");
    bar_p_tz.set_halign(gtk4::Align::Start);
    bar_preview.append(&bar_p_title);
    bar_preview.append(&bar_p_time);
    bar_preview.append(&bar_p_tz);

    preview_grid.attach(&sys_preview, 0, 0, 1, 1);
    preview_grid.attach(&bar_preview, 1, 0, 1, 1);
    tz_body.append(&preview_grid);

    // Section A: OS System Timezone Selector
    let sys_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    sys_pane.add_css_class("nyx-subcard");

    let sys_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sys_lbl = gtk4::Label::new(Some(tr(
        loc,
        "系统全局时区",
        "System Global Timezone",
    )));
    sys_lbl.add_css_class("nyx-nav-title");
    sys_lbl.set_halign(gtk4::Align::Start);
    sys_lbl.set_hexpand(true);

    let apply_sys_btn = gtk4::Button::with_label(tr(
        loc,
        "应用系统时区",
        "Apply System Timezone",
    ));
    apply_sys_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_sys_btn);
    sys_hdr.append(&sys_lbl);
    sys_hdr.append(&apply_sys_btn);
    sys_pane.append(&sys_hdr);

    let sys_pills_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let sys_pill_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(iana, zh, en) in QUICK_TIMEZONES {
        let btn = make_pill_button(tr(loc, zh, en), init_sys_tz == iana);
        sys_pills_flow.insert(&btn, -1);
        sys_pill_buttons.borrow_mut().push((iana, btn));
    }
    sys_pane.append(&sys_pills_flow);

    let sys_drop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sys_drop_lbl = gtk4::Label::new(Some(tr(loc, "完整时区列表：", "All Timezones:")));
    sys_drop_lbl.add_css_class("nyx-caption");
    let zone_strs: Vec<&str> = all_zones.iter().map(String::as_str).collect();
    let sys_model = gtk4::StringList::new(&zone_strs);
    let sys_expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let sys_dropdown = gtk4::DropDown::new(Some(sys_model), Some(sys_expr));
    sys_dropdown.set_enable_search(true);
    sys_dropdown.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    sys_dropdown.set_hexpand(true);
    sys_dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        sys_drop_lbl.upcast_ref(),
    ])]);
    sys_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择全局系统时区 (需要 Polkit 鉴权)",
        "Select OS system timezone (requires Polkit authentication)",
    )));
    set_pointer(&sys_dropdown);
    if let Some(pos) = all_zones.iter().position(|z| z == &init_sys_tz) {
        sys_dropdown.set_selected(pos as u32);
    }
    sys_drop_row.append(&sys_drop_lbl);
    sys_drop_row.append(&sys_dropdown);
    sys_pane.append(&sys_drop_row);
    tz_body.append(&sys_pane);

    // Section B: Status Bar & Lockscreen Display Timezone
    let bar_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    bar_pane.add_css_class("nyx-subcard");

    let bar_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bar_hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bar_hdr_col.set_hexpand(true);
    let bar_lbl = gtk4::Label::new(Some(tr(
        loc,
        "状态栏时钟与系统时区同步",
        "Sync Status Bar Clock with System Timezone",
    )));
    bar_lbl.add_css_class("nyx-nav-title");
    bar_lbl.set_halign(gtk4::Align::Start);
    let bar_sub = gtk4::Label::new(Some(tr(
        loc,
        "关闭后可手动指定状态栏、日历与锁屏的显示时区，不影响浏览器和应用的系统时区。",
        "Disable to manually choose a display timezone for the status bar, calendar, and lockscreen without affecting browsers.",
    )));
    bar_sub.add_css_class("nyx-caption");
    bar_sub.set_halign(gtk4::Align::Start);
    bar_sub.set_wrap(true);
    bar_hdr_col.append(&bar_lbl);
    bar_hdr_col.append(&bar_sub);

    let sync_switch = gtk4::Switch::builder()
        .active(init_sync)
        .valign(gtk4::Align::Center)
        .build();
    sync_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bar_lbl.upcast_ref(),
    ])]);
    sync_switch.set_tooltip_text(Some(tr(
        loc,
        "开启时状态栏与锁屏时钟自动跟随系统时区",
        "Sync status bar and lockscreen clock with system timezone",
    )));
    set_pointer(&sync_switch);
    bar_hdr.append(&bar_hdr_col);
    bar_hdr.append(&sync_switch);
    bar_pane.append(&bar_hdr);

    let manual_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    manual_box.set_sensitive(!init_sync);

    let bar_pills_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let bar_pill_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(iana, zh, en) in QUICK_TIMEZONES {
        let btn = make_pill_button(tr(loc, zh, en), init_clock_tz == iana);
        bar_pills_flow.insert(&btn, -1);
        bar_pill_buttons.borrow_mut().push((iana, btn));
    }
    manual_box.append(&bar_pills_flow);

    let bar_drop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bar_drop_lbl = gtk4::Label::new(Some(tr(
        loc,
        "手动选择时钟时区：",
        "Manual Clock Timezone:",
    )));
    bar_drop_lbl.add_css_class("nyx-caption");
    let bar_model = gtk4::StringList::new(&zone_strs);
    let bar_expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let bar_dropdown = gtk4::DropDown::new(Some(bar_model), Some(bar_expr));
    bar_dropdown.set_enable_search(true);
    bar_dropdown.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    bar_dropdown.set_hexpand(true);
    bar_dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bar_drop_lbl.upcast_ref(),
    ])]);
    bar_dropdown.set_tooltip_text(Some(tr(
        loc,
        "手动指定状态栏与锁屏显示时区",
        "Manually choose display timezone for status bar and lockscreen",
    )));
    set_pointer(&bar_dropdown);
    if let Some(pos) = all_zones.iter().position(|z| z == &init_clock_tz) {
        bar_dropdown.set_selected(pos as u32);
    }
    bar_drop_row.append(&bar_drop_lbl);
    bar_drop_row.append(&bar_dropdown);
    manual_box.append(&bar_drop_row);
    bar_pane.append(&manual_box);
    tz_body.append(&bar_pane);

    let tz_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "更改主机名、网络自动校时或系统时区将弹出系统鉴权窗口；状态栏时钟时区即时生效。",
        "Changing hostname, network time sync, or OS timezone requests Polkit authentication; status bar clock updates apply immediately.",
    )));
    tz_status_lbl.add_css_class("nyx-caption");
    tz_status_lbl.set_halign(gtk4::Align::Start);
    tz_status_lbl.set_wrap(true);
    tz_body.append(&tz_status_lbl);

    // Async System Identity & NTP Probe + Controls
    let updating_ntp_ui = Rc::new(Cell::new(false));
    let ntp_available = Rc::new(Cell::new(false));
    let apply_ntp_badge = {
        let badge_w = ntp_badge;
        move |enabled: Option<bool>, synced: Option<bool>| match (enabled, synced) {
            (Some(true), Some(true)) => {
                set_badge_state(&badge_w, BadgeKind::Ok, tr(loc, "已同步", "Synchronized"));
            }
            (Some(true), _) => {
                set_badge_state(&badge_w, BadgeKind::Accent, tr(loc, "已开启", "Enabled"));
            }
            (Some(false), _) => {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "已关闭", "Disabled"));
            }
            (None, _) => {
                set_badge_state(&badge_w, BadgeKind::Warn, tr(loc, "不可用", "Unavailable"));
            }
        }
    };

    {
        let os_lbl = os_val_lbl;
        let kern_lbl = kern_val_lbl;
        let arch_lbl = arch_val_lbl;
        let loc_lbl = sys_loc_val_lbl;
        let host_e = host_entry.clone();
        let sw_w = ntp_switch.clone();
        let guard_w = Rc::clone(&updating_ntp_ui);
        let avail_w = Rc::clone(&ntp_available);
        let badge_fn = apply_ntp_badge.clone();
        let ro = runtime.read_only_mode;

        coord.spawn_scoped(
            runtime,
            async move { probe_system_identity().await },
            move |info| {
                os_lbl.set_text(&info.os_pretty_name);
                kern_lbl.set_text(&info.kernel_release);
                arch_lbl.set_text(&info.arch);
                loc_lbl.set_text(&info.system_locale);
                if host_e.text().trim().is_empty() {
                    host_e.set_text(&info.hostname);
                }
                badge_fn(info.ntp_enabled, info.ntp_synchronized);
                if let Some(enabled) = info.ntp_enabled {
                    avail_w.set(true);
                    guard_w.set(true);
                    sw_w.set_active(enabled);
                    sw_w.set_state(enabled);
                    guard_w.set(false);
                    sw_w.set_sensitive(!ro);
                } else {
                    avail_w.set(false);
                    sw_w.set_sensitive(false);
                    if !ro {
                        sw_w.set_tooltip_text(Some(tr(
                            loc,
                            "当前系统未启用可检测的网络时间同步服务",
                            "No supported network time sync service detected on this host",
                        )));
                    }
                }
            },
        );
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard_ref = Rc::clone(&updating_ntp_ui);
        let avail_ref = Rc::clone(&ntp_available);
        let st_lbl = tz_status_lbl.clone();
        let badge_fn = apply_ntp_badge;

        ntp_switch.connect_state_set(move |sw, want| {
            if guard_ref.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode || !avail_ref.get() {
                return glib::Propagation::Stop;
            }

            sw.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求鉴权并切换网络自动校时…",
                "Requesting authentication to toggle network time sync…",
            ));

            let sw_done = sw.clone();
            let guard_done = Rc::clone(&guard_ref);
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            let rt_done = rt.clone();
            let badge_done = badge_fn.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = set_ntp_sync(want)
                        .await
                        .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                    let info = probe_system_identity().await;
                    (res, info)
                },
                move |(res, info)| {
                    sw_done.set_sensitive(!rt_done.read_only_mode);
                    let effective = info.ntp_enabled.unwrap_or(match res {
                        Ok(()) => want,
                        Err(_) => !want,
                    });
                    guard_done.set(true);
                    sw_done.set_active(effective);
                    sw_done.set_state(effective);
                    guard_done.set(false);
                    badge_done(info.ntp_enabled, info.ntp_synchronized);

                    match res {
                        Ok(()) => {
                            st_done.remove_css_class("error");
                            let msg = if effective {
                                tr(
                                    loc,
                                    "已开启系统网络自动校时。",
                                    "Enabled system network time synchronization.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭系统网络自动校时。",
                                    "Disabled system network time synchronization.",
                                )
                            };
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(true) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，网络校时设置保持不变。",
                                "Polkit authorization cancelled; network time sync unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(false) => {
                            st_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "切换网络自动校时失败，请检查系统时间服务状态。",
                                "Failed updating network time synchronization setting.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    {
        let btn_act = apply_host_btn.clone();
        host_entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let host_e = host_entry;
        let st_lbl = tz_status_lbl.clone();

        apply_host_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                st_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过主机名变更。",
                    "Preview mode: skipped hostname change.",
                ));
                return;
            }
            host_e.remove_css_class("error");
            let clean = match validate_rfc1123_hostname(&host_e.text()) {
                Ok(h) => h,
                Err(_) => {
                    host_e.add_css_class("error");
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "主机名格式无效：长度须为 1 至 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符。",
                        "Invalid hostname: use 1–63 ASCII letters, digits, or hyphens with no leading or trailing hyphen.",
                    );
                    st_lbl.set_text(msg);
                    coord_c.toast(msg);
                    return;
                }
            };

            let body = match loc {
                UiLocale::ZhCn => {
                    format!("即将通过系统鉴权将本机主机名更改为 “{clean}”。是否继续？")
                }
                UiLocale::EnUs => {
                    format!("Change system hostname to \"{clean}\" via Polkit authentication?")
                }
            };

            let btn_w = btn.clone();
            let rt_w = rt.clone();
            let coord_w = coord_c.clone();
            let host_w = host_e.clone();
            let st_w = st_lbl.clone();
            let clean_w = clean;

            confirm_destructive(
                Some(btn),
                tr(loc, "更改系统主机名", "Change System Hostname"),
                &body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    btn_w.set_sensitive(false);
                    st_w.remove_css_class("error");
                    st_w.set_text(tr(
                        loc,
                        "正在请求系统鉴权并更新主机名…",
                        "Requesting authentication to update system hostname…",
                    ));

                    let btn_done = btn_w.clone();
                    let rt_done = rt_w.clone();
                    let coord_done = coord_w.clone();
                    let host_done = host_w.clone();
                    let st_done = st_w.clone();
                    let clean_bg = clean_w.clone();

                    coord_w.spawn_scoped(
                        &rt_w,
                        async move {
                            let res = set_system_hostname(&clean_bg)
                                .await
                                .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let info = probe_system_identity().await;
                            (res, info)
                        },
                        move |(res, info)| {
                            btn_done.set_sensitive(!rt_done.read_only_mode);
                            host_done.set_text(&info.hostname);
                            match res {
                                Ok(()) => {
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "系统主机名已更新生效。",
                                        "System hostname updated.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(true) => {
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，系统主机名保持不变。",
                                        "Polkit authorization cancelled; hostname unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "更改系统主机名失败，请检查系统服务或权限设置。",
                                        "Failed updating system hostname.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Helper closure: refresh preview labels and badge immediately
    let refresh_previews: Rc<dyn Fn()> = {
        let sys_tz_ref = Rc::clone(&active_sys_tz);
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_tz_ref = Rc::clone(&active_clock_tz);
        let sys_t = sys_p_time.clone();
        let sys_l = sys_p_tz.clone();
        let bar_t = bar_p_time.clone();
        let bar_l = bar_p_tz.clone();
        let badge = mode_badge.clone();
        Rc::new(move || {
            let sys = sys_tz_ref.borrow().clone();
            let synced = sync_ref.get();
            let clk = clk_tz_ref.borrow().clone();
            let eff_bar = if synced { sys.as_str() } else { clk.as_str() };
            sys_t.set_text(&format_live_clock_preview(&sys, loc));
            sys_l.set_text(&localized_timezone_label(&sys, loc));
            bar_t.set_text(&format_live_clock_preview(eff_bar, loc));
            bar_l.set_text(&if synced {
                match loc {
                    UiLocale::ZhCn => format!("跟随系统（{}）", localized_timezone_label(&sys, loc)),
                    UiLocale::EnUs => format!("Synced ({})", localized_timezone_label(&sys, loc)),
                }
            } else {
                localized_timezone_label(&clk, loc)
            });
            badge.set_text(if synced {
                tr(loc, "时钟已同步系统", "Clock Synced")
            } else {
                tr(loc, "时钟独立显示", "Independent Clock")
            });
            if synced {
                badge.add_css_class("nyx-badge-ok");
            } else {
                badge.remove_css_class("nyx-badge-ok");
            }
        })
    };

    // 1-second live clock preview timer (auto-stops when card is dropped, skips when unmapped)
    {
        let card_weak = tz_card.downgrade();
        let refresh = Rc::clone(&refresh_previews);
        gtk4::glib::timeout_add_seconds_local(1, move || {
            let Some(card) = card_weak.upgrade() else {
                return gtk4::glib::ControlFlow::Break;
            };
            if card.is_mapped() {
                refresh();
            }
            gtk4::glib::ControlFlow::Continue
        });
    }

    // Wire System Timezone quick pills
    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some((_, btn)) = sys_pill_buttons
            .borrow()
            .iter()
            .find(|(z, _)| *z == iana)
            .cloned()
        {
            let sel_sys = Rc::clone(&selected_sys_tz);
            let pills = Rc::clone(&sys_pill_buttons);
            let zones = Rc::clone(&all_zones);
            let dd = sys_dropdown.clone();
            let guard = Rc::clone(&updating_ui);
            btn.connect_clicked(move |_| {
                *sel_sys.borrow_mut() = iana.to_string();
                guard.set(true);
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == iana);
                }
                if let Some(pos) = zones.iter().position(|z| z == iana) {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
            });
        }
    }

    // Wire System Timezone dropdown
    {
        let sel_sys = Rc::clone(&selected_sys_tz);
        let pills = Rc::clone(&sys_pill_buttons);
        let zones = Rc::clone(&all_zones);
        let guard = Rc::clone(&updating_ui);
        sys_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *sel_sys.borrow_mut() = tz.clone();
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == tz.as_str());
                }
            }
        });
    }

    // Wire Apply System Timezone button (Polkit-authenticated via `org.freedesktop.timedate1`)
    {
        let rt = runtime.clone();
        let sel_sys = Rc::clone(&selected_sys_tz);
        let act_sys = Rc::clone(&active_sys_tz);
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        let apply_btn_ref = apply_sys_btn.clone();
        apply_sys_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                st_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过系统时区变更。",
                    "Preview mode: skipped system timezone change.",
                ));
                return;
            }
            let target = sel_sys.borrow().clone();
            let synced = sync_ref.get();
            let clk = if synced {
                None
            } else {
                Some(clk_ref.borrow().clone())
            };
            apply_btn_ref.set_sensitive(false);
            st_lbl.set_text(tr(
                loc,
                "正在请求鉴权并更新系统时区...",
                "Requesting authentication to update system timezone...",
            ));
            let act_done = Rc::clone(&act_sys);
            let st_done = st_lbl.clone();
            let ref_done = Rc::clone(&refresh);
            let btn_done = apply_btn_ref.clone();
            rt.apply_system_timezone_async(target, synced, clk, move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(live_tz) => {
                        *act_done.borrow_mut() = live_tz.clone();
                        ref_done();
                        let label = localized_timezone_label(&live_tz, loc);
                        st_done.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("系统时区已更新为 {label}；重启浏览器后网页即可读取新时区。")
                            }
                            UiLocale::EnUs => {
                                format!("System timezone updated to {label}; restart browsers for web pages to pick it up.")
                            }
                        });
                    }
                    Err(err) => {
                        st_done.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("系统时区切换未完成（可能已取消鉴权）：{err}")
                            }
                            UiLocale::EnUs => {
                                format!("System timezone update failed or canceled: {err}")
                            }
                        });
                    }
                }
            });
        });
    }

    // Wire Clock Sync Switch (instant IPC push to `selandia-shell`)
    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let m_box = manual_box.clone();
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        sync_switch.connect_state_set(move |_sw, synced| {
            sync_ref.set(synced);
            m_box.set_sensitive(!synced);
            let clk = clk_ref.borrow().clone();
            rt.persist_and_broadcast_clock_timezone(synced, if synced { None } else { Some(clk.clone()) });
            refresh();
            st_lbl.set_text(&if synced {
                tr(
                    loc,
                    "状态栏、日历与锁屏时钟已恢复与系统时区同步。",
                    "Status bar, calendar, and lockscreen clock synced with system timezone.",
                )
                .to_string()
            } else {
                let label = localized_timezone_label(&clk, loc);
                match loc {
                    UiLocale::ZhCn => format!("状态栏、日历与锁屏时钟已切换为独立显示：{label}。"),
                    UiLocale::EnUs => format!("Status bar, calendar, and lockscreen clock set independently to {label}."),
                }
            });
            gtk4::glib::Propagation::Proceed
        });
    }

    // Wire Status-Bar Clock quick pills (instant apply)
    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some((_, btn)) = bar_pill_buttons
            .borrow()
            .iter()
            .find(|(z, _)| *z == iana)
            .cloned()
        {
            let rt = runtime.clone();
            let sync_ref = Rc::clone(&clock_sync_state);
            let clk_ref = Rc::clone(&active_clock_tz);
            let pills = Rc::clone(&bar_pill_buttons);
            let zones = Rc::clone(&all_zones);
            let dd = bar_dropdown.clone();
            let guard = Rc::clone(&updating_ui);
            let st_lbl = tz_status_lbl.clone();
            let refresh = Rc::clone(&refresh_previews);
            btn.connect_clicked(move |_| {
                *clk_ref.borrow_mut() = iana.to_string();
                guard.set(true);
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == iana);
                }
                if let Some(pos) = zones.iter().position(|z| z == iana) {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(iana.to_string()));
                    refresh();
                    let label = localized_timezone_label(iana, loc);
                    st_lbl.set_text(&match loc {
                        UiLocale::ZhCn => format!("状态栏时钟已即时切换为：{label}。"),
                        UiLocale::EnUs => format!("Status bar clock updated live to {label}."),
                    });
                }
            });
        }
    }

    // Wire Status-Bar Clock full dropdown (instant apply)
    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let pills = Rc::clone(&bar_pill_buttons);
        let zones = Rc::clone(&all_zones);
        let guard = Rc::clone(&updating_ui);
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        bar_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *clk_ref.borrow_mut() = tz.clone();
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == tz.as_str());
                }
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(tz.clone()));
                    refresh();
                    let label = localized_timezone_label(tz, loc);
                    st_lbl.set_text(&match loc {
                        UiLocale::ZhCn => format!("状态栏时钟已即时切换为：{label}。"),
                        UiLocale::EnUs => format!("Status bar clock updated live to {label}."),
                    });
                }
            }
        });
    }

    tz_card
}

fn is_supported_greeter_image_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

fn resolve_active_greeter_wallpaper_image(
    state: &WallpaperStateFile,
    library_items: &[WallpaperItem],
) -> Option<PathBuf> {
    let sel = state.selection.as_ref()?;
    let raw_path = sel.path.trim();
    if !raw_path.is_empty() {
        let direct = Path::new(raw_path);
        if is_supported_greeter_image_file(direct) {
            return Some(direct.to_path_buf());
        }
    }

    if let Some(item) = library_items.iter().find(|item| {
        (!raw_path.is_empty() && item.canonical_key == raw_path)
            || (!raw_path.is_empty() && item.media_path == Path::new(raw_path))
    }) && let Some(preview) = item.effective_preview_image()
        && is_supported_greeter_image_file(preview)
    {
        return Some(preview.to_path_buf());
    }

    if let Some(ref fb) = sel.fallback {
        let fb_path = Path::new(fb.trim());
        if is_supported_greeter_image_file(fb_path) {
            return Some(fb_path.to_path_buf());
        }
    }

    if !raw_path.is_empty() {
        let dir = Path::new(raw_path);
        if dir.is_dir() {
            let project_json = dir.join("project.json");
            if let Ok(raw_json) = std::fs::read_to_string(&project_json)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(
                    raw_json.strip_prefix('\u{feff}').unwrap_or(&raw_json),
                )
                && let Some(prev_rel) = val.get("preview").and_then(|v| v.as_str())
            {
                let rel = Path::new(prev_rel.trim());
                if !rel.is_absolute()
                    && !rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    let cand = dir.join(rel);
                    if is_supported_greeter_image_file(&cand) {
                        return Some(cand);
                    }
                }
            }
            for fallback_name in ["preview.jpg", "preview.png", "preview.webp", "preview.jpeg"] {
                let cand = dir.join(fallback_name);
                if is_supported_greeter_image_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    None
}

fn format_shell_display_label(shell_path: &str) -> String {
    let base = Path::new(shell_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(shell_path);
    match base {
        "fish" => format!("Fish ({shell_path})"),
        "bash" => format!("Bash ({shell_path})"),
        "zsh" => format!("Zsh ({shell_path})"),
        _ => shell_path.to_string(),
    }
}

fn build_user_account_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    scroller: &gtk4::ScrolledWindow,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "账户、登录终端与登录界面壁纸",
            "User Account, Login Shell & Greeter Wallpaper",
        ),
        Some(tr(
            loc,
            "查看当前账户身份与用户组权限，切换默认登录终端，并将桌面壁纸或本地图片一键同步至 greetd 登录界面。",
            "Inspect current user identity and group memberships, switch your default login shell, and sync wallpaper to the greetd login screen.",
        )),
    );
    coord.register_card("appearance-user-account", scroller, &card);

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let role_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading...")));
    role_badge.add_css_class("nyx-badge");
    actions.append(&role_badge);

    // 1. Account identity & groups subcard
    let id_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    id_pane.add_css_class("nyx-subcard");

    let id_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_cell = |cap_txt: &str| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nyx-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some("…"));
        val.add_css_class("nyx-metric-sm");
        val.add_css_class("nyx-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 28);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (user_cell, user_val_lbl) = make_cell(tr(loc, "当前账户", "Username"));
    let (uid_cell, uid_val_lbl) = make_cell(tr(loc, "用户 UID", "User UID"));
    let (shell_cell, shell_val_lbl) = make_cell(tr(loc, "当前登录终端", "Current Login Shell"));
    id_grid.attach(&user_cell, 0, 0, 1, 1);
    id_grid.attach(&uid_cell, 1, 0, 1, 1);
    id_grid.attach(&shell_cell, 2, 0, 1, 1);
    id_pane.append(&id_grid);

    let groups_hdr = gtk4::Label::new(Some(tr(loc, "所属用户组：", "Group Memberships:")));
    groups_hdr.add_css_class("nyx-caption");
    groups_hdr.set_halign(gtk4::Align::Start);

    let groups_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(2)
        .max_children_per_line(10)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let groups_row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    groups_row.append(&groups_hdr);
    groups_row.append(&groups_flow);
    id_pane.append(&groups_row);
    body.append(&id_pane);

    // 2. Login Shell Switcher subcard
    let shell_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    shell_pane.add_css_class("nyx-subcard");

    let shell_title = gtk4::Label::new(Some(tr(loc, "默认登录终端切换", "Default Login Shell")));
    shell_title.add_css_class("nyx-nav-title");
    shell_title.set_halign(gtk4::Align::Start);
    let shell_sub = gtk4::Label::new(Some(tr(
        loc,
        "从 /etc/shells 已注册的合法终端中选择 Fish、Bash 或 Zsh，修改后将在下次登录会话生效。",
        "Choose Fish, Bash, Zsh, or any shell listed in /etc/shells; takes effect on your next login session.",
    )));
    shell_sub.add_css_class("nyx-caption");
    shell_sub.set_halign(gtk4::Align::Start);
    shell_sub.set_xalign(0.0);
    shell_sub.set_wrap(true);
    shell_pane.append(&shell_title);
    shell_pane.append(&shell_sub);

    let shell_ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    shell_ctrl_row.set_hexpand(true);

    let shell_dropdown = gtk4::DropDown::from_strings(&["/bin/bash"]);
    shell_dropdown.add_css_class("nyx-user-content");
    shell_dropdown.set_hexpand(true);
    shell_dropdown.set_sensitive(false);
    set_pointer(&shell_dropdown);
    shell_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择目标登录终端路径",
        "Select target login shell executable",
    )));

    let apply_shell_btn =
        gtk4::Button::with_label(tr(loc, "应用登录终端", "Apply Login Shell"));
    apply_shell_btn.add_css_class("nyx-action-primary");
    apply_shell_btn.set_sensitive(false);
    set_pointer(&apply_shell_btn);
    if runtime.read_only_mode {
        apply_shell_btn.set_tooltip_text(Some(ro_tip));
    } else {
        apply_shell_btn.set_tooltip_text(Some(tr(
            loc,
            "通过 Polkit 鉴权更新用户默认登录终端",
            "Update your login shell via Polkit authentication",
        )));
    }

    shell_ctrl_row.append(&shell_dropdown);
    shell_ctrl_row.append(&apply_shell_btn);
    shell_pane.append(&shell_ctrl_row);
    body.append(&shell_pane);

    // 3. One-Click `greetd` Greeter Wallpaper Sync subcard
    let greeter_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    greeter_pane.add_css_class("nyx-subcard");

    let greeter_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let greeter_title = gtk4::Label::new(Some(tr(
        loc,
        "greetd 登录界面壁纸同步",
        "greetd Login Screen Wallpaper Sync",
    )));
    greeter_title.add_css_class("nyx-nav-title");
    greeter_title.set_halign(gtk4::Align::Start);
    greeter_title.set_hexpand(true);

    let greetd_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking...")));
    greetd_badge.add_css_class("nyx-badge");
    let greeter_bg_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking...")));
    greeter_bg_badge.add_css_class("nyx-badge");

    greeter_hdr.append(&greeter_title);
    greeter_hdr.append(&greetd_badge);
    greeter_hdr.append(&greeter_bg_badge);

    let greeter_sub = gtk4::Label::new(Some(tr(
        loc,
        "将当前桌面静态壁纸（或工坊静态预览图）或自选 PNG / JPG / WEBP 图片复制到 /usr/share/backgrounds/selandia-greeter-bg.jpg，供登录器开机读取。",
        "Copy your active desktop wallpaper (or static preview) or a chosen PNG / JPG / WEBP image to /usr/share/backgrounds/selandia-greeter-bg.jpg for greetd.",
    )));
    greeter_sub.add_css_class("nyx-caption");
    greeter_sub.set_halign(gtk4::Align::Start);
    greeter_sub.set_xalign(0.0);
    greeter_sub.set_wrap(true);

    let greeter_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sync_wp_btn = gtk4::Button::with_label(tr(
        loc,
        "同步当前壁纸到登录界面",
        "Sync Current Wallpaper to Login Screen",
    ));
    sync_wp_btn.add_css_class("nyx-action-primary");
    set_pointer(&sync_wp_btn);

    let pick_wp_btn = gtk4::Button::with_label(tr(
        loc,
        "选择图片作为登录壁纸",
        "Choose Image for Login Screen",
    ));
    pick_wp_btn.add_css_class("nyx-pill-btn");
    set_pointer(&pick_wp_btn);

    if runtime.read_only_mode {
        sync_wp_btn.set_sensitive(false);
        pick_wp_btn.set_sensitive(false);
        sync_wp_btn.set_tooltip_text(Some(ro_tip));
        pick_wp_btn.set_tooltip_text(Some(ro_tip));
    } else {
        sync_wp_btn.set_tooltip_text(Some(tr(
            loc,
            "自动读取当前桌面壁纸或工坊静态预览图并同步至登录界面",
            "Resolve active wallpaper image or static preview and sync to greetd",
        )));
        pick_wp_btn.set_tooltip_text(Some(tr(
            loc,
            "从本地文件选择 PNG / JPG / WEBP 图片作为登录壁纸",
            "Pick a PNG, JPG, or WEBP image file for the login screen",
        )));
    }

    greeter_btn_row.append(&sync_wp_btn);
    greeter_btn_row.append(&pick_wp_btn);
    greeter_pane.append(&greeter_hdr);
    greeter_pane.append(&greeter_sub);
    greeter_pane.append(&greeter_btn_row);
    body.append(&greeter_pane);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改登录终端或同步登录界面壁纸将弹出 Polkit 管理员鉴权窗口。",
        "Changing your login shell or syncing greeter wallpaper requests Polkit authentication.",
    )));
    status_lbl.add_css_class("nyx-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let account_username: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let available_shell_paths: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

    let apply_account_info: Rc<dyn Fn(&UserAccountInfo)> = {
        let r_badge = role_badge;
        let u_lbl = user_val_lbl;
        let uid_lbl = uid_val_lbl;
        let sh_lbl = shell_val_lbl;
        let g_flow = groups_flow;
        let sh_dd = shell_dropdown.clone();
        let sh_btn = apply_shell_btn.clone();
        let gd_badge = greetd_badge;
        let bg_badge = greeter_bg_badge;
        let uname_ref = Rc::clone(&account_username);
        let shells_ref = Rc::clone(&available_shell_paths);
        let ro = runtime.read_only_mode;

        Rc::new(move |info: &UserAccountInfo| {
            *uname_ref.borrow_mut() = info.username.clone();
            *shells_ref.borrow_mut() = info.available_shells.clone();

            if info.is_admin_wheel {
                set_badge_state(
                    &r_badge,
                    BadgeKind::Accent,
                    tr(loc, "管理员权限", "Administrator"),
                );
            } else {
                set_badge_state(
                    &r_badge,
                    BadgeKind::Neutral,
                    tr(loc, "标准账户", "Standard User"),
                );
            }

            let user_disp = if !info.real_name.trim().is_empty() && info.real_name != info.username
            {
                format!("{} ({})", info.username, info.real_name)
            } else {
                info.username.clone()
            };
            u_lbl.set_text(&user_disp);
            u_lbl.set_tooltip_text(Some(&user_disp));
            uid_lbl.set_text(&info.uid.to_string());
            sh_lbl.set_text(&info.login_shell);
            sh_lbl.set_tooltip_text(Some(&info.login_shell));

            clear_box_children_flow(&g_flow);
            if info.groups.is_empty() {
                let empty_g = gtk4::Label::new(Some(tr(loc, "无附加组信息", "No groups")));
                empty_g.add_css_class("nyx-caption");
                g_flow.insert(&empty_g, -1);
            } else {
                for g in &info.groups {
                    let chip = gtk4::Label::new(Some(g));
                    chip.add_css_class("nyx-badge");
                    if g == "wheel" || g == "sudo" {
                        chip.add_css_class("nyx-badge-accent");
                    }
                    chip.add_css_class("nyx-user-content");
                    g_flow.insert(&chip, -1);
                }
            }
            let mut f_idx = 0;
            while let Some(child) = g_flow.child_at_index(f_idx) {
                child.set_focusable(false);
                f_idx += 1;
            }

            if info.available_shells.is_empty() {
                let empty_model = gtk4::StringList::new(&[info.login_shell.as_str()]);
                sh_dd.set_model(Some(&empty_model));
                sh_dd.set_selected(0);
                sh_dd.set_sensitive(false);
                sh_btn.set_sensitive(false);
            } else {
                let labels: Vec<String> = info
                    .available_shells
                    .iter()
                    .map(|p| format_shell_display_label(p))
                    .collect();
                let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                let model = gtk4::StringList::new(&label_refs);
                sh_dd.set_model(Some(&model));
                if let Some(pos) = info
                    .available_shells
                    .iter()
                    .position(|s| s == &info.login_shell)
                {
                    sh_dd.set_selected(pos as u32);
                } else {
                    sh_dd.set_selected(0);
                }
                sh_dd.set_sensitive(!ro);
                sh_btn.set_sensitive(!ro && !info.username.trim().is_empty());
            }

            if info.greetd_installed {
                set_badge_state(
                    &gd_badge,
                    BadgeKind::Ok,
                    tr(loc, "greetd 已配置", "greetd Configured"),
                );
            } else {
                set_badge_state(
                    &gd_badge,
                    BadgeKind::Neutral,
                    tr(loc, "未检测到 greetd", "greetd Not Found"),
                );
            }

            if info.greeter_bg_synced {
                set_badge_state(
                    &bg_badge,
                    BadgeKind::Ok,
                    tr(loc, "已同步登录壁纸", "Greeter Wallpaper Synced"),
                );
                bg_badge.set_tooltip_text(Some("/usr/share/backgrounds/selandia-greeter-bg.jpg"));
            } else {
                set_badge_state(
                    &bg_badge,
                    BadgeKind::Neutral,
                    tr(loc, "未同步登录壁纸", "No Greeter Wallpaper"),
                );
                bg_badge.set_tooltip_text(Some(tr(
                    loc,
                    "尚未创建 /usr/share/backgrounds/selandia-greeter-bg.jpg",
                    "/usr/share/backgrounds/selandia-greeter-bg.jpg has not been created yet",
                )));
            }
        })
    };

    let refresh_account: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let applier = Rc::clone(&apply_account_info);
        Rc::new(move || {
            let applier_done = Rc::clone(&applier);
            coord_c.spawn_scoped(&rt, probe_user_account_info(), move |info| {
                applier_done(&info);
            });
        })
    };
    refresh_account();

    // Wire Apply Login Shell button
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let uname_ref = Rc::clone(&account_username);
        let shells_ref = Rc::clone(&available_shell_paths);
        let dd_w = shell_dropdown;
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(&apply_account_info);

        apply_shell_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let username = uname_ref.borrow().clone();
            let shell_path = {
                let list = shells_ref.borrow();
                list.get(dd_w.selected() as usize).cloned()
            };
            let Some(target_shell) = shell_path else {
                return;
            };
            if username.trim().is_empty() {
                return;
            }

            btn.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并更改默认登录终端…",
                "Requesting Polkit authentication to update login shell...",
            ));

            let btn_done = btn.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let applier_done = Rc::clone(&applier);
            let shell_disp = target_shell.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = set_user_login_shell_via_polkit(&username, &target_shell)
                        .await
                        .map_err(|e| (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string()));
                    let info = probe_user_account_info().await;
                    (res, info)
                },
                move |(res, info)| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    applier_done(&info);
                    match res {
                        Ok(()) => {
                            st_done.remove_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已将登录终端更改为 {shell_disp}，下次登录生效。")
                                }
                                UiLocale::EnUs => {
                                    format!("Login shell changed to {shell_disp}; takes effect on next login.")
                                }
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，登录终端保持不变。",
                                "Polkit authorization cancelled; login shell unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("更改登录终端失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating login shell: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Shared greeter wallpaper sync dispatcher
    let dispatch_greeter_sync: Rc<dyn Fn(PathBuf, gtk4::Button)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(&apply_account_info);

        Rc::new(move |img_path: PathBuf, btn: gtk4::Button| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并同步登录界面壁纸…",
                "Requesting Polkit authentication to sync greeter wallpaper...",
            ));

            let btn_done = btn.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let applier_done = Rc::clone(&applier);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = sync_wallpaper_to_greeter_via_polkit(&img_path)
                        .await
                        .map_err(|e| (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string()));
                    let info = probe_user_account_info().await;
                    (res, info)
                },
                move |(res, info)| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    applier_done(&info);
                    match res {
                        Ok(target) => {
                            st_done.remove_css_class("error");
                            let target_str = target.display();
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已成功将壁纸同步至 {target_str}")
                                }
                                UiLocale::EnUs => {
                                    format!("Synced greeter wallpaper to {target_str}")
                                }
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，登录界面壁纸未更改。",
                                "Polkit authorization cancelled; greeter wallpaper unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("同步登录壁纸失败：{err}"),
                                UiLocale::EnUs => format!("Failed syncing greeter wallpaper: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    // Button 1: Sync Current Wallpaper to Login Screen
    {
        let lib_items = initial.wallpaper_library.items.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        sync_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let live_wp_state = WallpaperStateFile::load_default();
            if let Some(img_path) = resolve_active_greeter_wallpaper_image(&live_wp_state, &lib_items) {
                sync_fn(img_path, btn.clone());
            } else {
                st_lbl.remove_css_class("error");
                let msg = tr(
                    loc,
                    "当前壁纸没有可用的 PNG / JPG / WEBP 静态图片或预览图，请点击右侧“选择图片作为登录壁纸”。",
                    "Active wallpaper has no static PNG / JPG / WEBP image or preview; please choose an image manually.",
                );
                st_lbl.set_text(msg);
                coord_c.toast(msg);
            }
        });
    }

    // Button 2: Choose Image for Login Screen (`gtk4::FileDialog`)
    {
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        pick_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(
                loc,
                "登录壁纸图片 (PNG / JPG / WEBP)",
                "Greeter Wallpaper Images (PNG / JPG / WEBP)",
            )));
            for pat in [
                "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "选择图片作为登录壁纸",
                    "Choose Image for Login Screen",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let btn_c = btn.clone();
            let sync_done = Rc::clone(&sync_fn);
            dialog.open(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    sync_done(path, btn_c);
                }
            });
        });
    }

    card
}

fn clear_box_children_flow(flow: &gtk4::FlowBox) {
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::{ColorMode, EyeCareMode, find_preset};

    #[test]
    fn format_geometry_badge_and_live_clock_preview_work_cleanly() {
        let resolved = find_preset("nyx_architectural")
            .unwrap()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let badge_zh = format_geometry_badge(&resolved, UiLocale::ZhCn);
        let badge_en = format_geometry_badge(&resolved, UiLocale::EnUs);
        assert_eq!(badge_zh, "侧栏 48px · 窗口 12px · 卡片 6px");
        assert_eq!(badge_en, "Rail 48px · Window 12px · Card 6px");

        let clk_zh = format_live_clock_preview("Asia/Shanghai", UiLocale::ZhCn);
        let clk_en = format_live_clock_preview("UTC", UiLocale::EnUs);
        assert!(!clk_zh.trim().is_empty());
        assert!(!clk_en.trim().is_empty());
    }

    #[test]
    fn system_identity_ui_copy_passes_strict_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            for s in [
                tr(loc, "系统身份、主机名与时间同步", "System Identity, Hostname & Time Sync"),
                tr(
                    loc,
                    "查看操作系统与内核架构标识、配置系统主机名与网络自动校时，并独立控制全局与状态栏时钟时区。",
                    "Inspect OS and kernel identity, configure hostname and network time sync, and independently manage OS and status bar timezones.",
                ),
                tr(loc, "操作系统", "Operating System"),
                tr(loc, "内核版本", "Kernel Release"),
                tr(loc, "系统架构", "Architecture"),
                tr(loc, "系统区域设置", "System Locale"),
                tr(loc, "系统主机名：", "System Hostname:"),
                tr(
                    loc,
                    "输入主机名（仅限字母、数字与连字符）",
                    "Enter hostname (letters, digits, hyphens)",
                ),
                tr(loc, "应用主机名", "Apply Hostname"),
                tr(loc, "网络自动校时 (NTP)", "Network Time Sync (NTP)"),
                tr(
                    loc,
                    "开启后系统将自动与网络时间服务器同步校准时钟",
                    "Automatically synchronize the OS clock with network time servers",
                ),
                tr(loc, "已同步", "Synchronized"),
                tr(loc, "已开启", "Enabled"),
                tr(loc, "已关闭", "Disabled"),
                tr(loc, "不可用", "Unavailable"),
                tr(loc, "更改系统主机名", "Change System Hostname"),
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                tr(loc, "系统主机名已更新生效。", "System hostname updated."),
                tr(
                    loc,
                    "已开启系统网络自动校时。",
                    "Enabled system network time synchronization.",
                ),
                tr(
                    loc,
                    "已关闭系统网络自动校时。",
                    "Disabled system network time synchronization.",
                ),
                tr(
                    loc,
                    "账户、登录终端与登录界面壁纸",
                    "User Account, Login Shell & Greeter Wallpaper",
                ),
                tr(
                    loc,
                    "查看当前账户身份与用户组权限，切换默认登录终端，并将桌面壁纸或本地图片一键同步至 greetd 登录界面。",
                    "Inspect current user identity and group memberships, switch your default login shell, and sync wallpaper to the greetd login screen.",
                ),
                tr(loc, "当前账户", "Username"),
                tr(loc, "用户 UID", "User UID"),
                tr(loc, "当前登录终端", "Current Login Shell"),
                tr(loc, "所属用户组：", "Group Memberships:"),
                tr(loc, "默认登录终端切换", "Default Login Shell"),
                tr(
                    loc,
                    "从 /etc/shells 已注册的合法终端中选择 Fish、Bash 或 Zsh，修改后将在下次登录会话生效。",
                    "Choose Fish, Bash, Zsh, or any shell listed in /etc/shells; takes effect on your next login session.",
                ),
                tr(loc, "应用登录终端", "Apply Login Shell"),
                tr(
                    loc,
                    "greetd 登录界面壁纸同步",
                    "greetd Login Screen Wallpaper Sync",
                ),
                tr(
                    loc,
                    "将当前桌面静态壁纸（或工坊静态预览图）或自选 PNG / JPG / WEBP 图片复制到 /usr/share/backgrounds/selandia-greeter-bg.jpg，供登录器开机读取。",
                    "Copy your active desktop wallpaper (or static preview) or a chosen PNG / JPG / WEBP image to /usr/share/backgrounds/selandia-greeter-bg.jpg for greetd.",
                ),
                tr(
                    loc,
                    "同步当前壁纸到登录界面",
                    "Sync Current Wallpaper to Login Screen",
                ),
                tr(
                    loc,
                    "选择图片作为登录壁纸",
                    "Choose Image for Login Screen",
                ),
                tr(
                    loc,
                    "当前壁纸没有可用的 PNG / JPG / WEBP 静态图片或预览图，请点击右侧“选择图片作为登录壁纸”。",
                    "Active wallpaper has no static PNG / JPG / WEBP image or preview; please choose an image manually.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(d_loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
        }
    }

    #[test]
    fn resolve_active_greeter_wallpaper_image_handles_static_preview_and_missing_cases() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tmp = std::env::temp_dir().join(format!(
            "selandia-greeter-wp-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(tmp.join("workshop/123")).unwrap();

        let direct_png = tmp.join("backdrop.png");
        std::fs::write(&direct_png, b"png").unwrap();
        let preview_jpg = tmp.join("workshop/123/preview.jpg");
        std::fs::write(&preview_jpg, b"jpg").unwrap();
        let video_mp4 = tmp.join("workshop/123/scene.mp4");
        std::fs::write(&video_mp4, b"mp4").unwrap();
        std::fs::write(
            tmp.join("workshop/123/project.json"),
            r#"{"title":"Test","type":"video","file":"scene.mp4","preview":"preview.jpg"}"#,
        )
        .unwrap();

        let st_direct = WallpaperStateFile {
            selection: Some(selandia_sys::WallpaperSelectionEntry {
                path: direct_png.display().to_string(),
                mode: "static".into(),
                fallback: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            resolve_active_greeter_wallpaper_image(&st_direct, &[]),
            Some(direct_png)
        );

        let st_workshop = WallpaperStateFile {
            selection: Some(selandia_sys::WallpaperSelectionEntry {
                path: tmp.join("workshop/123").display().to_string(),
                mode: "video".into(),
                fallback: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            resolve_active_greeter_wallpaper_image(&st_workshop, &[]),
            Some(preview_jpg.clone())
        );

        let st_video_with_fb = WallpaperStateFile {
            selection: Some(selandia_sys::WallpaperSelectionEntry {
                path: video_mp4.display().to_string(),
                mode: "video".into(),
                fallback: Some(preview_jpg.display().to_string()),
            }),
            ..Default::default()
        };
        assert_eq!(
            resolve_active_greeter_wallpaper_image(&st_video_with_fb, &[]),
            Some(preview_jpg)
        );

        let st_missing = WallpaperStateFile {
            selection: Some(selandia_sys::WallpaperSelectionEntry {
                path: video_mp4.display().to_string(),
                mode: "video".into(),
                fallback: None,
            }),
            ..Default::default()
        };
        assert_eq!(resolve_active_greeter_wallpaper_image(&st_missing, &[]), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
