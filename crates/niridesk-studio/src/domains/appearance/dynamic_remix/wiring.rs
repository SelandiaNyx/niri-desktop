//! Weak-reference-guarded signal handlers and `AppearanceSyncHooks` updates for dynamic remix.
//!
//! What this file owns:
//! - Wiring Follow Wallpaper, Optical Frost Ring, 5 seed swatches, Re-extract, 8 mood variant
//!   pills, Hue/Chroma preview sliders, Apply/Reset, and external theme sync callbacks.
//! - Breaking every strong `Adjustment -> value_changed -> Adjustment` and
//!   `AppearanceSyncHooks -> Widget -> signal -> AppearanceSyncHooks` cycle via `glib::WeakRef`.
//! - Suppressing redundant double theme solves during programmatic slider sync via `updating_ui`.
//!
//! What this file does NOT own: widget construction (`card_build.rs`) or pixel decoding
//! (`decode_and_metrics.rs`).

use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG,
    compute_contrast_shield, default_color_cache_dir, extract_or_load_cached_color_field,
    solve_dynamic_theme_tuned, tr,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperStateFile;

use super::card_build::DynamicRemixWidgets;
use super::decode_and_metrics::{
    decode_wallpaper_rgba_for_studio, format_contrast_shield_badge_from_report,
    format_tier_metric_text, normalized_five_seeds,
};
use crate::domains::appearance::AppearanceSyncHooks;
use crate::domains::{DomainCoordinator, set_pill_active};
use crate::runtime::StudioRuntime;

pub(super) fn wire_dynamic_remix_controls(
    w: DynamicRemixWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) {
    // Wire Follow Wallpaper Switch
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_u = Rc::clone(&w.updating_ui);
        w.follow_switch.connect_state_set(move |_, active| {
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
        let guard_u = Rc::clone(&w.updating_ui);
        w.frost_switch.connect_state_set(move |_, active| {
            if !guard_u.get() {
                rt.theme_state.borrow_mut().optical_frost_ring = Some(active);
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }

    // Wire 5 Seed Swatch Buttons
    for (idx, btn, _) in &w.seed_areas {
        let slot_idx = *idx;
        let seeds_ref = Rc::clone(&w.seeds_state);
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
        let seeds_ref = Rc::clone(&w.seeds_state);
        let areas_weak: Vec<glib::WeakRef<gtk4::DrawingArea>> =
            w.seed_areas.iter().map(|(_, _, a)| a.downgrade()).collect();
        w.auto_btn.connect_clicked(move |_| {
            let rt_bg = rt.clone();
            let coord_bg = coord_c.clone();
            let hooks_bg = hooks_c.clone();
            let seeds_bg = Rc::clone(&seeds_ref);
            let areas_bg = areas_weak.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let wp = WallpaperStateFile::load_default();
                        let candidate = wp.selection.as_ref().and_then(|s| {
                            let p = Path::new(&s.path);
                            let ext_ok = p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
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
                        for a_w in &areas_bg {
                            if let Some(a) = a_w.upgrade() {
                                a.queue_draw();
                            }
                        }
                        hooks_bg.sync_theme_change(&rt_bg, &coord_bg, false);
                    } else {
                        let toast = libadwaita::Toast::builder()
                            .title(tr(
                                loc,
                                "未检测到可提取的静态壁纸，已保留当前种子色。",
                                "No static wallpaper image found; keeping current seed swatches.",
                            ))
                            .use_markup(false)
                            .timeout(3)
                            .build();
                        coord_bg.present_toast(toast);
                    }
                },
            );
        });
    }

    // Wire 8 Mood Variant Pills
    for (variant, btn) in &w.mood_buttons {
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

    // Wire Hue Nudge & Chroma Scale sliders for live AAA + APCA Contrast Shield preview (weak refs).
    {
        let update_preview = {
            let rt = runtime.clone();
            let guard_u = Rc::clone(&w.updating_ui);
            let base_c = Rc::clone(&w.tune_base_seed);
            let state_c = Rc::clone(&w.tune_state);
            let hue_adj_w = w.hue_adj.downgrade();
            let chroma_adj_w = w.chroma_adj.downgrade();
            let hue_lbl_w = w.hue_val_lbl.downgrade();
            let chroma_lbl_w = w.chroma_val_lbl.downgrade();
            let swatch_w = w.tune_swatch.downgrade();
            let shield_hdr_w = w.shield_badge.downgrade();
            let bg_lbl_w = w.tier_bg_lbl.downgrade();
            let card_lbl_w = w.tier_card_lbl.downgrade();
            let high_lbl_w = w.tier_high_lbl.downgrade();
            Rc::new(move || {
                if guard_u.get() {
                    return;
                }
                let (Some(hue_adj), Some(chroma_adj)) =
                    (hue_adj_w.upgrade(), chroma_adj_w.upgrade())
                else {
                    return;
                };
                let raw_hn = hue_adj.value();
                let hn = if raw_hn.is_finite() {
                    raw_hn.clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG)
                } else {
                    0.0
                };
                let raw_cs = chroma_adj.value() / 100.0;
                let cs = if raw_cs.is_finite() {
                    raw_cs.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
                } else {
                    1.0
                };
                state_c.set((hn, cs));
                if let Some(lbl) = hue_lbl_w.upgrade() {
                    lbl.set_text(&format!("{hn:+.0}°"));
                }
                if let Some(lbl) = chroma_lbl_w.upgrade() {
                    lbl.set_text(&format!("{:.0}%", cs * 100.0));
                }
                if let Some(sw) = swatch_w.upgrade() {
                    sw.queue_draw();
                }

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
                if let Some(hdr) = shield_hdr_w.upgrade() {
                    hdr.set_text(&format_contrast_shield_badge_from_report(&report, loc));
                }
                if let Some(lbl) = bg_lbl_w.upgrade() {
                    lbl.set_text(&format_tier_metric_text(
                        tr(loc, "背景", "Bg"),
                        report.background.wcag_ratio,
                        report.background.apca_abs_lc,
                        report.background.passes_aaa,
                    ));
                }
                if let Some(lbl) = card_lbl_w.upgrade() {
                    lbl.set_text(&format_tier_metric_text(
                        tr(loc, "卡片", "Card"),
                        report.surface_card.wcag_ratio,
                        report.surface_card.apca_abs_lc,
                        report.surface_card.passes_aaa,
                    ));
                }
                if let Some(lbl) = high_lbl_w.upgrade() {
                    lbl.set_text(&format_tier_metric_text(
                        tr(loc, "浮层", "High"),
                        report.surface_high.wcag_ratio,
                        report.surface_high.apca_abs_lc,
                        report.surface_high.passes_aaa,
                    ));
                }
            })
        };
        let u1 = Rc::clone(&update_preview);
        w.hue_adj.connect_value_changed(move |_| u1());
        let u2 = Rc::clone(&update_preview);
        w.chroma_adj.connect_value_changed(move |_| u2());
    }

    // Wire Apply Tuned Seed button
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let base_c = Rc::clone(&w.tune_base_seed);
        let state_c = Rc::clone(&w.tune_state);
        w.apply_tune_btn.connect_clicked(move |_| {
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

    // Wire Reset Tune button (weak refs to adjustments)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let hue_adj_w = w.hue_adj.downgrade();
        let chroma_adj_w = w.chroma_adj.downgrade();
        w.reset_tune_btn.connect_clicked(move |_| {
            if let Some(adj) = hue_adj_w.upgrade() {
                adj.set_value(0.0);
            }
            if let Some(adj) = chroma_adj_w.upgrade() {
                adj.set_value(100.0);
            }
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

    // Reactive UI synchronization when theme changes externally (all weak widget refs).
    {
        let shield_w = w.shield_badge.downgrade();
        let follow_w = w.follow_switch.downgrade();
        let frost_w = w.frost_switch.downgrade();
        let frost_lbl_w = w.frost_mode_lbl.downgrade();
        let bg_lbl_w = w.tier_bg_lbl.downgrade();
        let card_lbl_w = w.tier_card_lbl.downgrade();
        let high_lbl_w = w.tier_high_lbl.downgrade();
        let base_seed_w = w.tune_base_seed;
        let tune_state_w = w.tune_state;
        let hue_adj_w = w.hue_adj.downgrade();
        let chroma_adj_w = w.chroma_adj.downgrade();
        let hue_lbl_w = w.hue_val_lbl.downgrade();
        let chroma_lbl_w = w.chroma_val_lbl.downgrade();
        let tune_swatch_w = w.tune_swatch.downgrade();
        let guard_w = w.updating_ui;
        let seeds_w = w.seeds_state;
        let areas_w: Vec<glib::WeakRef<gtk4::DrawingArea>> =
            w.seed_areas.into_iter().map(|(_, _, a)| a.downgrade()).collect();
        let moods_w: Vec<_> = w
            .mood_buttons
            .into_iter()
            .map(|(v, b)| (v, b.downgrade()))
            .collect();

        hooks.register_theme_updater(move |cfg| {
            let Some(shield_badge) = shield_w.upgrade() else {
                return;
            };
            let report = compute_contrast_shield(&cfg.resolved);
            shield_badge.set_text(&format_contrast_shield_badge_from_report(&report, cfg.locale));
            if let Some(lbl) = bg_lbl_w.upgrade() {
                lbl.set_text(&format_tier_metric_text(
                    tr(cfg.locale, "背景", "Bg"),
                    report.background.wcag_ratio,
                    report.background.apca_abs_lc,
                    report.background.passes_aaa,
                ));
            }
            if let Some(lbl) = card_lbl_w.upgrade() {
                lbl.set_text(&format_tier_metric_text(
                    tr(cfg.locale, "卡片", "Card"),
                    report.surface_card.wcag_ratio,
                    report.surface_card.apca_abs_lc,
                    report.surface_card.passes_aaa,
                ));
            }
            if let Some(lbl) = high_lbl_w.upgrade() {
                lbl.set_text(&format_tier_metric_text(
                    tr(cfg.locale, "浮层", "High"),
                    report.surface_high.wcag_ratio,
                    report.surface_high.apca_abs_lc,
                    report.surface_high.passes_aaa,
                ));
            }

            guard_w.set(true);
            if let Some(sw) = follow_w.upgrade()
                && sw.is_active() != cfg.dynamic_palette_active
            {
                sw.set_active(cfg.dynamic_palette_active);
            }
            let eff_frost = cfg.effective_optical_frost_ring();
            if let Some(sw) = frost_w.upgrade()
                && sw.is_active() != eff_frost
            {
                sw.set_active(eff_frost);
            }
            if let Some(lbl) = frost_lbl_w.upgrade() {
                lbl.set_text(if eff_frost {
                    tr(cfg.locale, "霜环：中性磨砂", "Ring: Neutral Frost")
                } else {
                    tr(cfg.locale, "霜环：随主色同步", "Ring: Synced Accent")
                });
            }
            base_seed_w.set(cfg.effective_seed_rgb());
            let hn = cfg
                .hue_nudge_deg
                .filter(|v| v.is_finite())
                .map_or(0.0, |v| {
                    f64::from(v).clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG)
                });
            let cs = cfg
                .chroma_scale
                .filter(|v| v.is_finite())
                .map_or(1.0, |v| {
                    f64::from(v).clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
                });
            if let Some(adj) = hue_adj_w.upgrade()
                && (!adj.value().is_finite() || (adj.value() - hn).abs() > 0.05)
            {
                adj.set_value(hn);
            }
            if let Some(adj) = chroma_adj_w.upgrade()
                && (!adj.value().is_finite() || (adj.value() - cs * 100.0).abs() > 0.05)
            {
                adj.set_value(cs * 100.0);
            }
            tune_state_w.set((hn, cs));
            if let Some(lbl) = hue_lbl_w.upgrade() {
                lbl.set_text(&format!("{hn:+.0}°"));
            }
            if let Some(lbl) = chroma_lbl_w.upgrade() {
                lbl.set_text(&format!("{:.0}%", cs * 100.0));
            }
            if let Some(sw) = tune_swatch_w.upgrade() {
                sw.queue_draw();
            }
            guard_w.set(false);

            if !cfg.dynamic_seeds.is_empty() {
                *seeds_w.borrow_mut() = normalized_five_seeds(&cfg.dynamic_seeds);
            }
            for a_w in &areas_w {
                if let Some(a) = a_w.upgrade() {
                    a.queue_draw();
                }
            }
            for (var, btn_w) in &moods_w {
                if let Some(btn) = btn_w.upgrade() {
                    set_pill_active(&btn, cfg.dynamic_palette_active && cfg.dynamic_variant == *var);
                }
            }
        });
    }
}
