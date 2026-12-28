//! Session lifecycle, health query, and multi-output policy IPC handlers for `niridesk-stage`.
//!
//! # Responsibilities
//! - Handles `Ping` (reporting `main_device_matches`, `swap_interval`, active surface state, and
//!   output snapshot), `Subscribe`, `SetOutputPolicy`, and `Shutdown`.
//!
//! # Non-Responsibilities & Isolation
//! - Does NOT decode images, mutate themes, or touch rail icons/overlays.
//! - Zero-GTK / Zero-`tokio`; preserves strict Idle 0 FPS and `main_device` verification reporting.

use niridesk_protocol::stage::{StageRailOutputPolicy, StageResponse, StageRole};

use crate::rail::{rail_cross_thickness_px, rail_edge_margin_px};

use super::DaemonIpcCtx;

/// Reply with daemon diagnostics including `main_device_matches`, scale, and output policy.
pub(super) fn handle_ping(ctx: &mut DaemonIpcCtx<'_>, client_id: usize) {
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

/// Register the requesting IPC client for asynchronous `StageEvent` broadcasts.
pub(super) fn handle_subscribe(ctx: &mut DaemonIpcCtx<'_>, client_id: usize) {
    ctx.ipc_server.mark_subscriber(client_id);
    ctx.ipc_server
        .send_response(client_id, &StageResponse::Subscribed);
}

/// Update `OutputManager` multi-monitor placement policy and reconcile secondary surfaces.
pub(super) fn handle_set_output_policy(
    ctx: &mut DaemonIpcCtx<'_>,
    client_id: usize,
    policy: StageRailOutputPolicy,
    primary_output: Option<String>,
    focused_output: Option<String>,
) {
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

/// Acknowledge shutdown, flush pending IPC writes, and signal the daemon loop to exit cleanly.
pub(super) fn handle_shutdown(ctx: &mut DaemonIpcCtx<'_>, client_id: usize) {
    ctx.ipc_server.send_response(
        client_id,
        &StageResponse::Ok {
            message: Some("shutting down".to_string()),
        },
    );
    ctx.ipc_server.flush_pending_writes();
    *ctx.shutdown_via_ipc = true;
}
