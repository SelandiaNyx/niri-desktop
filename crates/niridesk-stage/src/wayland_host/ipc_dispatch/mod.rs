//! NDJSON `StageRequest` dispatcher for `niridesk-stage`'s daemon event loop.
//!
//! Extracted from `wayland_host/mod.rs` (`AGENTS.md` Rule 3 Boy-Scout split) so the main
//! `libc::poll()` loop stays focused on frame pacing and strict teardown ordering while this
//! module handles all IPC mutations.
//!
//! # Submodules
//! - `session_control`: `Ping`, `Subscribe`, `SetOutputPolicy`, `Shutdown`.
//! - `wallpaper_theme`: `LoadWallpaper`, `ClearWallpaper`, `SetDisplayPrefs`, `SetTheme`,
//!   `SetWindowAdjacent`.
//! - `rail_and_overlays`: `SetRailEdge`, `SyncRailState`, `UploadTrayIcon`, `ShowOsd`/`HideOsd`,
//!   `ShowTooltip`/`HideTooltip`.
//!
//! # Non-Responsibilities & Isolation
//! - Zero-GTK / Zero-`tokio`; preserves strict Idle 0 FPS and `main_device` reporting semantics.

mod rail_and_overlays;
mod session_control;
mod wallpaper_theme;

use niridesk_design::ResolvedTheme;
use niridesk_protocol::stage::{StageRequest, StageRole};

use crate::cli::StageEdge;
use crate::egl_device::{StageEglContext, StageWindowSurface};
use crate::ffi::text_atlas::TextAtlas;
use crate::gpu_pipeline::StageGpuPipeline;
use crate::ipc_server::StageIpcServer;
use crate::layout::StageSurfaceGeometry;
use crate::physics::AdaptiveRefractionController;
use crate::rail::StageRailController;

use super::multi_output::SecondaryOutputHost;
use super::overlays::StageOverlayHost;
use super::surfaces::StageSessionObjects;
use wallpaper_theme::SetThemeParams;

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
        StageRequest::Ping => session_control::handle_ping(ctx, client_id),
        StageRequest::InspectRailPlacement => session_control::handle_placement(ctx, client_id),
        StageRequest::Subscribe => session_control::handle_subscribe(ctx, client_id),
        StageRequest::LoadWallpaper { path, display } => {
            wallpaper_theme::handle_load_wallpaper(ctx, client_id, path, display)?;
        }
        StageRequest::ClearWallpaper => wallpaper_theme::handle_clear_wallpaper(ctx, client_id),
        StageRequest::RetireDefaultWallpaper => {
            wallpaper_theme::handle_retire(ctx, client_id, None)
        }
        StageRequest::RetireWallpaperImage { path } => {
            wallpaper_theme::handle_retire(ctx, client_id, Some(&path))
        }
        StageRequest::SetDisplayPrefs { display } => {
            wallpaper_theme::handle_set_display_prefs(ctx, client_id, display);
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
        } => wallpaper_theme::handle_set_theme(
            ctx,
            client_id,
            SetThemeParams {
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
            },
        ),
        StageRequest::SetWindowAdjacent { adjacent } => {
            wallpaper_theme::handle_set_window_adjacent(ctx, client_id, adjacent);
        }
        StageRequest::SetRailEdge { edge } => {
            rail_and_overlays::handle_set_rail_edge(ctx, client_id, edge);
        }
        StageRequest::SyncRailState { state } => {
            rail_and_overlays::handle_sync_rail_state(ctx, client_id, state);
        }
        StageRequest::UploadTrayIcon {
            icon_hash,
            width,
            height,
            rgba_b64,
        } => {
            rail_and_overlays::handle_upload_tray_icon(
                ctx, client_id, icon_hash, width, height, rgba_b64,
            );
        }
        StageRequest::ShowOsd { state } => {
            rail_and_overlays::handle_show_osd(ctx, client_id, &state);
        }
        StageRequest::HideOsd => rail_and_overlays::handle_hide_osd(ctx, client_id),
        StageRequest::ShowTooltip { state } => {
            rail_and_overlays::handle_show_tooltip(ctx, client_id, &state);
        }
        StageRequest::HideTooltip => rail_and_overlays::handle_hide_tooltip(ctx, client_id),
        StageRequest::SetOutputPolicy {
            policy,
            primary_output,
            focused_output,
        } => {
            session_control::handle_set_output_policy(
                ctx,
                client_id,
                policy,
                primary_output,
                focused_output,
            );
        }
        StageRequest::Shutdown => session_control::handle_shutdown(ctx, client_id),
    }
    Ok(())
}
