//! Wallpaper selection, display preference reload, 650ms external handoff, and color-field events.
//!
//! - **What this file owns**: [`handle_wallpaper_ui_event`].
//! - **Explicitly does NOT own**: Color extraction/scrim CSS math (`wallpaper_color.rs`).
//! - **Concurrency invariant**: Verifies both `wallpaper_external_active` and the monotonic
//!   `niridesk-wallpaper` unmap sequence before suspending static textures after `650ms`.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_ipc::OsdPayload;

use super::super::{ShellCoordinator, remove_source_if_live};
use super::super::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use super::wallpaper_color::{
    MAX_DAMPER_DT_SECS, bump_wallpaper_seq, is_stale_wallpaper_color_result,
    permille_to_unit_f32, should_apply_damped_seed, should_persist_dynamic_seeds,
    step_wallpaper_color_damper, sync_adaptive_scrim_provider,
};
use crate::state::{BackendCommand, UiEvent};

thread_local! {
    /// Active 650ms static->external backdrop handoff timer on the GTK main loop thread.
    static WALLPAPER_HIDE_TIMER: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

/// Cancel any pending 650ms static->external wallpaper handoff timer, dropping `RefMut` before removal.
pub(in crate::daemon) fn cancel_wallpaper_hide_timer() {
    let mut prev = WALLPAPER_HIDE_TIMER.with(|slot| slot.borrow_mut().take());
    remove_source_if_live(&mut prev);
}

/// Handle wallpaper selection, display preference sync, and static<->external backdrop handoffs.
pub(in crate::daemon) fn handle_wallpaper_ui_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::CycleWallpaper => {
            cancel_wallpaper_hide_timer();
            let mut guard = rc_coord.borrow_mut();
            bump_wallpaper_seq(&mut guard);
            if !guard.model.wallpaper_catalog.is_empty() {
                guard.wallpaper_external_active = false;
                guard.model.wallpaper_idx =
                    (guard.model.wallpaper_idx + 1) % guard.model.wallpaper_catalog.len();
                let next_path = guard.model.wallpaper_catalog[guard.model.wallpaper_idx]
                    .display()
                    .to_string();
                guard.model.snapshot.wallpaper_path = Some(next_path.clone());
                let theme_clone = guard.model.theme.clone();
                guard.wallpaper.window.set_opacity(1.0);
                if !guard.wallpaper.window.is_visible() {
                    guard.wallpaper.window.set_visible(true);
                }
                guard
                    .wallpaper
                    .apply_wallpaper(Some(&next_path), &theme_clone, true);
                guard.schedule_static_wallpaper_color_extraction(&next_path);
                guard.present_osd(&OsdPayload::WallpaperChanged {
                    path: next_path.clone(),
                });
                if !guard.model.ephemeral {
                    guard
                        .backend
                        .send(BackendCommand::WallpaperApplyPath(next_path));
                }
            } else if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::WallpaperCycleNext);
            }
        }
        UiEvent::SetWallpaper(path) => {
            cancel_wallpaper_hide_timer();
            let mut guard = rc_coord.borrow_mut();
            bump_wallpaper_seq(&mut guard);
            guard.model.snapshot.wallpaper_path = Some(path.clone());
            let p = Path::new(&path);
            let is_raster = p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .is_some_and(|e| {
                        matches!(
                            e.as_str(),
                            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "svg" | "gif"
                        )
                    });
            if is_raster {
                guard.wallpaper_external_active = false;
                if !guard.model.ephemeral {
                    let st = niridesk_sys::WallpaperStateFile::load_default();
                    let eff = st.effective_display_for(Some(&path));
                    guard.model.wallpaper_display = eff.clone();
                    guard.wallpaper.apply_display_prefs(eff);
                }
                let theme_clone = guard.model.theme.clone();
                guard.wallpaper.window.set_opacity(1.0);
                guard.wallpaper.window.set_visible(true);
                guard
                    .wallpaper
                    .apply_wallpaper(Some(&path), &theme_clone, true);
                guard.schedule_static_wallpaper_color_extraction(&path);
            } else {
                // External/video wallpaper incoming: bump generation so any in-flight static worker
                // is invalidated and only `niridesk-wallpaperd` first-frame results for `path` apply.
                guard.wallpaper_color_gen = guard.wallpaper_color_gen.wrapping_add(1);
                guard.expected_wallpaper_color_path = Some(path.clone());
            }
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::WallpaperApplyPath(path));
            }
        }
        UiEvent::WallpaperReloadDisplay => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral {
                let st = niridesk_sys::WallpaperStateFile::load_default();
                let key = st
                    .selection
                    .as_ref()
                    .map(|s| s.path.as_str())
                    .or(guard.model.snapshot.wallpaper_path.as_deref());
                let eff = st.effective_display_for(key);
                guard.model.wallpaper_display = eff.clone();
                guard.wallpaper.apply_display_prefs(eff);
                guard.backend.send(BackendCommand::WallpaperReloadDisplay);
            }
        }
        UiEvent::WallpaperDisplayUpdated(prefs) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.wallpaper_display = prefs.clone();
            guard.wallpaper.apply_display_prefs(prefs);
        }
        UiEvent::WallpaperBackdropUpdated {
            image_path,
            external_active,
            fallback_notice,
        } => {
            cancel_wallpaper_hide_timer();
            let hide_seq = {
                let mut guard = rc_coord.borrow_mut();
                guard.wallpaper_external_active = external_active;
                let seq = bump_wallpaper_seq(&mut guard);

                if let Some((zh, en)) = fallback_notice {
                    let loc = guard.model.locale();
                    let msg = if loc.is_zh() { zh } else { en };
                    guard.present_osd(&OsdPayload::Custom {
                        icon: crate::surfaces::wallpaper_icon_name().to_string(),
                        label: msg,
                        progress: None,
                    });
                }

                if external_active {
                    let theme_clone = guard.model.theme.clone();
                    // Invalidate any in-flight static wallpaper extraction for a previous image.
                    guard.wallpaper_color_gen = guard.wallpaper_color_gen.wrapping_add(1);
                    if let Some(ref p) = image_path {
                        let p_str = p.display().to_string();
                        guard.model.snapshot.wallpaper_path = Some(p_str.clone());
                        guard.expected_wallpaper_color_path = None;
                        // Only load the static handoff preview if our Layer::Background window is
                        // currently visible (`Static -> External`); during `External -> External`
                        // (`niridesk-stage` <-> `niridesk-wallpaperd`), keep `WallpaperSurface`
                        // suspended so zero stale textures are decoded or retained.
                        if guard.wallpaper.window.is_visible() {
                            guard.wallpaper.window.set_opacity(1.0);
                            guard.wallpaper.apply_wallpaper(Some(&p_str), &theme_clone, false);
                        } else {
                            guard.wallpaper.suspend_for_external();
                        }
                    } else if guard.wallpaper.window.is_visible() {
                        guard.wallpaper.window.set_opacity(1.0);
                        if !guard.wallpaper.has_active_paintable() {
                            guard.wallpaper.apply_wallpaper(None, &theme_clone, false);
                        }
                    } else {
                        guard.wallpaper.suspend_for_external();
                    }

                    if guard.wallpaper.window.is_visible() {
                        // Keep the static fallback visible briefly while `niridesk-wallpaperd`
                        // initializes and maps its own Layer::Background surface, then unmap ours
                        // and release retained textures so it never occludes or retains stale VRAM.
                        Some(seq)
                    } else {
                        None
                    }
                } else {
                    let was_hidden = !guard.wallpaper.window.is_visible();
                    let theme_clone = guard.model.theme.clone();
                    guard.wallpaper.window.set_opacity(1.0);
                    if let Some(ref p) = image_path {
                        let p_str = p.display().to_string();
                        guard.model.snapshot.wallpaper_path = Some(p_str.clone());
                        guard.wallpaper.apply_wallpaper(Some(&p_str), &theme_clone, true);
                        guard.schedule_static_wallpaper_color_extraction(&p_str);
                    } else if was_hidden || !guard.wallpaper.has_active_paintable() {
                        guard
                            .wallpaper
                            .apply_wallpaper(None, &theme_clone, !was_hidden);
                    }
                    if was_hidden {
                        guard.wallpaper.window.set_visible(true);
                    }
                    None
                }
            };
            if let Some(seq) = hide_seq {
                let weak = Rc::downgrade(rc_coord);
                let sid = glib::timeout_add_local_once(Duration::from_millis(650), move || {
                    WALLPAPER_HIDE_TIMER.with(|slot| {
                        let _ = slot.borrow_mut().take();
                    });
                    let Some(strong) = weak.upgrade() else {
                        return;
                    };
                    let should_suspend = {
                        let guard = strong.borrow();
                        guard.wallpaper_external_active
                            && guard
                                .surface_unmap_seq
                                .get("niridesk-wallpaper")
                                .copied()
                                == Some(seq)
                    };
                    if should_suspend {
                        strong.borrow_mut().wallpaper.suspend_for_external();
                    }
                });
                WALLPAPER_HIDE_TIMER.with(|slot| {
                    *slot.borrow_mut() = Some(sid);
                });
            }
        }
        UiEvent::WallpaperColorFieldReady {
            generation,
            path,
            seeds_hex,
            edge_luma_p95_permille,
            mean_luma_permille,
            scene_cut,
        } => {
            if seeds_hex.is_empty() {
                return;
            }
            let should_apply_dynamic = {
                let mut guard = rc_coord.borrow_mut();
                if is_stale_wallpaper_color_result(
                    guard.wallpaper_color_gen,
                    guard.expected_wallpaper_color_path.as_deref(),
                    guard.model.snapshot.wallpaper_path.as_deref(),
                    generation,
                    &path,
                ) {
                    return;
                }

                let edge_luma =
                    edge_luma_p95_permille.map(|arr| arr.map(permille_to_unit_f32));
                let mean_luma = mean_luma_permille.map(permille_to_unit_f32);
                guard.last_edge_luma_p95 = edge_luma;

                let dt_secs = guard
                    .last_damper_step
                    .map_or(0.0, |t| t.elapsed().as_secs_f64().clamp(0.0, MAX_DAMPER_DT_SECS));
                guard.last_damper_step = Some(Instant::now());

                let Some(damped) = step_wallpaper_color_damper(
                    &mut guard.color_damper,
                    &seeds_hex,
                    edge_luma,
                    mean_luma,
                    scene_cut,
                    dt_secs,
                ) else {
                    return;
                };

                // Skip redundant `appearance.json` disk writes when candidate seeds did not change.
                if should_persist_dynamic_seeds(
                    &guard.model.user_state.appearance.dynamic_seeds,
                    &seeds_hex,
                ) {
                    guard.model.user_state.appearance.dynamic_seeds = seeds_hex.clone();
                    if !guard.model.ephemeral {
                        let app_path = niridesk_sys::AppearanceConfigFile::default_path();
                        let mut app_cfg = niridesk_sys::AppearanceConfigFile::load_from(&app_path);
                        if should_persist_dynamic_seeds(&app_cfg.dynamic_seeds, &seeds_hex) {
                            app_cfg.dynamic_seeds = seeds_hex.clone();
                            let _ = app_cfg.save_to(&app_path);
                        }
                    }
                }

                sync_adaptive_scrim_provider(&mut guard);

                let damped_hex = damped.seed.to_hex();
                (guard.model.user_state.appearance.dynamic_palette_active
                    && should_apply_damped_seed(
                        guard.model.user_state.appearance.wallpaper_seed.as_deref(),
                        &damped_hex,
                        damped.changed,
                    ))
                .then_some(damped_hex)
            };
            if let Some(primary_seed) = should_apply_dynamic {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.apply_theme_and_settings_live(ThemeUpdateParams {
                    dynamic_palette: Some(true),
                    wallpaper_seed: Some(primary_seed),
                    ..ThemeUpdateParams::default()
                });
                sync_adaptive_scrim_provider(&mut guard);
                drop(guard);
                schedule_deferred_theme_housekeeping(rc_coord);
            }
        }
        _ => {
            tracing::error!("unexpected non-wallpaper UiEvent routed to handle_wallpaper_ui_event");
        }
    }
}
