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

use super::super::RAIL_SHADOW_PAD_PX;
use super::super::multi_output::safe_u32_size;
use super::super::theme_resolve::resolve_stage_theme_request;
use super::DaemonIpcCtx;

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

/// Detach the `Layer::Background` buffer so an external video wallpaper daemon can take over.
pub(super) fn handle_clear_wallpaper(ctx: &mut DaemonIpcCtx<'_>, client_id: usize) {
    *ctx.wallpaper_visible = false;
    *ctx.active_wallpaper = None;
    *ctx.pending_color_field_path = None;
    *ctx.bg_dirty = false;
    ctx.session.bg_wl_surface.attach(None, 0, 0);
    ctx.session.bg_wl_surface.commit();
    *ctx.outputs_dirty = true;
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
                if (next_cross != prev_cross || next_margin != prev_margin)
                    && let (Some(rail_layer), Some(rail_wl)) = (
                        ctx.session.rail_layer_surface.as_ref(),
                        ctx.session.rail_wl_surface.as_ref(),
                    )
                {
                    let scene = ctx.rail_ctrl.rebuild_scene(
                        ctx.theme,
                        *ctx.active_edge,
                        ctx.session.state.bg_logical_w,
                        ctx.session.state.bg_logical_h,
                        next_margin,
                        RAIL_SHADOW_PAD_PX,
                    );
                    *ctx.layout = scene.geometry.clone();
                    if ctx.active_edge.is_vertical() {
                        rail_layer.set_size(safe_u32_size(ctx.layout.surface_width), 0);
                    } else {
                        rail_layer.set_size(0, safe_u32_size(ctx.layout.surface_height));
                    }
                    if ctx.rail_ctrl.rail_visible() {
                        rail_layer.set_exclusive_zone(ctx.layout.exclusive_zone);
                    }
                    rail_wl.commit();
                    ctx.session.state.layout = Some(ctx.layout.clone());
                }
                ctx.rail_ctrl.mark_dirty();
                *ctx.rail_dirty = true;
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
        if ctx.multi_output.has_secondary_surfaces() {
            *ctx.outputs_dirty = true;
        }
    }
    ctx.ipc_server
        .send_response(client_id, &StageResponse::Ok { message: None });
    ctx.ipc_server
        .broadcast_event(&StageEvent::AdaptiveFadeChanged {
            window_adjacent: *ctx.window_adjacent,
            adaptive_fade: ctx.adaptive_ctrl.fade_factor(),
        });
}
