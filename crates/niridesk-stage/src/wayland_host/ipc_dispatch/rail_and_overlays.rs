//! Optical rail geometry/state sync, tray icon cache upload, and overlay IPC handlers.
//!
//! # Responsibilities
//! - Handles `SetRailEdge`, `SyncRailState`, `UploadTrayIcon`, `ShowOsd`/`HideOsd`, and
//!   `ShowTooltip`/`HideTooltip`.
//! - When `SyncRailState` hides the rail, cancels any pending frame callback and detaches the
//!   buffer to preserve strict Idle 0 FPS.
//!
//! # Non-Responsibilities & Isolation
//! - Does NOT decode wallpapers, resolve themes, or alter output placement policies.
//! - Zero-GTK / Zero-`tokio`.

use niridesk_protocol::stage::{
    StageEvent, StageOsdState, StageRailState, StageResponse, StageRole, StageTooltipState,
    decode_rgba_base64,
};

use crate::cli::StageEdge;
use crate::rail::rail_edge_margin_px;

use super::super::RAIL_SHADOW_PAD_PX;
use super::super::multi_output::safe_u32_size;
use super::super::surfaces::edge_anchor;
use super::super::theme_resolve::sanitize_error_token;
use super::DaemonIpcCtx;

/// Move the optical rail to a validated screen edge and reconfigure its layer-shell anchor/size.
pub(super) fn handle_set_rail_edge(ctx: &mut DaemonIpcCtx<'_>, client_id: usize, edge: String) {
    match StageEdge::from_slug(&edge) {
        Some(new_edge) => {
            *ctx.active_edge = new_edge;
            if let (Some(rail_layer), Some(rail_wl)) = (
                ctx.session.rail_layer_surface.as_ref(),
                ctx.session.rail_wl_surface.as_ref(),
            ) {
                let scene = ctx.rail_ctrl.rebuild_scene(
                    ctx.theme,
                    *ctx.active_edge,
                    ctx.session.state.bg_logical_w,
                    ctx.session.state.bg_logical_h,
                    rail_edge_margin_px(ctx.theme),
                    RAIL_SHADOW_PAD_PX,
                );
                *ctx.layout = scene.geometry.clone();
                rail_layer.set_anchor(edge_anchor(*ctx.active_edge));
                if ctx.active_edge.is_vertical() {
                    rail_layer.set_size(safe_u32_size(ctx.layout.surface_width), 0);
                } else {
                    rail_layer.set_size(0, safe_u32_size(ctx.layout.surface_height));
                }
                rail_layer.set_exclusive_zone(if ctx.rail_ctrl.rail_visible() {
                    ctx.layout.exclusive_zone
                } else {
                    0
                });
                rail_wl.commit();
                ctx.session.state.layout = Some(ctx.layout.clone());
                ctx.rail_ctrl.mark_dirty();
                *ctx.rail_dirty = true;
            }
            *ctx.outputs_dirty = true;
            ctx.ipc_server.send_response(
                client_id,
                &StageResponse::Ok {
                    message: Some(ctx.active_edge.as_str().to_string()),
                },
            );
        }
        None => {
            ctx.ipc_server.send_response(
                client_id,
                &StageResponse::Error {
                    message: format!(
                        "invalid rail edge '{}' (expected left|right|top|bottom)",
                        sanitize_error_token(&edge)
                    ),
                },
            );
        }
    }
}

/// Apply incoming rail state, detaching the rail surface cleanly when hidden to avoid stray ticks.
pub(super) fn handle_sync_rail_state(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    state: Box<StageRailState>,
) {
    let prev_edge = *ctx.active_edge;
    let (geom_changed, missing_icons) = ctx
        .rail_ctrl
        .apply_state(*state, ctx.theme.reduced_motion);
    if let Some(next_edge) = StageEdge::from_slug(&ctx.rail_ctrl.state().dock_edge) {
        *ctx.active_edge = next_edge;
    }
    if ctx.role == StageRole::Full {
        if geom_changed || *ctx.active_edge != prev_edge {
            if let (Some(rail_layer), Some(rail_wl)) = (
                ctx.session.rail_layer_surface.as_ref(),
                ctx.session.rail_wl_surface.as_ref(),
            ) {
                let scene = ctx.rail_ctrl.rebuild_scene(
                    ctx.theme,
                    *ctx.active_edge,
                    ctx.session.state.bg_logical_w,
                    ctx.session.state.bg_logical_h,
                    rail_edge_margin_px(ctx.theme),
                    RAIL_SHADOW_PAD_PX,
                );
                *ctx.layout = scene.geometry.clone();
                rail_layer.set_anchor(edge_anchor(*ctx.active_edge));
                if ctx.active_edge.is_vertical() {
                    rail_layer.set_size(safe_u32_size(ctx.layout.surface_width), 0);
                } else {
                    rail_layer.set_size(0, safe_u32_size(ctx.layout.surface_height));
                }
                if ctx.rail_ctrl.rail_visible() {
                    *ctx.rail_hidden_committed = false;
                    rail_layer.set_exclusive_zone(ctx.layout.exclusive_zone);
                } else {
                    rail_layer.set_exclusive_zone(0);
                    // Drop any in-flight frame callback before unattaching so hidden rails never spin.
                    let _ = ctx.session.state.rail_frame_cb.take();
                    ctx.session.state.rail_frame_cb_pending = false;
                    rail_wl.attach(None, 0, 0);
                    *ctx.rail_hidden_committed = true;
                }
                rail_wl.commit();
                ctx.session.state.layout = Some(ctx.layout.clone());
            }
            ctx.rail_ctrl.mark_dirty();
        }
        if ctx.rail_ctrl.needs_frame(false, false, ctx.theme.reduced_motion) {
            *ctx.rail_dirty = true;
        }
        if (geom_changed || *ctx.active_edge != prev_edge || *ctx.rail_dirty)
            && ctx.multi_output.has_secondary_surfaces()
        {
            *ctx.outputs_dirty = true;
        }
        for req_icon in missing_icons {
            ctx.ipc_server.broadcast_event(&StageEvent::NeedTrayIcon {
                item_id: req_icon.item_id,
                icon_hash: req_icon.icon_hash,
                target_px: req_icon.target_px,
            });
        }
    }
    ctx.ipc_server
        .send_response(client_id, &StageResponse::Ok { message: None });
}

/// Decode a base64 RGBA8 tray/app icon and store it in the rail's hash-keyed icon cache.
pub(super) fn handle_upload_tray_icon(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    icon_hash: u64,
    width: u16,
    height: u16,
    rgba_b64: String,
) {
    match decode_rgba_base64(&rgba_b64, width, height) {
        Ok(rgba) => match ctx
            .rail_ctrl
            .icons
            .insert_uploaded(icon_hash, width, height, rgba)
        {
            Ok(()) => {
                if ctx.role == StageRole::Full {
                    ctx.rail_ctrl.mark_dirty();
                    *ctx.rail_dirty = true;
                    if ctx.multi_output.has_secondary_surfaces() {
                        *ctx.outputs_dirty = true;
                    }
                }
                ctx.ipc_server
                    .send_response(client_id, &StageResponse::Ok { message: None });
            }
            Err(err) => {
                ctx.ipc_server
                    .send_response(client_id, &StageResponse::Error { message: err });
            }
        },
        Err(err) => {
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Error { message: err });
        }
    }
}

/// Present or update the optical `Micro-OSD` overlay when running with `StageRole::Full`.
pub(super) fn handle_show_osd(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    state: &StageOsdState,
) {
    if let Some(atlas) = ctx.text_atlas.as_mut() {
        if let Err(err) = ctx.overlay_host.show_osd(
            state,
            ctx.theme,
            (*ctx.active_edge, ctx.rail_ctrl.rail_visible(), ctx.layout.exclusive_zone),
            &mut ctx.session.state,
            &mut ctx.session.eq,
            &ctx.session.qh,
            &ctx.session.compositor,
            ctx.egl,
            ctx.pipeline,
            atlas,
            &mut ctx.rail_ctrl.icons,
        ) {
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Error { message: err });
        } else {
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Ok { message: None });
        }
    } else {
        ctx.ipc_server.send_response(
            client_id,
            &StageResponse::Error {
                message: "OSD overlay requires StageRole::Full".to_string(),
            },
        );
    }
}

/// Detach and hide the optical `Micro-OSD` overlay.
pub(super) fn handle_hide_osd(ctx: &mut DaemonIpcCtx<'_>, client_id: usize) {
    ctx.overlay_host.hide_osd();
    ctx.ipc_server
        .send_response(client_id, &StageResponse::Ok { message: None });
}

/// Present or update the optical rail tooltip overlay when running with `StageRole::Full`.
pub(super) fn handle_show_tooltip(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    state: &StageTooltipState,
) {
    if let Some(atlas) = ctx.text_atlas.as_mut() {
        if let Err(err) = ctx.overlay_host.show_tooltip(
            state,
            ctx.theme,
            &mut ctx.session.state,
            &mut ctx.session.eq,
            &ctx.session.qh,
            &ctx.session.compositor,
            ctx.egl,
            ctx.pipeline,
            atlas,
            &mut ctx.rail_ctrl.icons,
        ) {
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Error { message: err });
        } else {
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Ok { message: None });
        }
    } else {
        ctx.ipc_server.send_response(
            client_id,
            &StageResponse::Error {
                message: "Tooltip overlay requires StageRole::Full".to_string(),
            },
        );
    }
}

/// Detach and hide the optical rail tooltip overlay.
pub(super) fn handle_hide_tooltip(ctx: &mut DaemonIpcCtx<'_>, client_id: usize) {
    ctx.overlay_host.hide_tooltip();
    ctx.ipc_server
        .send_response(client_id, &StageResponse::Ok { message: None });
}
