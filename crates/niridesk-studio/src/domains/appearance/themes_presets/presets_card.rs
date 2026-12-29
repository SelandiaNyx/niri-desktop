//! Card `"appearance-presets"`: polarity pills, 3-level Eye Care, opacity & font-scale sliders
//! with weak-guarded 150ms debounce timers, live typography preview strip, and the 19 WCAG AAA
//! color preset grid.
//!
//! - **Owns**: [`build_presets_card`].
//! - **Does NOT own**: Structural geometry archetypes (`archetypes_card.rs`) or Cairo rendering
//!   (`cairo_draw.rs`).
//! - **Lifecycle safety**: The shared 150ms slider debounce timer stores its `glib::SourceId` in a
//!   tracked slot (cleared before callback dispatch and cancelled on reschedule or card destroy),
//!   and theme-updater closures hold downgraded `WeakRef` handles so they never retain destroyed
//!   widgets or dispatch stale `sync_theme_change` calls after Studio rebuild or close. Slider
//!   inputs route through [`super::clamp_slider_pct`] / [`super::opacity_ratio_from_slider`] /
//!   [`super::font_scale_from_slider`] to guard non-finite values.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{ColorMode, EyeCareMode, all_presets, tr};
use niridesk_ipc::UiLocale;

use super::super::AppearanceSyncHooks;
use super::cairo_draw::draw_palette_strip;
use super::{
    FONT_SCALE_PCT_DEFAULT, FONT_SCALE_PCT_MAX, FONT_SCALE_PCT_MIN, OPACITY_PCT_DEFAULT,
    OPACITY_PCT_MAX, OPACITY_PCT_MIN, clamp_slider_pct, font_scale_from_slider,
    opacity_ratio_from_slider,
};
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_list, build_list_row, build_section_card,
    build_segmented, build_tile_grid, configure_ellipsize, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

fn effective_opacity_pct(cfg: &ActiveThemeConfig) -> f64 {
    let raw = f64::from(
        cfg.opacity_override
            .unwrap_or(cfg.resolved.elevation.studio_opacity)
            * 100.0,
    );
    clamp_slider_pct(raw, OPACITY_PCT_MIN, OPACITY_PCT_MAX, OPACITY_PCT_DEFAULT)
}

fn effective_font_scale_pct(cfg: &ActiveThemeConfig) -> f64 {
    clamp_slider_pct(
        f64::from(cfg.font_scale * 100.0),
        FONT_SCALE_PCT_MIN,
        FONT_SCALE_PCT_MAX,
        FONT_SCALE_PCT_DEFAULT,
    )
}

fn format_preview_meta(cfg: &ActiveThemeConfig) -> String {
    let eff_op = effective_opacity_pct(cfg);
    let eff_fs = effective_font_scale_pct(cfg);
    match cfg.locale {
        UiLocale::ZhCn => format!("字号 {eff_fs:.0}% · 不透明度 {eff_op:.0}%"),
        UiLocale::EnUs => format!("Scale {eff_fs:.0}% · Opacity {eff_op:.0}%"),
    }
}

fn build_pct_slider_box(
    title: &str,
    tooltip: &str,
    init_pct: f64,
    bounds: (f64, f64, f64, f64),
) -> (gtk4::Box, gtk4::Scale, gtk4::Label) {
    let (min, max, step, page) = bounds;
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_hexpand(true);
    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("nd-caption");
    let adj = gtk4::Adjustment::new(init_pct, min, max, step, page, 0.0);
    let scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&adj));
    scale.add_css_class("nd-tactile-slider");
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.update_property(&[gtk4::accessible::Property::Label(title)]);
    scale.set_tooltip_text(Some(tooltip));
    set_pointer(&scale);
    let val_lbl = gtk4::Label::new(Some(&format!("{init_pct:.0}%")));
    val_lbl.add_css_class("nd-metric-sm");
    val_lbl.add_css_class("nd-tabular");
    val_lbl.set_width_chars(4);
    val_lbl.set_xalign(1.0);
    row.append(&lbl);
    row.append(&scale);
    row.append(&val_lbl);
    (row, scale, val_lbl)
}

fn make_preview_chip(text: &str, classes: &[&str]) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text));
    for cls in classes {
        lbl.add_css_class(cls);
    }
    lbl.set_can_target(false);
    lbl
}

type TimerSlot = Rc<RefCell<Option<glib::SourceId>>>;

fn take_timer_slot(slot: &RefCell<Option<glib::SourceId>>) -> Option<glib::SourceId> {
    slot.try_borrow_mut().ok().and_then(|mut s| s.take())
}

fn cancel_timer_slot(slot: &RefCell<Option<glib::SourceId>>) {
    if let Some(id) = take_timer_slot(slot) {
        id.remove();
    }
}

// Two local call sites (opacity + font-scale sliders); binds 10 widget/timer/sync parameters directly.
#[allow(clippy::too_many_arguments)]
fn wire_theme_pct_slider(
    scale: &gtk4::Scale,
    val_lbl: &gtk4::Label,
    bounds: (f64, f64, f64),
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    seq_ref: &Rc<Cell<u64>>,
    timer_ref: &TimerSlot,
    guard_ref: &Rc<Cell<bool>>,
    apply: fn(&mut ActiveThemeConfig, f64),
) {
    let (rt, coord_c, hooks_c) = (runtime.clone(), coord.clone(), hooks.clone());
    let (seq_ref, timer_ref, guard_ref) = (Rc::clone(seq_ref), Rc::clone(timer_ref), Rc::clone(guard_ref));
    let lbl_weak = val_lbl.downgrade();
    let (min, max, fallback) = bounds;
    scale.connect_value_changed(move |sc| {
        if guard_ref.get() {
            return;
        }
        let pct = clamp_slider_pct(sc.value(), min, max, fallback);
        if let Some(lbl) = lbl_weak.upgrade() {
            lbl.set_text(&format!("{pct:.0}%"));
        }
        apply(&mut rt.theme_state.borrow_mut(), pct);
        cancel_timer_slot(&timer_ref);
        let seq = seq_ref.get().wrapping_add(1);
        seq_ref.set(seq);
        let (seq_check, timer_done, sc_weak) = (Rc::clone(&seq_ref), Rc::clone(&timer_ref), sc.downgrade());
        let (rt_d, coord_d, hooks_d) = (rt.clone(), coord_c.clone(), hooks_c.clone());
        let src = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            // Clear the slot BEFORE syncing so destroy/reschedule cannot double-remove this SourceId.
            let _ = take_timer_slot(&timer_done);
            if sc_weak.upgrade().is_some() && seq_check.get() == seq {
                hooks_d.sync_theme_change(&rt_d, &coord_d, false);
            }
        });
        let prev = timer_ref.try_borrow_mut().ok().and_then(|mut s| s.replace(src));
        if let Some(prev) = prev {
            prev.remove();
        }
    });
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

    let (op_box, op_scale, op_val_lbl) = build_pct_slider_box(
        tr(loc, "面板不透明度", "Surface Opacity"),
        tr(loc, "调节 Studio、侧栏与悬浮面板背景不透明度 (65%–100%)", "Adjust Studio, Rail, and Deck surface opacity (65%–100%)"),
        effective_opacity_pct(&init_cfg),
        (OPACITY_PCT_MIN, OPACITY_PCT_MAX, 1.0, 5.0),
    );
    let (fs_box, fs_scale, fs_val_lbl) = build_pct_slider_box(
        tr(loc, "界面字号缩放", "Font Scale"),
        tr(loc, "按比例缩放界面基准字体大小 (85%–135%)", "Scale base UI typography proportionally (85%–135%)"),
        effective_font_scale_pct(&init_cfg),
        (FONT_SCALE_PCT_MIN, FONT_SCALE_PCT_MAX, 5.0, 10.0),
    );

    sliders_row.append(&op_box);
    sliders_row.append(&fs_box);
    controls_list.append(&sliders_row);
    super::append_controls(&preset_body, &controls_list, runtime, loc);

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
    prev_btn_row.append(&make_preview_chip(tr(loc, "主操作", "Primary"), &["nd-action-primary"]));
    prev_btn_row.append(&make_preview_chip(tr(loc, "危险操作", "Danger"), &["nd-action-danger"]));

    let prev_badge_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    prev_badge_row.set_halign(gtk4::Align::End);
    prev_badge_row.append(&make_preview_chip(tr(loc, "正常", "Healthy"), &["nd-badge", "nd-badge-ok"]));
    prev_badge_row.append(&make_preview_chip(tr(loc, "警告", "Warning"), &["nd-badge", "nd-badge-warn"]));
    prev_badge_row.append(&make_preview_chip(tr(loc, "异常", "Error"), &["nd-badge", "nd-badge-err"]));

    prev_samples_col.append(&prev_btn_row);
    prev_samples_col.append(&prev_badge_row);
    prev_card.append(&prev_text_col);
    prev_card.append(&prev_samples_col);
    preview_outer.append(&prev_hdr_row);
    preview_outer.append(&prev_card);
    preset_body.append(&preview_outer);

    // Responsive 4-Column Tile Grid of ALL 19 Curated WCAG AAA Presets
    let preset_grid = build_tile_grid(4);
    let mut preset_buttons_weak = Vec::with_capacity(all_presets().len());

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

        let swatch_bar = gtk4::DrawingArea::builder().content_width(110).content_height(26).hexpand(true).build();
        let cached_resolved = Rc::new(RefCell::new(preset.resolve(init_cfg.mode, init_cfg.eye_care, false)));
        let cached_draw = Rc::clone(&cached_resolved);
        swatch_bar.set_draw_func(move |_area, cr, w, h| {
            let resolved = cached_draw.borrow();
            draw_palette_strip(cr, f64::from(w), f64::from(h), &resolved);
        });

        vbox.append(&top_row);
        vbox.append(&p_tagline);
        vbox.append(&swatch_bar);
        p_btn.set_child(Some(&vbox));

        let (preset_id, rt, coord_c, hooks_c) = (preset.id, runtime.clone(), coord.clone(), hooks.clone());
        p_btn.connect_clicked(move |_| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.dynamic_palette_active = false;
                guard.corner_override = None;
                guard.opacity_override = None;
            }
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });

        append_tile_to_grid(&preset_grid, &p_btn, 210);
        preset_buttons_weak.push((preset.id, p_btn.downgrade(), swatch_bar.downgrade(), cached_resolved));
    }

    preset_body.append(&preset_grid);

    // Wire Opacity & Font Scale sliders (debounced 150ms, bidirectional sync guarded against loops)
    let slider_sync_seq = Rc::new(Cell::new(0_u64));
    let slider_sync_timer: TimerSlot = Rc::new(RefCell::new(None));
    {
        let timer_destroy = Rc::clone(&slider_sync_timer);
        preset_card.connect_destroy(move |_| cancel_timer_slot(&timer_destroy));
    }
    let updating_sliders = Rc::new(Cell::new(false));
    wire_theme_pct_slider(
        &op_scale,
        &op_val_lbl,
        (OPACITY_PCT_MIN, OPACITY_PCT_MAX, OPACITY_PCT_DEFAULT),
        runtime,
        coord,
        hooks,
        &slider_sync_seq,
        &slider_sync_timer,
        &updating_sliders,
        |cfg, pct| cfg.opacity_override = Some(opacity_ratio_from_slider(pct)),
    );
    wire_theme_pct_slider(
        &fs_scale,
        &fs_val_lbl,
        (FONT_SCALE_PCT_MIN, FONT_SCALE_PCT_MAX, FONT_SCALE_PCT_DEFAULT),
        runtime,
        coord,
        hooks,
        &slider_sync_seq,
        &slider_sync_timer,
        &updating_sliders,
        |cfg, pct| cfg.font_scale = font_scale_from_slider(pct),
    );

    // Register weak-guarded UI updater for polarity, eye care, WCAG badge, preview, sliders & swatches
    let last_cached_palette = Rc::new(Cell::new((init_cfg.mode, init_cfg.eye_care)));
    {
        let wcag_w = wcag_badge.downgrade();
        let meta_w = prev_meta.downgrade();
        let mode_seg_w = mode_seg.downgrade();
        let eye_seg_w = eye_seg.downgrade();
        let op_sc_w = op_scale.downgrade();
        let op_lbl_w = op_val_lbl.downgrade();
        let fs_sc_w = fs_scale.downgrade();
        let fs_lbl_w = fs_val_lbl.downgrade();
        let guard_w = updating_sliders;
        let last_pal = last_cached_palette;

        hooks.register_theme_updater(move |cfg| {
            let ratio = cfg.resolved.roles.ink.contrast_ratio(cfg.resolved.roles.surface_card);
            if let Some(wcag) = wcag_w.upgrade() {
                wcag.set_text(&super::super::format_wcag_contrast_badge(ratio, cfg.locale));
                if ratio >= 4.5 {
                    wcag.add_css_class("nd-badge-ok");
                    wcag.remove_css_class("nd-badge-warn");
                } else {
                    wcag.remove_css_class("nd-badge-ok");
                    wcag.add_css_class("nd-badge-warn");
                }
            }
            if let Some(meta) = meta_w.upgrade() {
                meta.set_text(&format_preview_meta(cfg));
            }
            mode_seg_w.set_active(cfg.mode);
            eye_seg_w.set_active(cfg.eye_care);

            let op_pct = effective_opacity_pct(cfg);
            let fs_pct = effective_font_scale_pct(cfg);
            guard_w.set(true);
            if let Some(op_sc) = op_sc_w.upgrade()
                && (!op_sc.value().is_finite() || (op_sc.value() - op_pct).abs() >= 0.5)
            {
                op_sc.set_value(op_pct);
            }
            if let Some(op_lbl) = op_lbl_w.upgrade() {
                op_lbl.set_text(&format!("{op_pct:.0}%"));
            }
            if let Some(fs_sc) = fs_sc_w.upgrade()
                && (!fs_sc.value().is_finite() || (fs_sc.value() - fs_pct).abs() >= 0.5)
            {
                fs_sc.set_value(fs_pct);
            }
            if let Some(fs_lbl) = fs_lbl_w.upgrade() {
                fs_lbl.set_text(&format!("{fs_pct:.0}%"));
            }
            guard_w.set(false);

            let palette_key = (cfg.mode, cfg.eye_care);
            let palette_dirty = last_pal.get() != palette_key;
            last_pal.set(palette_key);
            for (pid, btn_w, swatch_w, cached) in &preset_buttons_weak {
                if let Some(btn) = btn_w.upgrade() {
                    if !cfg.dynamic_palette_active && *pid == cfg.preset_id {
                        btn.add_css_class("selected");
                    } else {
                        btn.remove_css_class("selected");
                    }
                }
                if palette_dirty
                    && let Some(preset) = niridesk_design::find_preset(pid)
                {
                    *cached.borrow_mut() = preset.resolve(cfg.mode, cfg.eye_care, false);
                    if let Some(swatch) = swatch_w.upgrade() {
                        swatch.queue_draw();
                    }
                }
            }
        });
    }

    preset_card
}
