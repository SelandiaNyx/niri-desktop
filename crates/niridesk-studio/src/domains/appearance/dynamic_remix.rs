//! Domain 1 Sub-tab 1 (`"themes"`) — Dynamic Wallpaper Color Remix & Optical Neutral Frost Ring
//! card (`"appearance-dynamic-remix"`).
//!
//! ## What This Module Owns
//! - Card `"appearance-dynamic-remix"` providing zero-code control over Phase 1B Dynamic Wallpaper
//!   Color Extraction without mutating the 18 curated presets:
//!   1. **Follow Wallpaper Palette** toggle (`dynamic_palette_active`).
//!   2. **Optical Neutral Frost Ring** toggle (`optical_frost_ring` -> `#ffffff94` Dark / `#101e247a`
//!      Light Niri focus ring).
//!   3. **5 Clickable Cairo Candidate Seed Dots** + **Auto Extract** action delegating to the shared
//!      `niridesk_design::extract_or_load_cached_color_field` SHA-256 disk-cached extractor.
//!   4. **8 Expressive OKLCH Mood Variant Pills** (`TonalSpot`..`AnimePop`).
//!   5. Live **Contrast Shield Badge** displaying authoritative `WCAG AAA` ratio alongside internal
//!      `APCA Lc` perceptual legibility readout.
//!
//! ## What This Module Does NOT Own
//! - Curated 18 static presets or structural geometry archetypes (`themes_presets.rs`).
//! - Theme persistence or `niridesk-shell` IPC transport (`runtime.rs`).
//!
//! ## Fault-Isolation & Copy Purity Boundaries
//! - Every user-visible string passes `niridesk_design::validate_single_language_copy` for both
//!   `UiLocale::ZhCn` and `UiLocale::EnUs`.
//! - Re-entrant `RefCell` / GTK switch signal loops are prevented via a local `updating_ui` guard.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    ContrastShieldReport, DynamicVariant, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE,
    MIN_HUE_NUDGE_DEG, Rgb, compute_contrast_shield, default_color_cache_dir,
    extract_or_load_cached_color_field, nudge_and_scale_seed, solve_dynamic_theme_tuned, tr,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperStateFile;

use super::AppearanceSyncHooks;
use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_list_row, build_section_card,
    make_pill_button, set_pill_active, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

const DEFAULT_FALLBACK_SEEDS: [&str; 5] = [
    "#39c5bb", "#5b8def", "#e06c75", "#d19a66", "#7ec699",
];

/// Format the live contrast shield readout combining WCAG 2.1 ratio and APCA `0.0.98G-4g` `Lc`.
pub(super) fn format_contrast_shield_badge(cfg: &ActiveThemeConfig) -> String {
    format_contrast_shield_badge_from_report(&compute_contrast_shield(&cfg.resolved), cfg.locale)
}

fn format_contrast_shield_badge_from_report(
    report: &ContrastShieldReport,
    locale: UiLocale,
) -> String {
    let wcag = report.surface_card.wcag_ratio;
    let lc = report.surface_card.apca_abs_lc.round() as u32;
    let tier = if report.all_pass_aaa {
        "WCAG AAA"
    } else if report.all_pass_aa {
        "WCAG AA"
    } else {
        match locale {
            UiLocale::ZhCn => "对比度偏低",
            UiLocale::EnUs => "Low Contrast",
        }
    };
    format!("{tier} {wcag:.1}:1 · APCA Lc {lc}")
}

fn format_tier_metric_text(
    label: &str,
    wcag: f64,
    apca_lc: f64,
    passes_aaa: bool,
) -> String {
    let mark = if passes_aaa { "AAA" } else { "AA" };
    format!("{label} {mark} {wcag:.1}:1 · Lc {}", apca_lc.round() as u32)
}

fn normalized_five_seeds(seeds: &[String]) -> [Rgb; 5] {
    let mut out = [Rgb::hex("#39c5bb"); 5];
    for (idx, slot) in out.iter_mut().enumerate() {
        let parsed = seeds
            .get(idx)
            .and_then(|s| Rgb::from_hex(s).ok())
            .unwrap_or_else(|| Rgb::hex(DEFAULT_FALLBACK_SEEDS[idx]));
        *slot = parsed;
    }
    out
}

fn decode_wallpaper_rgba_for_studio(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 128, 72, true).ok()?;
    let w = pb.width().max(1) as usize;
    let h = pb.height().max(1) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice while `pb` remains live.
    let raw = unsafe { pb.pixels() };
    if raw.len() < rowstride.saturating_mul(h.saturating_sub(1)).saturating_add(w * channels) {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &raw[y * rowstride..];
        for x in 0..w {
            let off = x * channels;
            let a = if channels >= 4 { row[off + 3] } else { 255 };
            rgba.extend_from_slice(&[row[off], row[off + 1], row[off + 2], a]);
        }
    }
    Some((rgba, w as u32, h as u32))
}

/// Build Card `"appearance-dynamic-remix"` inside Domain 1 Sub-tab 1 (`"themes"`).
pub(super) fn build_dynamic_remix_card(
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
        .map_or(0.0, |v| f64::from(v).clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG));
    let init_chroma = init_cfg
        .chroma_scale
        .filter(|v| v.is_finite())
        .map_or(1.0, |v| f64::from(v).clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE));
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

    // Wire Follow Wallpaper Switch
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_u = Rc::clone(&updating_ui);
        follow_switch.connect_state_set(move |_, active| {
            if !guard_u.get() {
                {
                    let mut st = rt.theme_state.borrow_mut();
                    st.dynamic_palette_active = active;
                    if active && st.wallpaper_seed.is_none() {
                        st.wallpaper_seed = Some(st.effective_seed_rgb().to_hex());
                    }
                }
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }

    // Wire Optical Frost Ring Switch
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_u = Rc::clone(&updating_ui);
        frost_switch.connect_state_set(move |_, active| {
            if !guard_u.get() {
                rt.theme_state.borrow_mut().optical_frost_ring = Some(active);
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }

    // Wire 5 Seed Swatch Buttons
    for (idx, btn, _) in &seed_areas {
        let slot_idx = *idx;
        let seeds_ref = Rc::clone(&seeds_state);
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            let chosen = seeds_ref.borrow()[slot_idx];
            {
                let mut st = rt.theme_state.borrow_mut();
                st.dynamic_palette_active = true;
                st.wallpaper_seed = Some(chosen.to_hex());
            }
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    // Wire Re-extract Button (reads active static wallpaper or fallback image via shared SHA-256 cache)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let seeds_ref = Rc::clone(&seeds_state);
        let areas_ref: Vec<gtk4::DrawingArea> =
            seed_areas.iter().map(|(_, _, a)| a.clone()).collect();
        auto_btn.connect_clicked(move |_| {
            let rt_bg = rt.clone();
            let coord_bg = coord_c.clone();
            let hooks_bg = hooks_c.clone();
            let seeds_bg = Rc::clone(&seeds_ref);
            let areas_bg = areas_ref.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let wp = WallpaperStateFile::load_default();
                        let candidate = wp
                            .selection
                            .as_ref()
                            .and_then(|s| {
                                let p = Path::new(&s.path);
                                let ext_ok = p
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .is_some_and(|e| {
                                        matches!(
                                            e.to_ascii_lowercase().as_str(),
                                            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "avif"
                                        )
                                    });
                                if p.is_file() && ext_ok {
                                    Some(p.to_path_buf())
                                } else {
                                    s.fallback
                                        .as_deref()
                                        .map(Path::new)
                                        .filter(|f| f.is_file())
                                        .map(Path::to_path_buf)
                                }
                            })?;
                        let cache_dir = default_color_cache_dir();
                        extract_or_load_cached_color_field(
                            cache_dir.as_deref(),
                            &candidate,
                            decode_wallpaper_rgba_for_studio,
                        )
                        .map(|f| f.seeds.into_iter().map(|c| c.to_hex()).collect::<Vec<_>>())
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |extracted_opt| {
                    if let Some(hexes) = extracted_opt
                        && !hexes.is_empty()
                    {
                        *seeds_bg.borrow_mut() = normalized_five_seeds(&hexes);
                        {
                            let mut st = rt_bg.theme_state.borrow_mut();
                            st.dynamic_seeds = hexes.clone();
                            st.wallpaper_seed = Some(hexes[0].clone());
                            st.dynamic_palette_active = true;
                        }
                        for a in &areas_bg {
                            a.queue_draw();
                        }
                        hooks_bg.sync_theme_change(&rt_bg, &coord_bg, false);
                    } else {
                        let toast = libadwaita::Toast::builder()
                            .title(tr(
                                loc,
                                "未检测到可提取的静态壁纸，已保留当前种子色。",
                                "No static wallpaper image found; keeping current seed swatches.",
                            ))
                            .timeout(3)
                            .build();
                        coord_bg.present_toast(toast);
                    }
                },
            );
        });
    }

    // Wire 8 Mood Variant Pills
    for (variant, btn) in &mood_buttons {
        let var = *variant;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        btn.connect_clicked(move |_| {
            {
                let mut st = rt.theme_state.borrow_mut();
                st.dynamic_palette_active = true;
                st.dynamic_variant = var;
                if st.wallpaper_seed.is_none() {
                    st.wallpaper_seed = Some(st.effective_seed_rgb().to_hex());
                }
            }
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    // Wire Hue Nudge & Chroma Scale sliders for live AAA + APCA Contrast Shield preview
    {
        let update_preview = {
            let rt = runtime.clone();
            let base_c = Rc::clone(&tune_base_seed);
            let state_c = Rc::clone(&tune_state);
            let hue_adj_c = hue_adj.clone();
            let chroma_adj_c = chroma_adj.clone();
            let hue_lbl_c = hue_val_lbl.clone();
            let chroma_lbl_c = chroma_val_lbl.clone();
            let swatch_c = tune_swatch.clone();
            let shield_hdr_c = shield_badge.clone();
            let bg_lbl_c = tier_bg_lbl.clone();
            let card_lbl_c = tier_card_lbl.clone();
            let high_lbl_c = tier_high_lbl.clone();
            Rc::new(move || {
                let hn = hue_adj_c.value();
                let cs = chroma_adj_c.value() / 100.0;
                state_c.set((hn, cs));
                hue_lbl_c.set_text(&format!("{hn:+.0}°"));
                chroma_lbl_c.set_text(&format!("{:.0}%", cs * 100.0));
                swatch_c.queue_draw();

                let cfg = rt.theme_state.borrow();
                let tuned = solve_dynamic_theme_tuned(
                    base_c.get(),
                    cfg.dynamic_variant,
                    cfg.mode,
                    cfg.eye_care,
                    cfg.resolved.corner_profile,
                    hn,
                    cs,
                    cfg.effective_optical_frost_ring(),
                );
                let report = compute_contrast_shield(&tuned);
                shield_hdr_c.set_text(&format_contrast_shield_badge_from_report(&report, loc));
                bg_lbl_c.set_text(&format_tier_metric_text(
                    tr(loc, "背景", "Bg"),
                    report.background.wcag_ratio,
                    report.background.apca_abs_lc,
                    report.background.passes_aaa,
                ));
                card_lbl_c.set_text(&format_tier_metric_text(
                    tr(loc, "卡片", "Card"),
                    report.surface_card.wcag_ratio,
                    report.surface_card.apca_abs_lc,
                    report.surface_card.passes_aaa,
                ));
                high_lbl_c.set_text(&format_tier_metric_text(
                    tr(loc, "浮层", "High"),
                    report.surface_high.wcag_ratio,
                    report.surface_high.apca_abs_lc,
                    report.surface_high.passes_aaa,
                ));
            })
        };
        let u1 = Rc::clone(&update_preview);
        hue_adj.connect_value_changed(move |_| u1());
        let u2 = Rc::clone(&update_preview);
        chroma_adj.connect_value_changed(move |_| u2());
    }

    // Wire Apply Tuned Seed button (persist base seed + hue_nudge_deg + chroma_scale end-to-end
    // instead of baking into seed and discarding secondary chroma scaling).
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let base_c = Rc::clone(&tune_base_seed);
        let state_c = Rc::clone(&tune_state);
        apply_tune_btn.connect_clicked(move |_| {
            let (hn, cs) = state_c.get();
            let clean_hn = if hn.is_finite() {
                hn.clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG) as f32
            } else {
                0.0
            };
            let clean_cs = if cs.is_finite() {
                cs.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE) as f32
            } else {
                1.0
            };
            {
                let mut st = rt.theme_state.borrow_mut();
                st.dynamic_palette_active = true;
                st.wallpaper_seed = Some(base_c.get().to_hex());
                st.hue_nudge_deg = (clean_hn.abs() > 1e-4).then_some(clean_hn);
                st.chroma_scale = ((clean_cs - 1.0).abs() > 1e-4).then_some(clean_cs);
            }
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        });
    }

    // Wire Reset Tune button (persists cleared tuning immediately if tuning was active)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let hue_adj_c = hue_adj.clone();
        let chroma_adj_c = chroma_adj.clone();
        reset_tune_btn.connect_clicked(move |_| {
            hue_adj_c.set_value(0.0);
            chroma_adj_c.set_value(100.0);
            let had_saved = {
                let mut st = rt.theme_state.borrow_mut();
                let had = st.hue_nudge_deg.is_some() || st.chroma_scale.is_some();
                st.hue_nudge_deg = None;
                st.chroma_scale = None;
                had
            };
            if had_saved {
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
        });
    }

    // Reactive UI synchronization when theme changes externally
    {
        let shield_w = shield_badge;
        let follow_w = follow_switch;
        let frost_w = frost_switch;
        let frost_lbl_w = frost_mode_lbl;
        let bg_lbl_w = tier_bg_lbl;
        let card_lbl_w = tier_card_lbl;
        let high_lbl_w = tier_high_lbl;
        let base_seed_w = tune_base_seed;
        let tune_state_w = tune_state;
        let hue_adj_w = hue_adj;
        let chroma_adj_w = chroma_adj;
        let hue_lbl_w = hue_val_lbl;
        let chroma_lbl_w = chroma_val_lbl;
        let tune_swatch_w = tune_swatch;
        let guard_w = updating_ui;
        let seeds_w = seeds_state;
        let areas_w: Vec<gtk4::DrawingArea> = seed_areas.into_iter().map(|(_, _, a)| a).collect();
        let moods_w = mood_buttons;

        hooks.register_theme_updater(move |cfg| {
            let report = compute_contrast_shield(&cfg.resolved);
            shield_w.set_text(&format_contrast_shield_badge_from_report(&report, cfg.locale));
            bg_lbl_w.set_text(&format_tier_metric_text(
                tr(cfg.locale, "背景", "Bg"),
                report.background.wcag_ratio,
                report.background.apca_abs_lc,
                report.background.passes_aaa,
            ));
            card_lbl_w.set_text(&format_tier_metric_text(
                tr(cfg.locale, "卡片", "Card"),
                report.surface_card.wcag_ratio,
                report.surface_card.apca_abs_lc,
                report.surface_card.passes_aaa,
            ));
            high_lbl_w.set_text(&format_tier_metric_text(
                tr(cfg.locale, "浮层", "High"),
                report.surface_high.wcag_ratio,
                report.surface_high.apca_abs_lc,
                report.surface_high.passes_aaa,
            ));

            guard_w.set(true);
            if follow_w.is_active() != cfg.dynamic_palette_active {
                follow_w.set_active(cfg.dynamic_palette_active);
            }
            let eff_frost = cfg.effective_optical_frost_ring();
            if frost_w.is_active() != eff_frost {
                frost_w.set_active(eff_frost);
            }
            frost_lbl_w.set_text(if eff_frost {
                tr(cfg.locale, "霜环：中性磨砂", "Ring: Neutral Frost")
            } else {
                tr(cfg.locale, "霜环：随主色同步", "Ring: Synced Accent")
            });
            base_seed_w.set(cfg.effective_seed_rgb());
            let hn = cfg
                .hue_nudge_deg
                .filter(|v| v.is_finite())
                .map_or(0.0, |v| f64::from(v).clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG));
            let cs = cfg
                .chroma_scale
                .filter(|v| v.is_finite())
                .map_or(1.0, |v| f64::from(v).clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE));
            if (hue_adj_w.value() - hn).abs() > 0.05 {
                hue_adj_w.set_value(hn);
            }
            if (chroma_adj_w.value() - cs * 100.0).abs() > 0.05 {
                chroma_adj_w.set_value(cs * 100.0);
            }
            tune_state_w.set((hn, cs));
            hue_lbl_w.set_text(&format!("{hn:+.0}°"));
            chroma_lbl_w.set_text(&format!("{:.0}%", cs * 100.0));
            tune_swatch_w.queue_draw();
            guard_w.set(false);

            if !cfg.dynamic_seeds.is_empty() {
                *seeds_w.borrow_mut() = normalized_five_seeds(&cfg.dynamic_seeds);
            }
            for a in &areas_w {
                a.queue_draw();
            }
            for (var, btn) in &moods_w {
                set_pill_active(btn, cfg.dynamic_palette_active && cfg.dynamic_variant == *var);
            }
        });
    }

    card
}
