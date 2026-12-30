//! Wallpaper selection, display preference reload, 650ms external handoff, and color-field events.
//!
//! - **What this file owns**: [`handle_wallpaper_ui_event`].
//! - **Explicitly does NOT own**: Color extraction/scrim CSS math (`wallpaper_color.rs`).
//! - **Concurrency invariant**: Verifies both the renderer owner and the monotonic
//!   `niridesk-wallpaper` unmap sequence before suspending static textures after `650ms`.

mod preview;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_ipc::{OsdPayload, WallpaperResult};
use niridesk_design::tr;

use super::super::{ShellCoordinator, remove_source_if_live};
use super::super::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use super::super::theme_engine::preferences::Edits;
use super::wallpaper_color::{
    MAX_DAMPER_DT_SECS, bump_wallpaper_seq, is_stale_wallpaper_color_result,
    permille_to_unit_f32, should_apply_damped_seed, should_persist_dynamic_seeds,
    step_wallpaper_color_damper, sync_adaptive_scrim_provider,
};
use crate::state::{BackendCommand, UiEvent, WallpaperChoice};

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
pub(in crate::daemon) fn handle_wallpaper_ui_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    let (ev, prepared) = match ev {
        UiEvent::WallpaperPrepared {
            image_path,
            texture,
            credit,
            fallback_notice,
        } => (
            UiEvent::WallpaperBackdropUpdated {
                image_path: Some(image_path),
                external_active: false,
                fallback_notice,
            },
            Some((texture, credit)),
        ),
        ev => (ev, None),
    };
    match ev {
        UiEvent::CycleWallpaper => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral {
                let request = guard.wallpaper.begin_request(true);
                let choice = guard.model.next_wallpaper_choice();
                guard.backend.send(BackendCommand::WallpaperSelect {
                    choice,
                    request,
                    reply: None,
                });
                return;
            }
            if guard.model.wallpaper_catalog.is_empty() {
                return;
            }
            let index = (guard.model.wallpaper_idx + 1) % guard.model.wallpaper_catalog.len();
            let path = guard.model.wallpaper_catalog[index].clone();
            preview::queue(rc_coord, &mut guard, path, Some(index));
        }
        UiEvent::SetWallpaper(path) => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral {
                let request = guard.wallpaper.begin_request(false);
                // Keep the incumbent renderer, timer, color sample and public
                // path until the worker accepts the new selection. All path
                // checks and display preference reads belong to the worker.
                guard
                    .backend
                    .send(BackendCommand::WallpaperSelect { choice: WallpaperChoice::Path(path), request, reply: None });
                return;
            }

            // Ephemeral previews have no renderer worker. The bounded
            // asynchronous decoder handles a missing or malformed image.
            let is_raster = Path::new(&path)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .is_some_and(|e| {
                    matches!(
                        e.as_str(),
                        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "svg" | "gif"
                    )
                });
            if is_raster {
                preview::queue(rc_coord, &mut guard, path.into(), None);
            } else {
                cancel_wallpaper_hide_timer();
                bump_wallpaper_seq(&mut guard);
                guard.model.snapshot.wallpaper_path = Some(path.clone());
                guard.wallpaper_color_gen = guard.wallpaper_color_gen.wrapping_add(1);
                guard.expected_wallpaper_color_path = Some(path);
            }
        }
        UiEvent::WallpaperVideoPlaying(path) => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral && guard.wallpaper.media_active() {
                guard.model.snapshot.wallpaper_path = Some(path.clone());
                guard.expected_wallpaper_color_path = Some(path);
            }
        }
        UiEvent::WallpaperRequestFinished { request, result } => {
            let mut guard = rc_coord.borrow_mut();
            let Some(announce) = guard.wallpaper.finish_request(request) else {
                return;
            };
            if result != WallpaperResult::Accepted {
                let loc = guard.model.locale();
                let label = match result {
                    WallpaperResult::Blocked => tr(loc,"其他服务可能仍在使用背景。请先停止播放，再重试。","Another wallpaper service may still be active. Stop playback and try again."),
                    WallpaperResult::Empty => tr(loc,"暂无可轮换的壁纸。","No wallpapers available for rotation."),
                    WallpaperResult::Failed => tr(loc,"无法载入所选壁纸。","Could not load the selected wallpaper."),
                    WallpaperResult::Unsaved => tr(loc,"已切换壁纸，但未能保存。请重新载入设置。","Wallpaper changed but could not be saved. Reload the settings."),
                    WallpaperResult::Independent => tr(loc,"正在使用分屏壁纸，已暂停轮换。","Rotation is paused while separate wallpapers are configured."),
                    WallpaperResult::Preferences => tr(loc,"无法安全读取壁纸偏好。","Could not read wallpaper preferences safely."),
                    _ => tr(loc,"无法确认壁纸是否切换。","Could not confirm the wallpaper change."),
                };
                guard.present_osd(&OsdPayload::Custom {
                    icon: crate::surfaces::wallpaper_icon_name().to_string(),
                    label: label.to_string(),
                    progress: None,
                });
            } else if announce && let Some(path) = guard.model.snapshot.wallpaper_path.clone() {
                guard.present_osd(&OsdPayload::WallpaperChanged { path });
            }
        }
        UiEvent::WallpaperReloadDisplay => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::WallpaperReloadDisplay { reply: None });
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
                guard.wallpaper.set_renderer_active(external_active);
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
                        if let Some((texture, _credit)) = prepared {
                            guard.wallpaper.apply_prepared(
                                p_str.clone(),
                                texture,
                                &theme_clone,
                                true,
                            );
                        } else {
                            guard
                                .wallpaper
                                .apply_wallpaper(Some(&p_str), &theme_clone, true);
                        }
                        guard.schedule_static_wallpaper_color_extraction(&p_str);
                    } else if was_hidden || !guard.wallpaper.has_active_paintable() {
                        guard
                            .wallpaper
                            .apply_wallpaper(None, &theme_clone, !was_hidden);
                    }
                    // Other outputs can finish unmapping before the primary.
                    // A new selection must cancel suspension on every screen.
                    guard.wallpaper.show_outputs();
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
                        guard.wallpaper.renderer_active()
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
                    let mut edits = Edits::appearance();
                    edits.update(
                        "dynamic_seeds",
                        &mut guard.model.user_state.appearance.dynamic_seeds,
                        seeds_hex,
                    );
                    guard.persist_preferences(edits);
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
