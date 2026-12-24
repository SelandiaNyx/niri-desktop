//! Card `"appearance-presets"`: polarity pills, 3-level Eye Care, opacity & font-scale sliders
//! with weak-guarded 150ms debounce timers, live typography preview strip, and the 19 WCAG AAA
//! color preset grid.
//!
//! - **Owns**: [`build_presets_card`].
//! - **Does NOT own**: Structural geometry archetypes (`archetypes_card.rs`) or Cairo rendering
//!   (`cairo_draw.rs`).
//! - **Lifecycle safety**: Both 150ms slider debounce timers capture `sc.downgrade()` so they
//!   never dispatch stale `sync_theme_change` calls after Studio rebuild or close, and inputs pass
//!   through [`super::clamp_slider_pct`] to guard non-finite values.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{ColorMode, EyeCareMode, ResolvedTheme, all_presets, tr};
use niridesk_ipc::UiLocale;

use super::super::AppearanceSyncHooks;
use super::cairo_draw::draw_palette_strip;
use super::clamp_slider_pct;
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_list, build_list_row, build_section_card,
    build_segmented, build_tile_grid, configure_ellipsize, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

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

/// Build Card `"appearance-presets"` with polarity, eye care, opacity/scale sliders, live
/// typography preview, and the responsive grid of all 19 WCAG AAA presets.
pub(in crate::domains::appearance) fn build_presets_card(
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
        tr(loc, "十九款主题预设与实时排版预览", "19 WCAG AAA Presets & Live Typography Preview"),
        Some(tr(
            loc,
            "提供 19 款高对比度预设主题（含暮岚星蓝哑光主题），支持明暗极性、护眼色温、表面透明度、全局字号缩放与实时层级预览。",
            "Choose from 19 WCAG AAA theme presets (including Dusk Material) with dark/light polarity, eye comfort, surface opacity, typography scaling, and live elevation preview.",
        )),
    );

    let wcag_badge = gtk4::Label::new(Some(&super::super::format_wcag_contrast_badge(
        init_contrast,
        loc,
    )));
    wcag_badge.add_css_class("nd-badge");
    wcag_badge.add_css_class(if init_contrast >= 4.5 {
        "nd-badge-ok"
    } else {
        "nd-badge-warn"
    });
    preset_actions.append(&wcag_badge);

    // Borderless `.nd-list` for Polarity, Eye Care, and Surface Opacity / Font Scale
    let controls_list = build_list();

    let mode_row = build_list_row(None, tr(loc, "明暗极性", "Color Mode"), None, false);
    let mode_opts: [(ColorMode, &str, Option<&str>); 2] = [
        (ColorMode::Dark, ColorMode::Dark.label(loc), None),
        (ColorMode::Light, ColorMode::Light.label(loc), None),
    ];
    let mode_seg = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        build_segmented(&mode_opts, init_cfg.mode, move |mode| {
            rt.theme_state.borrow_mut().mode = mode;
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        })
    };
    mode_row.trailing.append(&mode_seg.container);
    controls_list.append(&mode_row.root);

    let eye_row = build_list_row(None, tr(loc, "护眼色调", "Eye Care"), None, false);
    let eye_opts: [(EyeCareMode, &str, Option<&str>); 3] = [
        (EyeCareMode::Standard, EyeCareMode::Standard.label(loc), None),
        (EyeCareMode::Comfort, EyeCareMode::Comfort.label(loc), None),
        (EyeCareMode::NightWarm, EyeCareMode::NightWarm.label(loc), None),
    ];
    let eye_seg = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        build_segmented(&eye_opts, init_cfg.eye_care, move |ec| {
            rt.theme_state.borrow_mut().eye_care = ec;
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        })
    };
    eye_row.trailing.append(&eye_seg.container);
    controls_list.append(&eye_row.root);

    let sliders_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    sliders_row.add_css_class("nd-row");
    sliders_row.set_hexpand(true);

    let init_op_pct = (init_cfg
        .opacity_override
        .unwrap_or(init_cfg.resolved.elevation.studio_opacity)
        * 100.0)
        .round();
    let op_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    op_box.set_hexpand(true);
    let op_lbl = gtk4::Label::new(Some(tr(loc, "面板不透明度", "Surface Opacity")));
    op_lbl.add_css_class("nd-caption");
    let op_adj = gtk4::Adjustment::new(f64::from(init_op_pct), 65.0, 100.0, 1.0, 5.0, 0.0);
    let op_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&op_adj));
    op_scale.add_css_class("nd-tactile-slider");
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
    op_val_lbl.add_css_class("nd-metric-sm");
    op_val_lbl.add_css_class("nd-tabular");
    op_val_lbl.set_width_chars(4);
    op_val_lbl.set_xalign(1.0);
    op_box.append(&op_lbl);
    op_box.append(&op_scale);
    op_box.append(&op_val_lbl);

    let init_fs_pct = (init_cfg.font_scale * 100.0).round();
    let fs_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    fs_box.set_hexpand(true);
    let fs_lbl = gtk4::Label::new(Some(tr(loc, "界面字号缩放", "Font Scale")));
    fs_lbl.add_css_class("nd-caption");
    let fs_adj = gtk4::Adjustment::new(f64::from(init_fs_pct), 85.0, 135.0, 5.0, 10.0, 0.0);
    let fs_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&fs_adj));
    fs_scale.add_css_class("nd-tactile-slider");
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
    fs_val_lbl.add_css_class("nd-metric-sm");
    fs_val_lbl.add_css_class("nd-tabular");
    fs_val_lbl.set_width_chars(4);
    fs_val_lbl.set_xalign(1.0);
    fs_box.append(&fs_lbl);
    fs_box.append(&fs_scale);
    fs_box.append(&fs_val_lbl);

    sliders_row.append(&op_box);
    sliders_row.append(&fs_box);
    controls_list.append(&sliders_row);
    preset_body.append(&controls_list);

    // Live Typography, Action & Surface Elevation Preview Strip (single borderless `.nd-inset`)
    let preview_outer = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    preview_outer.add_css_class("nd-inset");
    let prev_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(
        loc,
        "实时排版与层级预览",
        "LIVE TYPOGRAPHY & ELEVATION PREVIEW",
    )));
    prev_title.add_css_class("nd-overline");
    prev_title.set_halign(gtk4::Align::Start);
    prev_title.set_hexpand(true);
    let prev_meta = gtk4::Label::new(Some(&format_preview_meta(&init_cfg)));
    prev_meta.add_css_class("nd-badge");
    prev_meta.add_css_class("nd-tabular");
    prev_hdr_row.append(&prev_title);
    prev_hdr_row.append(&prev_meta);

    let prev_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let prev_text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    prev_text_col.set_hexpand(true);
    let prev_headline = gtk4::Label::new(Some(tr(
        loc,
        "桌面空间设计系统与等宽数字样本",
        "Spatial Surface Design & Tabular Readout",
    )));
    prev_headline.add_css_class("nd-row-title");
    prev_headline.set_halign(gtk4::Align::Start);
    let prev_body = gtk4::Label::new(Some(tr(
        loc,
        "正文层级在低、卡片、高浮层三阶表面保持清晰对比度。",
        "Body copy maintains crisp readability across low, card, and elevated surfaces.",
    )));
    prev_body.add_css_class("nd-caption");
    prev_body.set_halign(gtk4::Align::Start);
    prev_body.set_wrap(true);
    prev_body.set_xalign(0.0);
    let prev_mono = gtk4::Label::new(Some("3840x2160 @ 160Hz · 01:23:45 · WCAG AAA"));
    prev_mono.add_css_class("nd-metric-sm");
    prev_mono.set_halign(gtk4::Align::Start);
    prev_text_col.append(&prev_headline);
    prev_text_col.append(&prev_body);
    prev_text_col.append(&prev_mono);

    let prev_samples_col = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    prev_samples_col.set_valign(gtk4::Align::Center);
    let prev_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    prev_btn_row.set_halign(gtk4::Align::End);
    let prev_primary = gtk4::Label::new(Some(tr(loc, "主操作", "Primary")));
    prev_primary.add_css_class("nd-action-primary");
    prev_primary.set_can_target(false);
    let prev_danger = gtk4::Label::new(Some(tr(loc, "危险操作", "Danger")));
    prev_danger.add_css_class("nd-action-danger");
    prev_danger.set_can_target(false);
    prev_btn_row.append(&prev_primary);
    prev_btn_row.append(&prev_danger);

    let prev_badge_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    prev_badge_row.set_halign(gtk4::Align::End);
    let prev_ok = gtk4::Label::new(Some(tr(loc, "正常", "Healthy")));
    prev_ok.add_css_class("nd-badge");
    prev_ok.add_css_class("nd-badge-ok");
    prev_ok.set_can_target(false);
    let prev_warn = gtk4::Label::new(Some(tr(loc, "警告", "Warning")));
    prev_warn.add_css_class("nd-badge");
    prev_warn.add_css_class("nd-badge-warn");
    prev_warn.set_can_target(false);
    let prev_err = gtk4::Label::new(Some(tr(loc, "异常", "Error")));
    prev_err.add_css_class("nd-badge");
    prev_err.add_css_class("nd-badge-err");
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

    // Responsive 4-Column Tile Grid of ALL 19 Curated WCAG AAA Presets
    let preset_grid = build_tile_grid(4);

    type PresetButtonItem = (
        &'static str,
        gtk4::Button,
        gtk4::DrawingArea,
        Rc<RefCell<ResolvedTheme>>,
    );
    let preset_buttons: Rc<RefCell<Vec<PresetButtonItem>>> = Rc::new(RefCell::new(Vec::new()));

    for preset in all_presets() {
        let p_btn = gtk4::Button::new();
        p_btn.add_css_class("nd-preset-card");
        if preset.id == init_cfg.preset_id {
            p_btn.add_css_class("selected");
        }
        p_btn.set_tooltip_text(Some(preset.tagline(loc)));
        set_pointer(&p_btn);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        vbox.set_hexpand(true);

        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let p_title = gtk4::Label::new(Some(preset.label(loc)));
        p_title.add_css_class("nd-row-title");
        p_title.set_halign(gtk4::Align::Fill);
        p_title.set_xalign(0.0);
        p_title.set_hexpand(true);
        p_title.set_width_chars(1);
        configure_ellipsize(&p_title, 13);

        let p_tag = gtk4::Label::new(Some(preset.corner_profile.label(loc)));
        p_tag.add_css_class("nd-badge");
        top_row.append(&p_title);
        top_row.append(&p_tag);

        let p_tagline = gtk4::Label::new(Some(preset.tagline(loc)));
        p_tagline.add_css_class("nd-caption");
        p_tagline.set_halign(gtk4::Align::Fill);
        p_tagline.set_xalign(0.0);
        p_tagline.set_hexpand(true);
        p_tagline.set_width_chars(1);
        configure_ellipsize(&p_tagline, 18);

        let swatch_bar = gtk4::DrawingArea::builder()
            .content_width(110)
            .content_height(26)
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

        append_tile_to_grid(&preset_grid, &p_btn, 210);
        preset_buttons
            .borrow_mut()
            .push((preset.id, p_btn, swatch_bar, cached_resolved));
    }

    preset_body.append(&preset_grid);

    // Wire 19 Preset buttons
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
            let pct = clamp_slider_pct(sc.value(), 65.0, 100.0, 95.0);
            val_lbl.set_text(&format!("{pct:.0}%"));
            rt.theme_state.borrow_mut().opacity_override = Some((pct as f32) / 100.0);
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let sc_weak = sc.downgrade();
            let rt_d = rt.clone();
            let coord_d = coord_c.clone();
            let hooks_d = hooks_c.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if sc_weak.upgrade().is_some() && seq_check.get() == seq {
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
            let pct = clamp_slider_pct(sc.value(), 85.0, 135.0, 100.0);
            val_lbl.set_text(&format!("{pct:.0}%"));
            rt.theme_state.borrow_mut().font_scale = (pct as f32) / 100.0;
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let sc_weak = sc.downgrade();
            let rt_d = rt.clone();
            let coord_d = coord_c.clone();
            let hooks_d = hooks_c.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if sc_weak.upgrade().is_some() && seq_check.get() == seq {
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
        let mode_seg_w = mode_seg;
        let eye_seg_w = eye_seg;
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
            wcag_w.set_text(&super::super::format_wcag_contrast_badge(ratio, cfg.locale));
            if ratio >= 4.5 {
                wcag_w.add_css_class("nd-badge-ok");
                wcag_w.remove_css_class("nd-badge-warn");
            } else {
                wcag_w.remove_css_class("nd-badge-ok");
                wcag_w.add_css_class("nd-badge-warn");
            }
            meta_w.set_text(&format_preview_meta(cfg));

            mode_seg_w.set_active(cfg.mode);
            eye_seg_w.set_active(cfg.eye_care);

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
                    && let Some(preset) = niridesk_design::find_preset(pid)
                {
                    *cached.borrow_mut() = preset.resolve(cfg.mode, cfg.eye_care, false);
                    swatch.queue_draw();
                }
            }
        });
    }

    preset_card
}
