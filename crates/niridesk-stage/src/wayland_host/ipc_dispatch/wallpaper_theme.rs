//! Wallpaper, display preferences, theme resolution, and adaptive refraction IPC handlers.
//!
//! # Responsibilities
//! - Handles `LoadWallpaper`, `ClearWallpaper`, `SetDisplayPrefs`, `SetTheme`, and
//!   `SetWindowAdjacent`.
//! - Rebuilds rail geometry when a theme change alters cross-thickness or edge margin, keeping
//!   surface dirty flags strictly event-driven.
//!
//! # Non-Responsibilities & Isolation
//! - Does NOT handle tray icon uploads, overlays, or output placement policy.
//! - Zero-GTK / Zero-`tokio`; preserves strict Idle 0 FPS (`bg_dirty`/`rail_dirty`/`fade_settling`
//!   set only on actual state mutations).

use std::path::Path;

use niridesk_protocol::stage::{StageDisplayPrefs, StageEvent, StageResponse, StageRole};

use crate::ffi::image_io::load_static_image_rgba;
use crate::rail::{rail_cross_thickness_px, rail_edge_margin_px};

use super::super::theme_resolve::resolve_stage_theme_request;
use super::DaemonIpcCtx;
use super::rail_and_overlays::update_rail_geometry;

/// Grouped payload fields for `StageRequest::SetTheme`.
pub(super) struct SetThemeParams {
    pub(super) preset_id: String,
    pub(super) dark: bool,
    pub(super) eye_care: Option<String>,
    pub(super) corner_profile: Option<String>,
    pub(super) reduced_motion: bool,
    pub(super) opacity_override: Option<f32>,
    pub(super) optical_frost_ring: bool,
    pub(super) dynamic_seed_hex: Option<String>,
    pub(super) dynamic_variant: Option<String>,
    pub(super) hue_nudge_deg: f32,
    pub(super) chroma_scale: f32,
}

/// Decode and upload a static wallpaper texture to the background EGL surface.
pub(super) fn handle_load_wallpaper(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    path: String,
    display: StageDisplayPrefs,
) -> Result<(), String> {
    if path.is_empty() || path.contains('\0') {
        ctx.ipc_server.send_response(
            client_id,
            &StageResponse::Error {
                message: "invalid empty or NUL-containing wallpaper path".to_string(),
            },
        );
        return Ok(());
    }
    match load_static_image_rgba(Path::new(&path)) {
        Ok(img) => {
            let width = img.width;
            let height = img.height;
            ctx.egl.make_current(ctx.bg_surface)?;
            match ctx.pipeline.reload_wallpaper(img, &display) {
                Ok(()) => {
                    *ctx.active_wallpaper = Some(path.clone());
                    *ctx.pending_color_field_path = Some(path.clone());
                    if !*ctx.wallpaper_visible {
                        ctx.session.state.outputs_changed = true;
                    }
                    *ctx.wallpaper_visible = true;
                    *ctx.bg_dirty = true;
                    *ctx.rail_dirty = ctx.role == StageRole::Full;
                    if ctx.multi_output.has_secondary_surfaces() {
                        *ctx.outputs_dirty = true;
                    }
                    ctx.ipc_server.send_response(
                        client_id,
                        &StageResponse::Ok {
                            message: Some(format!("loaded {width}x{height}")),
                        },
                    );
                    ctx.ipc_server
                        .broadcast_event(&StageEvent::WallpaperLoaded {
                            path,
                            width,
                            height,
                        });
                }
                Err(err) => {
                    ctx.ipc_server
                        .send_response(client_id, &StageResponse::Error { message: err });
                }
            }
        }
        Err(err) => {
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Error { message: err });
        }
    }
    Ok(())
}

fn matches_background(
    role: StageRole,
    visible: bool,
    source: Option<&str>,
    expected: Option<&str>,
) -> bool {
    role == StageRole::Full
        && visible
        && source == expected
        && expected.is_none_or(|path| !path.is_empty() && !path.contains('\0'))
}

/// Ping is a snapshot. A different client can load a picture on its own
/// connection before this request arrives. Compare and retire in the same
/// dispatch without polling or yielding, and never include a path in errors.
pub(super) fn handle_retire(ctx: &mut DaemonIpcCtx<'_>, client_id: usize, expected: Option<&str>) {
    if matches_background(
        ctx.role,
        *ctx.wallpaper_visible,
        ctx.active_wallpaper.as_deref(),
        expected,
    ) {
        handle_clear_wallpaper(ctx, client_id);
    } else {
        ctx.ipc_server.send_response(
            client_id,
            &StageResponse::Error {
                message: "stage wallpaper ownership changed".into(),
            },
        );
    }
}

/// Retire the background layers so an external renderer can take over.
pub(super) fn handle_clear_wallpaper(ctx: &mut DaemonIpcCtx<'_>, client_id: usize) {
    if std::mem::take(ctx.wallpaper_visible) {
        ctx.session.state.outputs_changed = true;
    }
    *ctx.active_wallpaper = None;
    *ctx.pending_color_field_path = None;
    *ctx.bg_dirty = false;

    ctx.ipc_server.send_response(
        client_id,
        &StageResponse::Ok {
            message: Some("wallpaper cleared".to_string()),
        },
    );
}

/// Update wallpaper fit/alignment display preferences and schedule a redraw if visible.
pub(super) fn handle_set_display_prefs(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    display: StageDisplayPrefs,
) {
    ctx.pipeline.set_display_prefs(&display);
    if *ctx.wallpaper_visible {
        *ctx.bg_dirty = true;
        if ctx.multi_output.has_secondary_surfaces() {
            *ctx.outputs_dirty = true;
        }
    }
    ctx.ipc_server
        .send_response(client_id, &StageResponse::Ok { message: None });
}

/// Resolve and apply a theme preset, resizing the rail layer surface only when geometry shifts.
pub(super) fn handle_set_theme(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    params: SetThemeParams,
) {
    match resolve_stage_theme_request(
        &params.preset_id,
        params.dark,
        params.eye_care.as_deref(),
        params.corner_profile.as_deref(),
        params.reduced_motion,
        params.opacity_override,
        params.optical_frost_ring,
        params.dynamic_seed_hex.as_deref(),
        params.dynamic_variant.as_deref(),
        params.hue_nudge_deg,
        params.chroma_scale,
    ) {
        Ok(resolved) => {
            let prev_cross = rail_cross_thickness_px(ctx.theme, *ctx.active_edge);
            let prev_margin = rail_edge_margin_px(ctx.theme);
            *ctx.theme = resolved;
            if *ctx.wallpaper_visible {
                *ctx.bg_dirty = true;
            }
            if ctx.role == StageRole::Full {
                let next_cross = rail_cross_thickness_px(ctx.theme, *ctx.active_edge);
                let next_margin = rail_edge_margin_px(ctx.theme);
                if next_cross != prev_cross || next_margin != prev_margin {
                    update_rail_geometry(ctx);
                } else {
                    ctx.rail_ctrl.mark_dirty();
                    *ctx.rail_dirty = true;
                }
            }
            if ctx.multi_output.has_secondary_surfaces() {
                *ctx.outputs_dirty = true;
            }
            ctx.ipc_server.send_response(
                client_id,
                &StageResponse::Ok {
                    message: Some(ctx.theme.preset_id.clone()),
                },
            );
        }
        Err(err) => {
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Error { message: err });
        }
    }
}

/// Toggle window-adjacency state for adaptive refraction fading and broadcast the updated factor.
pub(super) fn handle_set_window_adjacent(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    adjacent: bool,
) {
    *ctx.window_adjacent = adjacent;
    ctx.adaptive_ctrl
        .set_window_adjacent(adjacent, ctx.theme.reduced_motion);
    *ctx.fade_settling = !ctx.adaptive_ctrl.is_settled();
    if ctx.role == StageRole::Full {
        *ctx.rail_dirty = true;
    }
    ctx.ipc_server
        .send_response(client_id, &StageResponse::Ok { message: None });
    ctx.ipc_server
        .broadcast_event(&StageEvent::AdaptiveFadeChanged {
            window_adjacent: *ctx.window_adjacent,
            adaptive_fade: ctx.adaptive_ctrl.fade_factor(),
        });
}

#[cfg(test)]
mod handoff_tests {
    use super::*;
    #[test]
    fn handoff_checks_current_source_in_the_dispatcher() {
        let full = StageRole::Full;
        let old = Some("/old.png");
        let newer = Some("/new.png");
        assert!(matches_background(full, true, None, None));
        assert!(matches_background(full, true, old, old));
        assert!(!matches_background(full, true, newer, None));
        assert!(!matches_background(full, true, newer, old));
        assert!(!matches_background(full, true, None, old));
        assert!(!matches_background(full, false, None, None));
        assert!(!matches_background(StageRole::Wallpaper, true, None, None));
        assert!(!matches_background(full, true, Some(""), Some("")));
    }
}
