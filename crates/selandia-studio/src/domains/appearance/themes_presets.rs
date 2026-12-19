//! Domain 1 Sub-tab 1 (`"themes"`) — Structural Geometry Archetypes (`"appearance-archetypes"`)
//! and 18 WCAG AAA Color Presets, Polarity, Eye Care & Typography Preview (`"appearance-presets"`).
//!
//! - **Owns**:
//!   1. Card `"appearance-archetypes"`: 3 Cairo-rendered structural geometry archetype cards
//!      (`ArchitecturalCrisp`, `SoftTactile`, `TechnicalChamfer`) with live radius readout.
//!   2. Card `"appearance-presets"`: Dark/Light polarity pills, 3-level Eye Care mode, Surface
//!      Opacity (`65%..100%`) and Font Scale (`85%..135%`) sliders, live typography & elevation
//!      preview strip, and the 3x6 grid of all 18 WCAG AAA presets (`selandia_design::all_presets()`).
//! - **Does NOT own**: Dock edge / language / motion toggles (`shell_layout.rs`), system fonts &
//!   icon/cursor themes (`fonts_sync.rs`), or identity/account (`identity_account.rs`).
//! - **Fault-isolation & synchronization**: All state mutations route through [`AppearanceSyncHooks`]
//!   so sibling sub-tabs and header toggles stay synchronized without re-entrant `RefCell` borrows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, Rgb, all_presets, tr};
use selandia_ipc::UiLocale;

use super::AppearanceSyncHooks;
use crate::domains::{
    DomainCoordinator, build_section_card, configure_ellipsize, make_pill_button, set_pill_active,
    set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};
use crate::style::archetype_labels;

pub(super) fn format_geometry_badge(resolved: &ResolvedTheme, locale: UiLocale) -> String {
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

fn format_preview_meta(cfg: &ActiveThemeConfig) -> String {
    let eff_op = cfg
        .opacity_override
        .unwrap_or(cfg.resolved.elevation.studio_opacity)
        * 100.0;
    let eff_fs = cfg.font_scale * 100.0;
    match cfg.locale {
        UiLocale::ZhCn => format!("字号 {eff_fs:.0}% · 不透明度 {eff_op:.0}%"),
        UiLocale::EnUs => format!("Scale {eff_fs:.0}% · Opacity {eff_op:.0}%"),
    }
}

/// Build Card `"appearance-archetypes"` with 3 custom Cairo structural geometry cards.
pub(super) fn build_archetypes_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();

    let (arch_card, arch_actions, arch_body) = build_section_card(
        tr(loc, "桌面几何风格", "Structural Geometry"),
        Some(tr(
            loc,
            "选择侧栏形态、窗口圆角曲率与卡片布局密度，全局界面立即生效。",
            "Select rail geometry, window corner curvature, and card spacing across the desktop.",
        )),
    );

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

    for (profile, btn, _) in arch_buttons.borrow().iter() {
        let prof = *profile;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().corner_override = Some(prof);
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    {
        let readout_w = arch_readout;
        let buttons_ref = Rc::clone(&arch_buttons);
        hooks.register_theme_updater(move |cfg| {
            readout_w.set_text(&format_geometry_badge(&cfg.resolved, cfg.locale));
            for (prof, btn, diag) in buttons_ref.borrow().iter() {
                if *prof == cfg.resolved.corner_profile {
                    btn.add_css_class("selected");
                } else {
                    btn.remove_css_class("selected");
                }
                diag.queue_draw();
            }
        });
    }

    arch_card
}

/// Build Card `"appearance-presets"` with polarity, eye care, opacity/scale sliders, live
/// typography preview, and the 3x6 grid of all 18 WCAG AAA presets.
pub(super) fn build_presets_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();
    let init_contrast = init_cfg
        .resolved
        .roles
        .ink
        .contrast_ratio(init_cfg.resolved.roles.surface_card);

    let (preset_card, preset_actions, preset_body) = build_section_card(
        tr(loc, "十八款主题预设与实时排版预览", "18 WCAG AAA Presets & Live Typography Preview"),
        Some(tr(
            loc,
            "提供 18 款高对比度预设主题，支持明暗极性、护眼色温、表面透明度、全局字号缩放与实时层级预览。",
            "Choose from 18 WCAG AAA theme presets with dark/light polarity, eye comfort, surface opacity, typography scaling, and live elevation preview.",
        )),
    );

    let wcag_badge = gtk4::Label::new(Some(&super::format_wcag_contrast_badge(
        init_contrast,
        loc,
    )));
    wcag_badge.add_css_class("nyx-badge");
    wcag_badge.add_css_class(if init_contrast >= 4.5 {
        "nyx-badge-ok"
    } else {
        "nyx-badge-warn"
    });
    preset_actions.append(&wcag_badge);

    // Row A: Dark/Light Polarity + Eye-Care
    let row_mode_eye = gtk4::FlowBox::builder()
        .min_children_per_line(1)
        .max_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(12)
        .row_spacing(8)
        .homogeneous(false)
        .hexpand(true)
        .build();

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

    row_mode_eye.insert(&mode_box, -1);
    row_mode_eye.insert(&eye_box, -1);
    let mut flow_idx = 0;
    while let Some(child) = row_mode_eye.child_at_index(flow_idx) {
        child.set_focusable(false);
        flow_idx += 1;
    }
    preset_body.append(&row_mode_eye);

    // Row B: Surface Opacity (`65%..100%`) & Font Scale (`85%..135%`) Sliders
    let sliders_grid = gtk4::Grid::builder()
        .column_spacing(16)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let init_op_pct = (init_cfg
        .opacity_override
        .unwrap_or(init_cfg.resolved.elevation.studio_opacity)
        * 100.0)
        .round();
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
    let prev_meta = gtk4::Label::new(Some(&format_preview_meta(&init_cfg)));
    prev_meta.add_css_class("nyx-badge");
    prev_meta.add_css_class("nyx-tabular");
    prev_hdr_row.append(&prev_title);
    prev_hdr_row.append(&prev_meta);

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
        Rc<RefCell<ResolvedTheme>>,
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

    // Wire 18 Preset buttons
    for (pid, btn, _, _) in preset_buttons.borrow().iter() {
        let preset_id = *pid;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.dynamic_palette_active = false;
                guard.corner_override = None;
                guard.opacity_override = None;
            }
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    // Wire Dark / Light Polarity & Eye Care pills
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn_dark.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().mode = ColorMode::Dark;
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn_light.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().mode = ColorMode::Light;
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }
    for (btn, ec) in [
        (&btn_eye_std, EyeCareMode::Standard),
        (&btn_eye_com, EyeCareMode::Comfort),
        (&btn_eye_warm, EyeCareMode::NightWarm),
    ] {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().eye_care = ec;
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    // Wire Opacity & Font Scale sliders (debounced 150ms, bidirectional sync guarded against loops)
    let slider_sync_seq = Rc::new(Cell::new(0_u64));
    let updating_sliders = Rc::new(Cell::new(false));
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let seq_ref = Rc::clone(&slider_sync_seq);
        let guard_ref = Rc::clone(&updating_sliders);
        let val_lbl = op_val_lbl.clone();
        op_scale.connect_value_changed(move |sc| {
            if guard_ref.get() {
                return;
            }
            let pct = sc.value().round().clamp(65.0, 100.0);
            val_lbl.set_text(&format!("{pct:.0}%"));
            rt.theme_state.borrow_mut().opacity_override = Some((pct as f32) / 100.0);
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let rt_d = rt.clone();
            let coord_d = coord_c.clone();
            let hooks_d = hooks_c.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    hooks_d.sync_theme_change(&rt_d, &coord_d, false);
                }
            });
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let seq_ref = Rc::clone(&slider_sync_seq);
        let guard_ref = Rc::clone(&updating_sliders);
        let val_lbl = fs_val_lbl.clone();
        fs_scale.connect_value_changed(move |sc| {
            if guard_ref.get() {
                return;
            }
            let pct = sc.value().round().clamp(85.0, 135.0);
            val_lbl.set_text(&format!("{pct:.0}%"));
            rt.theme_state.borrow_mut().font_scale = (pct as f32) / 100.0;
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let rt_d = rt.clone();
            let coord_d = coord_c.clone();
            let hooks_d = hooks_c.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    hooks_d.sync_theme_change(&rt_d, &coord_d, false);
                }
            });
        });
    }

    // Register UI updater for polarity, eye care, WCAG badge, preview strip, sliders & swatches
    let last_cached_palette = Rc::new(Cell::new((init_cfg.mode, init_cfg.eye_care)));
    {
        let wcag_w = wcag_badge;
        let meta_w = prev_meta;
        let dark_w = btn_dark;
        let light_w = btn_light;
        let eye_std_w = btn_eye_std;
        let eye_com_w = btn_eye_com;
        let eye_warm_w = btn_eye_warm;
        let op_sc_w = op_scale;
        let op_lbl_w = op_val_lbl;
        let fs_sc_w = fs_scale;
        let fs_lbl_w = fs_val_lbl;
        let guard_w = updating_sliders;
        let btns_ref = Rc::clone(&preset_buttons);
        let last_pal = last_cached_palette;

        hooks.register_theme_updater(move |cfg| {
            let ratio = cfg
                .resolved
                .roles
                .ink
                .contrast_ratio(cfg.resolved.roles.surface_card);
            wcag_w.set_text(&super::format_wcag_contrast_badge(ratio, cfg.locale));
            if ratio >= 4.5 {
                wcag_w.add_css_class("nyx-badge-ok");
                wcag_w.remove_css_class("nyx-badge-warn");
            } else {
                wcag_w.remove_css_class("nyx-badge-ok");
                wcag_w.add_css_class("nyx-badge-warn");
            }
            meta_w.set_text(&format_preview_meta(cfg));

            set_pill_active(&dark_w, cfg.mode == ColorMode::Dark);
            set_pill_active(&light_w, cfg.mode == ColorMode::Light);
            set_pill_active(&eye_std_w, cfg.eye_care == EyeCareMode::Standard);
            set_pill_active(&eye_com_w, cfg.eye_care == EyeCareMode::Comfort);
            set_pill_active(&eye_warm_w, cfg.eye_care == EyeCareMode::NightWarm);

            let op_pct = f64::from(
                (cfg.opacity_override
                    .unwrap_or(cfg.resolved.elevation.studio_opacity)
                    * 100.0)
                    .round(),
            );
            let fs_pct = f64::from((cfg.font_scale * 100.0).round());
            guard_w.set(true);
            if (op_sc_w.value() - op_pct).abs() >= 0.5 {
                op_sc_w.set_value(op_pct);
            }
            op_lbl_w.set_text(&format!("{op_pct:.0}%"));
            if (fs_sc_w.value() - fs_pct).abs() >= 0.5 {
                fs_sc_w.set_value(fs_pct);
            }
            fs_lbl_w.set_text(&format!("{fs_pct:.0}%"));
            guard_w.set(false);

            let palette_key = (cfg.mode, cfg.eye_care);
            let palette_dirty = last_pal.get() != palette_key;
            last_pal.set(palette_key);
            for (pid, btn, swatch, cached) in btns_ref.borrow().iter() {
                if !cfg.dynamic_palette_active && *pid == cfg.preset_id {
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
        });
    }

    preset_card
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
    theme: &ResolvedTheme,
) {
    let r = &theme.roles;
    let w = width.max(64.0);
    let h = height.max(24.0);
    let rad = f64::from(theme.geometry.control_radius_px.clamp(2, 8));

    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, rad);
    set_rgb(cr, &r.surface_sunken, 1.0);
    let _ = cr.fill_preserve();
    set_rgb(cr, &r.hairline_strong, 0.85);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let rail_w = (w * 0.19).clamp(16.0, 26.0);
    rounded_rect(cr, 3.0, 3.0, rail_w, h - 6.0, (rad - 1.5).max(1.5));
    set_rgb(cr, &r.surface_low, 1.0);
    let _ = cr.fill();

    rounded_rect(cr, 6.0, 7.0, (rail_w - 6.0).max(6.0), 4.0, 2.0);
    set_rgb(cr, &r.accent, 1.0);
    let _ = cr.fill();

    let card_x = rail_w + 6.0;
    let card_w = (w - card_x - 3.0).max(24.0);
    rounded_rect(cr, card_x, 3.0, card_w, h - 6.0, (rad - 1.5).max(1.5));
    set_rgb(cr, &r.surface_card, 1.0);
    let _ = cr.fill();

    let spine_w = f64::from(theme.geometry.accent_spine_px.max(2));
    rounded_rect(cr, card_x, 5.0, spine_w, h - 10.0, 1.0);
    set_rgb(cr, &r.accent, 0.95);
    let _ = cr.fill();

    let text_x = card_x + spine_w + 5.0;
    let bar_max_w = (card_w - spine_w - 10.0).max(12.0);
    rounded_rect(cr, text_x, 7.5, bar_max_w * 0.56, 3.5, 1.5);
    set_rgb(cr, &r.ink, 0.92);
    let _ = cr.fill();
    rounded_rect(cr, text_x, 14.0, bar_max_w * 0.78, 2.5, 1.2);
    set_rgb(cr, &r.ink_muted, 0.75);
    let _ = cr.fill();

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

#[cfg(test)]
mod tests {
    use super::super::format_wcag_contrast_badge;
    use selandia_ipc::UiLocale;

    #[test]
    fn wcag_tier_badge_reports_aaa_aa_and_low_contrast() {
        assert_eq!(
            format_wcag_contrast_badge(12.4, UiLocale::EnUs),
            "WCAG AAA 12.4:1"
        );
        assert_eq!(
            format_wcag_contrast_badge(5.2, UiLocale::EnUs),
            "WCAG AA 5.2:1"
        );
        assert_eq!(
            format_wcag_contrast_badge(3.1, UiLocale::EnUs),
            "Low Contrast 3.1:1"
        );
        assert_eq!(
            format_wcag_contrast_badge(3.1, UiLocale::ZhCn),
            "对比度偏低 3.1:1"
        );
    }
}
