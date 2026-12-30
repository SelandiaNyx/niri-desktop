//! Layer-shell surface setup, stepped blur/input regions, Wayland poll helper, and teardown.
//!
//! - **Managed objects**: `niridesk-wallpaper` (`Layer::Background`) and `niridesk-stage-rail`
//!   (`Layer::Top`), `wp_viewport`, `wp_fractional_scale_v1`, and `ext_background_effect_surface_v1`.
//! - **Safety invariant**: `destroy_session_objects` tears down EGL/GPU handles strictly before
//!   Wayland proxies and disconnecting `Connection`.

use std::io;
use std::os::fd::AsRawFd;
use std::time::Duration;

use niridesk_protocol::stage::StageRole;
use niridesk_wayland::idle_and_effects::{BlurRegionRect, SurfaceBlurEffect};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_surface_v1::Anchor;
use wayland_client::Proxy;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_compositor, wl_surface};
use wayland_client::{Connection, EventQueue, QueueHandle};

use crate::cli::StageEdge;
use crate::layout::{StageSurfaceGeometry, compute_rail_layout};

use super::SQUIRCLE_P;
use super::dispatch::{FeedbackSource, StageWaylandState};
use super::multi_output::safe_u32_size;
use super::primary::{PrimaryLayers, RailBinding};

pub(super) fn edge_anchor(edge: StageEdge) -> Anchor {
    match edge {
        StageEdge::Left => Anchor::Top | Anchor::Bottom | Anchor::Left,
        StageEdge::Right => Anchor::Top | Anchor::Bottom | Anchor::Right,
        StageEdge::Top => Anchor::Top | Anchor::Left | Anchor::Right,
        StageEdge::Bottom => Anchor::Bottom | Anchor::Left | Anchor::Right,
    }
}

pub(super) fn apply_rail_regions(
    state: &StageWaylandState,
    compositor: &wl_compositor::WlCompositor,
    qh: &QueueHandle<StageWaylandState>,
    rail_surface: &wl_surface::WlSurface,
    blur_effect: Option<&SurfaceBlurEffect>,
    layout: &StageSurfaceGeometry,
) -> (usize, usize) {
    // 1. Stepped scanline squircle blur region (eliminates rectangular corner ears & gap bleed).
    let blur_rects = layout.build_squircle_blur_rects(SQUIRCLE_P);
    if let Some(effect) = blur_effect
        && state.blur_supported
    {
        let converted: Vec<BlurRegionRect> = blur_rects
            .iter()
            .map(|r| BlurRegionRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            })
            .collect();
        effect.set_blur_region(compositor, qh, &converted);
    }

    // 2. Pill-only input region (transparent gaps & shadow pad pass pointer clicks through).
    let input_rects = layout.build_input_rects();
    let input_region = compositor.create_region(qh, ());
    for r in &input_rects {
        input_region.add(r.x, r.y, r.width, r.height);
    }
    rail_surface.set_input_region(Some(&input_region));
    input_region.destroy();

    (blur_rects.len(), input_rects.len())
}

pub(super) fn poll_wayland_once(
    conn: &Connection,
    eq: &mut EventQueue<StageWaylandState>,
    state: &mut StageWaylandState,
    timeout: Duration,
) -> Result<(), String> {
    conn.flush()
        .map_err(|err| format!("wayland flush failed: {err}"))?;
    if let Some(guard) = eq.prepare_read() {
        let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` references the live Wayland socket FD owned by `guard`.
        let rc = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
        if rc > 0 && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(format!("wayland read failed: {e}")),
            }
        } else {
            drop(guard);
        }
    }
    eq.dispatch_pending(state)
        .map_err(|err| format!("wayland dispatch failed: {err}"))?;
    Ok(())
}

pub(super) struct StageSessionObjects {
    pub(super) primary: PrimaryLayers,
    pub(super) conn: Connection,
    pub(super) eq: EventQueue<StageWaylandState>,
    pub(super) qh: QueueHandle<StageWaylandState>,
    pub(super) state: StageWaylandState,
    pub(super) compositor: wl_compositor::WlCompositor,
}

pub(super) fn setup_stage_session(
    role: StageRole,
    edge: StageEdge,
    rail_width_px: i32,
    margin_px: i32,
    shadow_pad_px: i32,
    exclusive_zone_override: Option<i32>,
) -> Result<(StageSessionObjects, StageSurfaceGeometry, i32), String> {
    let conn = Connection::connect_to_env()
        .map_err(|err| format!("failed to connect to Wayland display: {err}"))?;
    let mut eq = conn.new_event_queue::<StageWaylandState>();
    let qh = eq.handle();
    let mut state = StageWaylandState::new();

    let _registry = conn.display().get_registry(&qh, ());
    eq.roundtrip(&mut state)
        .map_err(|err| format!("wayland registry roundtrip 1 failed: {err}"))?;
    eq.roundtrip(&mut state)
        .map_err(|err| format!("wayland registry roundtrip 2 failed: {err}"))?;

    let compositor = state
        .compositor
        .clone()
        .ok_or_else(|| "compositor missing required wl_compositor".to_string())?;
    let registry = state
        .output_manager
        .primary_registry_name()
        .ok_or_else(|| "no Wayland outputs are available".to_string())?;
    let mut primary = PrimaryLayers::bind(
        &state,
        &compositor,
        &qh,
        registry,
        true,
        (role == StageRole::Full).then_some(RailBinding {
            edge,
            rail_width_px,
            margin_px,
            shadow_pad_px,
            exclusive_zone_override,
        }),
    )?;
    state.activate_primary(
        Some(registry),
        primary.rail.as_ref().map(|r| &r.surface).map(Proxy::id),
    );

    // Roundtrip until active surfaces are configured and `main_device` feedback completes.
    for _ in 0..4 {
        eq.roundtrip(&mut state)
            .map_err(|err| format!("wayland configure roundtrip failed: {err}"))?;
        let rail_ready = role == StageRole::Wallpaper
            || state
                .rail_views
                .get(&registry)
                .is_some_and(|view| view.configured.is_some());
        if state.bg_configured && rail_ready && state.dmabuf_feedback_done {
            break;
        }
    }

    // Fallback to `get_default_feedback` if surface feedback did not yield `main_device`.
    if state.main_device_dev_t.is_none()
        && let Some(dmabuf) = state.dmabuf.as_ref()
    {
        if let Some(old) = primary.dmabuf_feedback.take() {
            old.destroy();
        }
        state.dmabuf_feedback_done = false;
        primary.dmabuf_feedback = Some(dmabuf.get_default_feedback(&qh, FeedbackSource::Default));
        for _ in 0..2 {
            eq.roundtrip(&mut state)
                .map_err(|err| format!("wayland default feedback roundtrip failed: {err}"))?;
            if state.dmabuf_feedback_done {
                break;
            }
        }
    }

    let layout = compute_rail_layout(
        edge,
        state.bg_logical_w,
        state.bg_logical_h,
        rail_width_px,
        margin_px,
        shadow_pad_px,
        0.0,
    );
    let effective_ez = exclusive_zone_override.unwrap_or(layout.exclusive_zone);
    if let Some(rail_layer_surface) = primary.rail.as_ref().and_then(|r| r.layer.as_ref()) {
        rail_layer_surface.set_exclusive_zone(effective_ez);
        if edge.is_vertical() {
            rail_layer_surface.set_size(safe_u32_size(layout.surface_width), 0);
        } else {
            rail_layer_surface.set_size(0, safe_u32_size(layout.surface_height));
        }
        state.layout = Some(layout.clone());
    }

    let session = StageSessionObjects {
        conn,
        eq,
        qh,
        state,
        compositor,
        primary,
    };

    Ok((session, layout, effective_ez))
}

pub(super) fn destroy_session_objects(mut session: StageSessionObjects) {
    session.state.rail_views.clear();
    drop(session.primary);
    session.state.release_outputs();
    let _ = session.conn.flush();
}
