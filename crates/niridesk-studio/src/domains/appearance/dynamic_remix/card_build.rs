//! GTK widget construction for Domain 1 card `"appearance-dynamic-remix"`.
//!
//! What this file owns:
//! - Building the Follow Wallpaper / Optical Frost Ring / 5 Cairo Seed Swatches list, 8 OKLCH
//!   mood variant pills, 3-tier Contrast Shield telemetry strip, and Hue/Chroma fine-tune row.
//! - Passing constructed widget handles in [`DynamicRemixWidgets`] to `wiring::wire_dynamic_remix_controls`.
//!
//! What this file does NOT own: pixel decoding (`decode_and_metrics.rs`) or signal/hook wiring
//! (`wiring.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    DynamicVariant, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG, Rgb,
    compute_contrast_shield, nudge_and_scale_seed, tr,
};
use niridesk_ipc::UiLocale;

use super::decode_and_metrics::{
    format_contrast_shield_badge, format_tier_metric_text, normalized_five_seeds,
};
use super::wiring::wire_dynamic_remix_controls;
use crate::domains::DomainCoordinator;
use crate::domains::appearance::AppearanceSyncHooks;
use crate::domains::{
    build_group_label, build_list, build_list_row, build_section_card, make_pill_button,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct DynamicRemixWidgets {
    pub(super) updating_ui: Rc<Cell<bool>>,
    pub(super) shield_badge: gtk4::Label,
    pub(super) follow_switch: gtk4::Switch,
    pub(super) frost_switch: gtk4::Switch,
    pub(super) seeds_state: Rc<RefCell<[Rgb; 5]>>,
    pub(super) seed_areas: Vec<(usize, gtk4::Button, gtk4::DrawingArea)>,
    pub(super) auto_btn: gtk4::Button,
    pub(super) mood_buttons: Vec<(DynamicVariant, gtk4::Button)>,
    pub(super) tier_bg_lbl: gtk4::Label,
    pub(super) tier_card_lbl: gtk4::Label,
    pub(super) tier_high_lbl: gtk4::Label,
    pub(super) frost_mode_lbl: gtk4::Label,
    pub(super) tune_base_seed: Rc<Cell<Rgb>>,
    pub(super) tune_state: Rc<Cell<(f64, f64)>>,
    pub(super) hue_adj: gtk4::Adjustment,
    pub(super) chroma_adj: gtk4::Adjustment,
    pub(super) hue_val_lbl: gtk4::Label,
    pub(super) chroma_val_lbl: gtk4::Label,
    pub(super) tune_swatch: gtk4::DrawingArea,
    pub(super) apply_tune_btn: gtk4::Button,
    pub(super) reset_tune_btn: gtk4::Button,
}

/// Build Card `"appearance-dynamic-remix"` inside Domain 1 Sub-tab 1 (`"themes"`).
pub(in crate::domains::appearance) fn build_dynamic_remix_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();

    let (card, actions, body) = build_section_card(
        tr(loc, "壁纸动态取色与光学霜环", "Dynamic Wallpaper Remix & Frost Ring"),
        Some(tr(
            loc,
            "自动从当前壁纸提取五组候选主色，按 OKLCH 恒定色相生成深浅全生态主题并守护 WCAG AAA 可读性。",
            "Extract five candidate seeds from your active wallpaper, solve OKLCH constant-hue themes, and lock WCAG AAA legibility.",
        )),
    );

    let shield_badge = gtk4::Label::new(Some(&format_contrast_shield_badge(&init_cfg)));
    shield_badge.add_css_class("nd-badge");
    shield_badge.add_css_class("nd-badge-ok");
    shield_badge.add_css_class("nd-tabular");
    actions.append(&shield_badge);

    let updating_ui = Rc::new(Cell::new(false));

    // Consolidated borderless `.nd-list`: Follow Wallpaper + Frost Ring + 5 Seed Swatches
    let toggles_list = build_list();

    let follow_row = build_list_row(
        None,
        tr(loc, "跟随壁纸动态取色", "Follow Wallpaper Palette"),
        Some(tr(
            loc,
            "开启后由当前壁纸动态生成全桌面色阶；关闭或点击下方预设立即恢复精选静态主题。",
            "Synthesize desktop colors from your wallpaper; disable or click any curated preset to restore static themes.",
        )),
        false,
    );
    let follow_switch = gtk4::Switch::new();
    follow_switch.set_valign(gtk4::Align::Center);
    follow_switch.set_active(init_cfg.dynamic_palette_active);
    follow_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        follow_row.title.upcast_ref(),
    ])]);
    set_pointer(&follow_switch);
    follow_row.trailing.append(&follow_switch);
    toggles_list.append(&follow_row.root);

    let frost_row = build_list_row(
        None,
        tr(loc, "光学中性霜环焦点框", "Optical Neutral Frost Ring"),
        Some(tr(
            loc,
            "窗口聚焦环改用半透明光学磨砂白/深墨霜环，在多彩动态壁纸下永不与画面色块冲突。",
            "Use a translucent optical frost window focus ring that harmonizes cleanly over vivid dynamic wallpapers.",
        )),
        false,
    );
    let frost_switch = gtk4::Switch::new();
    frost_switch.set_valign(gtk4::Align::Center);
    frost_switch.set_active(init_cfg.effective_optical_frost_ring());
    frost_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        frost_row.title.upcast_ref(),
    ])]);
    set_pointer(&frost_switch);
    frost_row.trailing.append(&frost_switch);
    toggles_list.append(&frost_row.root);

    let seed_row = build_list_row(
        None,
        tr(loc, "候选主色种子", "Wallpaper Seed Swatches"),
        None,
        false,
    );

    let seeds_state: Rc<RefCell<[Rgb; 5]>> =
        Rc::new(RefCell::new(normalized_five_seeds(&init_cfg.dynamic_seeds)));
    let seed_dots_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mut seed_areas: Vec<(usize, gtk4::Button, gtk4::DrawingArea)> = Vec::with_capacity(5);

    for idx in 0..5 {
        let btn = gtk4::Button::new();
        btn.add_css_class("flat");
        set_pointer(&btn);
        let area = gtk4::DrawingArea::builder()
            .content_width(24)
            .content_height(24)
            .build();
        let seeds_for_draw = Rc::clone(&seeds_state);
        let rt_for_draw = runtime.clone();
        area.set_draw_func(move |_a, cr, w, h| {
            let rgb = seeds_for_draw.borrow()[idx];
            let cfg = rt_for_draw.theme_state.borrow();
            let selected = cfg.dynamic_palette_active && cfg.effective_seed_rgb() == rgb;
            let cx = f64::from(w) * 0.5;
            let cy = f64::from(h) * 0.5;
            let radius = (cx.min(cy) - 3.0).max(6.0);

            cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
            cr.set_source_rgb(
                f64::from(rgb.r) / 255.0,
                f64::from(rgb.g) / 255.0,
                f64::from(rgb.b) / 255.0,
            );
            let _ = cr.fill();

            if selected {
                let ring = cfg.resolved.roles.ink;
                cr.arc(cx, cy, radius + 2.0, 0.0, std::f64::consts::TAU);
                cr.set_source_rgba(
                    f64::from(ring.r) / 255.0,
                    f64::from(ring.g) / 255.0,
                    f64::from(ring.b) / 255.0,
                    0.95,
                );
                cr.set_line_width(2.0);
                let _ = cr.stroke();
            }
        });
        btn.set_child(Some(&area));
        seed_dots_box.append(&btn);
        seed_areas.push((idx, btn, area));
    }

    let auto_btn = make_pill_button(tr(loc, "重新提取", "Re-extract"), false);
    seed_dots_box.append(&auto_btn);
    seed_row.trailing.append(&seed_dots_box);
    toggles_list.append(&seed_row.root);
    body.append(&toggles_list);

    // Row 4: 8 OKLCH Mood Variant Pills in wrapping FlowBox
    body.append(&build_group_label(tr(loc, "情绪色彩变体", "Color Mood Variant")));

    let mood_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(8)
        .homogeneous(false)
        .build();
    mood_flow.add_css_class("nd-tile-grid");
    let mut mood_buttons: Vec<(DynamicVariant, gtk4::Button)> = Vec::with_capacity(8);
    for variant in DynamicVariant::ALL {
        let btn = make_pill_button(
            variant.label(loc),
            init_cfg.dynamic_palette_active && init_cfg.dynamic_variant == variant,
        );
        let fbc = gtk4::FlowBoxChild::new();
        fbc.set_focusable(false);
        fbc.set_child(Some(&btn));
        mood_flow.insert(&fbc, -1);
        mood_buttons.push((variant, btn));
    }
    body.append(&mood_flow);

    // Row 5: Live 3-Tier Contrast Shield Telemetry Strip (wrapping FlowBox inside `.nd-inset`)
    let init_shield = compute_contrast_shield(&init_cfg.resolved);
    let shield_strip = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(5)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();
    shield_strip.add_css_class("nd-inset");
    let shield_lbl_title = gtk4::Label::new(Some(tr(loc, "对比度护盾", "Contrast Shield")));
    shield_lbl_title.add_css_class("nd-caption");
    shield_lbl_title.set_halign(gtk4::Align::Start);

    let tier_bg_lbl = gtk4::Label::new(Some(&format_tier_metric_text(
        tr(loc, "背景", "Bg"),
        init_shield.background.wcag_ratio,
        init_shield.background.apca_abs_lc,
        init_shield.background.passes_aaa,
    )));
    tier_bg_lbl.add_css_class("nd-badge");
    tier_bg_lbl.add_css_class("nd-badge-ok");
    tier_bg_lbl.add_css_class("nd-tabular");

    let tier_card_lbl = gtk4::Label::new(Some(&format_tier_metric_text(
        tr(loc, "卡片", "Card"),
        init_shield.surface_card.wcag_ratio,
        init_shield.surface_card.apca_abs_lc,
        init_shield.surface_card.passes_aaa,
    )));
    tier_card_lbl.add_css_class("nd-badge");
    tier_card_lbl.add_css_class("nd-badge-ok");
    tier_card_lbl.add_css_class("nd-tabular");

    let tier_high_lbl = gtk4::Label::new(Some(&format_tier_metric_text(
        tr(loc, "浮层", "High"),
        init_shield.surface_high.wcag_ratio,
        init_shield.surface_high.apca_abs_lc,
        init_shield.surface_high.passes_aaa,
    )));
    tier_high_lbl.add_css_class("nd-badge");
    tier_high_lbl.add_css_class("nd-badge-ok");
    tier_high_lbl.add_css_class("nd-tabular");

    let frost_mode_lbl = gtk4::Label::new(Some(if init_cfg.effective_optical_frost_ring() {
        tr(loc, "霜环：中性磨砂", "Ring: Neutral Frost")
    } else {
        tr(loc, "霜环：随主色同步", "Ring: Synced Accent")
    }));
    frost_mode_lbl.add_css_class("nd-badge");

    for w in [
        shield_lbl_title.upcast_ref::<gtk4::Widget>(),
        tier_bg_lbl.upcast_ref(),
        tier_card_lbl.upcast_ref(),
        tier_high_lbl.upcast_ref(),
        frost_mode_lbl.upcast_ref(),
    ] {
        let fbc = gtk4::FlowBoxChild::new();
        fbc.set_focusable(false);
        fbc.set_child(Some(w));
        shield_strip.insert(&fbc, -1);
    }
    body.append(&shield_strip);

    // Row 6: Fine Hue Nudge (-30°..+30°) & Chroma Scale (50%..135%) Controls + Apply/Reset
    let init_hue = init_cfg
        .hue_nudge_deg
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| {
            f64::from(v).clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG)
        });
    let init_chroma = init_cfg
        .chroma_scale
        .filter(|v| v.is_finite())
        .map_or(1.0, |v| {
            f64::from(v).clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
        });
    let tune_base_seed = Rc::new(Cell::new(init_cfg.effective_seed_rgb()));
    let tune_state = Rc::new(Cell::new((init_hue, init_chroma)));

    let tune_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    tune_row.set_margin_top(6);

    let hue_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    hue_box.set_hexpand(true);
    let hue_lbl = gtk4::Label::new(Some(tr(loc, "色相微调", "Hue")));
    hue_lbl.add_css_class("nd-caption");
    let hue_adj = gtk4::Adjustment::new(init_hue, MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG, 1.0, 5.0, 0.0);
    let hue_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&hue_adj));
    hue_scale.add_css_class("nd-tactile-slider");
    hue_scale.set_draw_value(false);
    hue_scale.set_hexpand(true);
    set_pointer(&hue_scale);
    let hue_val_lbl = gtk4::Label::new(Some(&format!("{init_hue:+.0}°")));
    hue_val_lbl.add_css_class("nd-metric-sm");
    hue_val_lbl.add_css_class("nd-tabular");
    hue_val_lbl.set_width_chars(5);
    hue_box.append(&hue_lbl);
    hue_box.append(&hue_scale);
    hue_box.append(&hue_val_lbl);

    let chroma_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    chroma_box.set_hexpand(true);
    let chroma_lbl = gtk4::Label::new(Some(tr(loc, "饱和倍率", "Chroma")));
    chroma_lbl.add_css_class("nd-caption");
    let chroma_adj = gtk4::Adjustment::new(
        init_chroma * 100.0,
        MIN_CHROMA_SCALE * 100.0,
        MAX_CHROMA_SCALE * 100.0,
        5.0,
        10.0,
        0.0,
    );
    let chroma_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&chroma_adj));
    chroma_scale.add_css_class("nd-tactile-slider");
    chroma_scale.set_draw_value(false);
    chroma_scale.set_hexpand(true);
    set_pointer(&chroma_scale);
    let chroma_val_lbl = gtk4::Label::new(Some(&format!("{:.0}%", init_chroma * 100.0)));
    chroma_val_lbl.add_css_class("nd-metric-sm");
    chroma_val_lbl.add_css_class("nd-tabular");
    chroma_val_lbl.set_width_chars(5);
    chroma_box.append(&chroma_lbl);
    chroma_box.append(&chroma_scale);
    chroma_box.append(&chroma_val_lbl);

    let tune_swatch = gtk4::DrawingArea::builder()
        .content_width(26)
        .content_height(26)
        .valign(gtk4::Align::Center)
        .build();
    {
        let base_c = Rc::clone(&tune_base_seed);
        let state_c = Rc::clone(&tune_state);
        tune_swatch.set_draw_func(move |_a, cr, w, h| {
            let (hn, cs) = state_c.get();
            let rgb = nudge_and_scale_seed(base_c.get(), hn, cs);
            let cx = f64::from(w) * 0.5;
            let cy = f64::from(h) * 0.5;
            let r = (cx.min(cy) - 2.0).max(5.0);
            cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
            cr.set_source_rgb(
                f64::from(rgb.r) / 255.0,
                f64::from(rgb.g) / 255.0,
                f64::from(rgb.b) / 255.0,
            );
            let _ = cr.fill();
        });
    }

    let apply_tune_btn = make_pill_button(tr(loc, "应用微调", "Apply"), false);
    let reset_tune_btn = make_pill_button(tr(loc, "重置", "Reset"), false);

    tune_row.append(&hue_box);
    tune_row.append(&chroma_box);
    tune_row.append(&tune_swatch);
    tune_row.append(&apply_tune_btn);
    tune_row.append(&reset_tune_btn);
    body.append(&tune_row);

    wire_dynamic_remix_controls(
        DynamicRemixWidgets {
            updating_ui,
            shield_badge,
            follow_switch,
            frost_switch,
            seeds_state,
            seed_areas,
            auto_btn,
            mood_buttons,
            tier_bg_lbl,
            tier_card_lbl,
            tier_high_lbl,
            frost_mode_lbl,
            tune_base_seed,
            tune_state,
            hue_adj,
            chroma_adj,
            hue_val_lbl,
            chroma_val_lbl,
            tune_swatch,
            apply_tune_btn,
            reset_tune_btn,
        },
        runtime,
        coord,
        hooks,
        loc,
    );

    card
}
