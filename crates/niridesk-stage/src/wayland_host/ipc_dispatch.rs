//! NDJSON `StageRequest` dispatcher for `niridesk-stage`'s daemon event loop.
//!
//! Extracted from `wayland_host/mod.rs` (`AGENTS.md` Rule 3 Boy-Scout split) so the main
//! `libc::poll()` loop stays focused on frame pacing and strict teardown ordering while this
//! module handles all IPC mutations (`LoadWallpaper`, `SetTheme`, `SyncRailState`,
//! `ShowOsd`/`HideOsd`, `ShowTooltip`/`HideTooltip`, `SetOutputPolicy`, `Ping`, `Shutdown`).

use std::path::Path;

use niridesk_design::ResolvedTheme;
use niridesk_ipc::stage::{StageEvent, StageRequest, StageResponse, StageRole, decode_rgba_base64};

use crate::cli::StageEdge;
use crate::egl_device::{StageEglContext, StageWindowSurface};
use crate::ffi::image_io::load_static_image_rgba;
use crate::ffi::text_atlas::TextAtlas;
use crate::gpu_pipeline::StageGpuPipeline;
use crate::ipc_server::StageIpcServer;
use crate::layout::StageSurfaceGeometry;
use crate::physics::AdaptiveRefractionController;
use crate::rail::{StageRailController, rail_cross_thickness_px, rail_edge_margin_px};

use super::multi_output::SecondaryOutputHost;
use super::overlays::StageOverlayHost;
use super::surfaces::{StageSessionObjects, edge_anchor};
use super::theme_resolve::resolve_stage_theme_request;
use super::RAIL_SHADOW_PAD_PX;

/// Mutable daemon state borrowed by [`dispatch_ipc_request`].
pub(super) struct DaemonIpcCtx<'a> {
    pub(super) role: StageRole,
    pub(super) bound_render_node: &'a Option<String>,
    pub(super) main_device_matches: bool,
    pub(super) swap_interval: i32,
    pub(super) session: &'a mut StageSessionObjects,
    pub(super) egl: &'a StageEglContext,
    pub(super) bg_surface: &'a StageWindowSurface,
    pub(super) pipeline: &'a mut StageGpuPipeline,
    pub(super) theme: &'a mut ResolvedTheme,
    pub(super) active_edge: &'a mut StageEdge,
    pub(super) layout: &'a mut StageSurfaceGeometry,
    pub(super) active_wallpaper: &'a mut Option<String>,
    pub(super) pending_color_field_path: &'a mut Option<String>,
    pub(super) wallpaper_visible: &'a mut bool,
    pub(super) rail_hidden_committed: &'a mut bool,
    pub(super) window_adjacent: &'a mut bool,
    pub(super) adaptive_ctrl: &'a mut AdaptiveRefractionController,
    pub(super) fade_settling: &'a mut bool,
    pub(super) rail_ctrl: &'a mut StageRailController,
    pub(super) text_atlas: &'a mut Option<TextAtlas>,
    pub(super) overlay_host: &'a mut StageOverlayHost,
    pub(super) multi_output: &'a mut SecondaryOutputHost,
    pub(super) bg_dirty: &'a mut bool,
    pub(super) rail_dirty: &'a mut bool,
    pub(super) outputs_dirty: &'a mut bool,
    pub(super) shutdown_via_ipc: &'a mut bool,
    pub(super) ipc_server: &'a mut StageIpcServer,
}

pub(super) fn dispatch_ipc_request(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    req: StageRequest,
) -> Result<(), String> {
    match req {
        StageRequest::Ping => {
            ctx.ipc_server.send_response(
                client_id,
                &StageResponse::Pong {
                    pid: std::process::id(),
                    role: ctx.role,
                    bound_render_node: ctx.bound_render_node.clone(),
                    main_device_matches: ctx.main_device_matches,
                    swap_interval: ctx.swap_interval,
                    active_wallpaper: ctx.active_wallpaper.clone(),
                    window_adjacent: *ctx.window_adjacent,
                    adaptive_fade: ctx.adaptive_ctrl.fade_factor(),
                    wallpaper_visible: *ctx.wallpaper_visible,
                    rail_visible: ctx.role == StageRole::Full && ctx.rail_ctrl.rail_visible(),
                    rail_style: ctx.rail_ctrl.rail_style().to_string(),
                    dock_edge: ctx.active_edge.as_str().to_string(),
                    output_scale_120: ctx.session.state.fractional_scale_120,
                    osd_visible: ctx.overlay_host.is_osd_visible(),
                    tooltip_visible: ctx.overlay_host.is_tooltip_visible(),
                    output_policy: ctx.session.state.output_manager.policy(),
                    outputs: ctx.session.state.output_manager.snapshot_infos(),
                },
            );
        }
        StageRequest::Subscribe => {
            ctx.ipc_server.mark_subscriber(client_id);
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Subscribed);
        }
        StageRequest::LoadWallpaper { path, display } => {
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
        }
        StageRequest::ClearWallpaper => {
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
        StageRequest::SetDisplayPrefs { display } => {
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
        StageRequest::SetTheme {
            preset_id,
            dark,
            eye_care,
            corner_profile,
            reduced_motion,
            opacity_override,
            optical_frost_ring,
            dynamic_seed_hex,
            dynamic_variant,
            hue_nudge_deg,
            chroma_scale,
        } => match resolve_stage_theme_request(
            &preset_id,
            dark,
            eye_care.as_deref(),
            corner_profile.as_deref(),
            reduced_motion,
            opacity_override,
            optical_frost_ring,
            dynamic_seed_hex.as_deref(),
            dynamic_variant.as_deref(),
            hue_nudge_deg,
            chroma_scale,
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
                            rail_layer.set_size(ctx.layout.surface_width as u32, 0);
                        } else {
                            rail_layer.set_size(0, ctx.layout.surface_height as u32);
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
        },
        StageRequest::SetWindowAdjacent { adjacent } => {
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
        StageRequest::SetRailEdge { edge } => match StageEdge::from_slug(&edge) {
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
                        rail_layer.set_size(ctx.layout.surface_width as u32, 0);
                    } else {
                        rail_layer.set_size(0, ctx.layout.surface_height as u32);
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
                            "invalid rail edge '{edge}' (expected left|right|top|bottom)"
                        ),
                    },
                );
            }
        },
        StageRequest::SyncRailState { state } => {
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
                            rail_layer.set_size(ctx.layout.surface_width as u32, 0);
                        } else {
                            rail_layer.set_size(0, ctx.layout.surface_height as u32);
                        }
                        if ctx.rail_ctrl.rail_visible() {
                            *ctx.rail_hidden_committed = false;
                            rail_layer.set_exclusive_zone(ctx.layout.exclusive_zone);
                        } else {
                            rail_layer.set_exclusive_zone(0);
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
        StageRequest::UploadTrayIcon {
            icon_hash,
            width,
            height,
            rgba_b64,
        } => match decode_rgba_base64(&rgba_b64, width, height) {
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
        },
        StageRequest::ShowOsd { state } => {
            if let Some(atlas) = ctx.text_atlas.as_mut() {
                if let Err(err) = ctx.overlay_host.show_osd(
                    &state,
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
                        message: "OSD overlay requires StageRole::Full".to_string(),
                    },
                );
            }
        }
        StageRequest::HideOsd => {
            ctx.overlay_host.hide_osd();
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Ok { message: None });
        }
        StageRequest::ShowTooltip { state } => {
            if let Some(atlas) = ctx.text_atlas.as_mut() {
                if let Err(err) = ctx.overlay_host.show_tooltip(
                    &state,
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
        StageRequest::HideTooltip => {
            ctx.overlay_host.hide_tooltip();
            ctx.ipc_server
                .send_response(client_id, &StageResponse::Ok { message: None });
        }
        StageRequest::SetOutputPolicy {
            policy,
            primary_output,
            focused_output,
        } => {
            ctx.session
                .state
                .output_manager
                .set_policy(policy, primary_output, focused_output);
            let rail_w = rail_cross_thickness_px(ctx.theme, *ctx.active_edge);
            let margin = rail_edge_margin_px(ctx.theme);
            let _ = ctx.multi_output.reconcile(
                &mut ctx.session.state,
                &ctx.session.compositor,
                &ctx.session.qh,
                ctx.egl,
                *ctx.active_edge,
                ctx.role == StageRole::Full,
                rail_w,
                margin,
            );
            *ctx.outputs_dirty = true;
            ctx.ipc_server.send_response(
                client_id,
                &StageResponse::Ok {
                    message: Some(policy.as_str().to_string()),
                },
            );
        }
        StageRequest::Shutdown => {
            ctx.ipc_server.send_response(
                client_id,
                &StageResponse::Ok {
                    message: Some("shutting down".to_string()),
                },
            );
            ctx.ipc_server.flush_pending_writes();
            *ctx.shutdown_via_ipc = true;
        }
    }
    Ok(())
}
