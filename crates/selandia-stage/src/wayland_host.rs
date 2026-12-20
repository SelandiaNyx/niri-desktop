//! Pure Wayland client host, layer-shell orchestrator, smoke harness, and daemon event loop.
//!
//! # Responsibilities
//! - Binds `wl_compositor`, `wl_seat` (+ `wl_pointer` hit-testing), `zwlr_layer_shell_v1`,
//!   `ext_background_effect_manager_v1` (checking `CAPABILITY_BLUR`),
//!   `wp_fractional_scale_manager_v1`, `wp_viewporter`, `wp_presentation` (v<=2), and
//!   `zwp_linux_dmabuf_v1` (v<=5, capturing `main_device` `dev_t` BEFORE EGL initialization).
//! - Creates the static `Layer::Background` (`selandia-wallpaper`, empty input region,
//!   `exclusive_zone = -1`) and single tight-edge `Layer::Top` (`selandia-rail`,
//!   `exclusive_zone = rail_width_px + margin_px` excluding `shadow_pad_px`).
//! - Applies atomic per-frame stepped scanline squircle `ext_background_effect_surface_v1` blur
//!   regions and pill-only `wl_surface::set_input_region` masks for 100% click-through gaps.
//! - Drives rendering strictly via `wl_surface::frame` callbacks + `eglSwapInterval(0)` and stops
//!   requesting frames once settled so idle CPU stays near 0%.
//! - Collects live `wp_presentation`, `CLOCK_PROCESS_CPUTIME_ID`, `/proc/self/smaps_rollup`,
//!   `/proc/self/status`, and `/proc/self/fdinfo` DMA-BUF metrics for [`StageSmokeReport`].
//!
//! # Non-Responsibilities
//! - Does NOT spawn subprocesses, touch GTK/GDK/libmpv, or hardcode output names / PCI paths.
//!
//! # Safety & Invariants
//! - Drops [`StageGpuPipeline`], [`StageWindowSurface`] handles, and [`StageEglContext`] strictly
//!   BEFORE destroying Wayland proxies and disconnecting [`Connection`].

use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use selandia_design::{ColorMode, EyeCareMode, default_preset};
use selandia_wayland::dmabuf_device::decode_dmabuf_dev_t;
use selandia_wayland::idle_and_effects::{
    BlurRegionRect, SurfaceBlurEffect, capabilities_support_blur,
};
use selandia_wayland::official::ext_background_effect_v1::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use selandia_wayland::official::wp_fractional_scale_v1::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use selandia_wayland::official::wp_presentation::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use selandia_wayland::official::wp_viewporter::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use selandia_wayland::official::zwp_linux_dmabuf_v1::{
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use selandia_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use serde::Serialize;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{
    wl_callback, wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};

use crate::cli::{SmokeNestedOptions, StageDaemonOptions, StageEdge};
use crate::egl_device::StageEglContext;
use crate::ffi::image_io::{decode_image_file, generate_procedural_wallpaper_rgba};
use crate::ffi::pipewire::PipewireMonitor;
use crate::gpu_pipeline::StageGpuPipeline;
use crate::layout::{PointerHitResult, StageSurfaceGeometry, compute_rail_layout};
use crate::physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};

const BTN_LEFT: u32 = 0x110;
const SQUIRCLE_P: f32 = 4.0;
const RAIL_NAMESPACE: &str = "selandia-rail";
const WALLPAPER_NAMESPACE: &str = "selandia-wallpaper";

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
}

fn install_shutdown_handlers() {
    SHUTDOWN_REQUESTED.store(false, Ordering::Release);
    // SAFETY: `handle_shutdown_signal` only performs an async-signal-safe atomic store.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_shutdown_signal as *const () as usize;
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
}

/// JSON report emitted by `selandia-stage --smoke-nested`.
#[derive(Debug, Clone, Serialize)]
pub struct StageSmokeReport {
    pub main_device_dev_t: Option<u64>,
    pub main_device_render_node: Option<String>,
    pub bound_render_node: Option<String>,
    pub main_device_matches_bound: bool,
    pub gl_renderer: String,
    pub gl_version: String,
    pub egl_version: String,
    pub swap_interval: i32,
    pub gbm_probe_ok: bool,
    pub gbm_probe_detail: String,
    pub blur_capability_supported: bool,
    pub inherited_drm_fds: Vec<String>,
    pub self_opened_non_main_drm_fds: usize,
    pub self_opened_non_main_drm_fd_list: Vec<String>,
    pub edge: String,
    pub output_logical_size: [i32; 2],
    pub rail_surface_logical_size: [i32; 2],
    pub fractional_scale_120: u32,
    pub exclusive_zone: i32,
    pub squircle_blur_rect_count: usize,
    pub input_rect_count: usize,
    pub window_adjacent: bool,
    pub adaptive_fade_factor: f32,
    pub effective_refraction_px: f32,
    pub fresnel_strength: f32,
    pub edge_luma_p95: [f32; 4],
    pub mean_luma: f32,
    pub frames_requested: u32,
    pub frames_submitted: u32,
    pub frames_presented: u32,
    pub discarded: u32,
    pub pbo_readbacks_ok: u64,
    pub gl_finish_stalls: u64,
    pub stray_frame_cbs: u32,
    pub idle_ms: u64,
    pub idle_cpu_pct: f64,
    pub active_cpu_ms: f64,
    pub pointer_enters: u32,
    pub pill_clicks: u32,
    pub gap_clicks: u32,
    pub shadow_pad_clicks: u32,
    pub rss_mib: f64,
    pub pss_mib: f64,
    pub private_dirty_mib: f64,
    pub threads: u32,
    pub dmabuf_fd_count: usize,
    pub dmabuf_total_mib: f64,
    pub wl_display_error: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceKind {
    Background,
    Rail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeedbackSource {
    Surface,
    Default,
}

struct StageWaylandState {
    compositor: Option<wl_compositor::WlCompositor>,
    layer_shell: Option<ZwlrLayerShellV1>,
    bg_effect_mgr: Option<ExtBackgroundEffectManagerV1>,
    fractional_mgr: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    presentation: Option<WpPresentation>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    _outputs: Vec<wl_output::WlOutput>,

    blur_supported: bool,
    bg_configured: bool,
    bg_logical_w: i32,
    bg_logical_h: i32,
    rail_configured: bool,
    rail_logical_w: i32,
    rail_logical_h: i32,
    rail_closed: bool,

    rail_surface_id: Option<wayland_client::backend::ObjectId>,
    fractional_scale_120: u32,

    main_device_dev_t: Option<u64>,
    dmabuf_feedback_done: bool,

    rail_frame_cb_pending: bool,
    rail_frame_cb_ready: bool,
    in_idle_phase: bool,
    stray_frame_cbs: u32,

    frames_presented: u32,
    frames_discarded: u32,
    presentation_pending: u32,

    layout: Option<StageSurfaceGeometry>,
    pointer_on_rail: bool,
    cursor_x: f64,
    cursor_y: f64,
    pointer_enters: u32,
    pill_clicks: u32,
    gap_clicks: u32,
    shadow_pad_clicks: u32,
    needs_redraw: bool,
}

impl StageWaylandState {
    fn new() -> Self {
        Self {
            compositor: None,
            layer_shell: None,
            bg_effect_mgr: None,
            fractional_mgr: None,
            viewporter: None,
            presentation: None,
            dmabuf: None,
            seat: None,
            pointer: None,
            _outputs: Vec::new(),
            blur_supported: false,
            bg_configured: false,
            bg_logical_w: 1280,
            bg_logical_h: 720,
            rail_configured: false,
            rail_logical_w: 72,
            rail_logical_h: 720,
            rail_closed: false,
            rail_surface_id: None,
            fractional_scale_120: 120,
            main_device_dev_t: None,
            dmabuf_feedback_done: false,
            rail_frame_cb_pending: false,
            rail_frame_cb_ready: false,
            in_idle_phase: false,
            stray_frame_cbs: 0,
            frames_presented: 0,
            frames_discarded: 0,
            presentation_pending: 0,
            layout: None,
            pointer_on_rail: false,
            cursor_x: 0.0,
            cursor_y: 0.0,
            pointer_enters: 0,
            pill_clicks: 0,
            gap_clicks: 0,
            shadow_pad_clicks: 0,
            needs_redraw: false,
        }
    }

    fn phys_size(&self, logical_w: i32, logical_h: i32) -> (i32, i32) {
        let scale = f64::from(self.fractional_scale_120.max(60)) / 120.0;
        let pw = (f64::from(logical_w.max(1)) * scale).round().max(1.0) as i32;
        let ph = (f64::from(logical_h.max(1)) * scale).round().max(1.0) as i32;
        (pw, ph)
    }
}

delegate_noop!(StageWaylandState: ignore wl_compositor::WlCompositor);
delegate_noop!(StageWaylandState: ignore wl_surface::WlSurface);
delegate_noop!(StageWaylandState: ignore wl_region::WlRegion);
delegate_noop!(StageWaylandState: ignore wl_output::WlOutput);
delegate_noop!(StageWaylandState: ignore ZwlrLayerShellV1);
delegate_noop!(StageWaylandState: ignore ExtBackgroundEffectSurfaceV1);
delegate_noop!(StageWaylandState: ignore WpFractionalScaleManagerV1);
delegate_noop!(StageWaylandState: ignore WpViewporter);
delegate_noop!(StageWaylandState: ignore WpViewport);
delegate_noop!(StageWaylandState: ignore ZwpLinuxDmabufV1);

impl Dispatch<wl_registry::WlRegistry, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" if state.compositor.is_none() => {
                state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
            }
            "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
            }
            "ext_background_effect_manager_v1" if state.bg_effect_mgr.is_none() => {
                state.bg_effect_mgr = Some(registry.bind(name, version.min(1), qh, ()));
            }
            "wp_fractional_scale_manager_v1" if state.fractional_mgr.is_none() => {
                state.fractional_mgr = Some(registry.bind(name, version.min(1), qh, ()));
            }
            "wp_viewporter" if state.viewporter.is_none() => {
                state.viewporter = Some(registry.bind(name, version.min(1), qh, ()));
            }
            "wp_presentation" if state.presentation.is_none() => {
                state.presentation = Some(registry.bind(name, version.min(2), qh, ()));
            }
            "zwp_linux_dmabuf_v1" if state.dmabuf.is_none() && version >= 4 => {
                // Bind <= v5 so `main_device` is emitted cleanly on v4/v5/v6+ compositors.
                state.dmabuf = Some(registry.bind(name, version.min(5), qh, ()));
            }
            "wl_seat" if state.seat.is_none() => {
                state.seat = Some(registry.bind(name, version.min(7), qh, ()));
            }
            "wl_output" => {
                let out = registry.bind(name, version.min(4), qh, ());
                state._outputs.push(out);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            } else if !caps.contains(wl_seat::Capability::Pointer)
                && let Some(ptr) = state.pointer.take()
            {
                ptr.release();
                state.pointer_on_rail = false;
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                if state
                    .rail_surface_id
                    .as_ref()
                    .is_some_and(|id| *id == surface.id())
                {
                    state.pointer_on_rail = true;
                    state.pointer_enters += 1;
                    state.cursor_x = surface_x;
                    state.cursor_y = surface_y;
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Leave { surface, .. } => {
                if state
                    .rail_surface_id
                    .as_ref()
                    .is_some_and(|id| *id == surface.id())
                {
                    state.pointer_on_rail = false;
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if state.pointer_on_rail {
                    state.cursor_x = surface_x;
                    state.cursor_y = surface_y;
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                if state.pointer_on_rail
                    && button == BTN_LEFT
                    && matches!(btn_state, WEnum::Value(wl_pointer::ButtonState::Pressed))
                    && let Some(layout) = state.layout.as_ref()
                {
                    match layout.hit_test(state.cursor_x, state.cursor_y) {
                        PointerHitResult::Pill(_) => {
                            state.pill_clicks += 1;
                            state.needs_redraw = true;
                        }
                        PointerHitResult::TransparentGap => {
                            state.gap_clicks += 1;
                        }
                        PointerHitResult::ShadowPad => {
                            state.shadow_pad_clicks += 1;
                        }
                        PointerHitResult::Outside => {}
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, SurfaceKind> for StageWaylandState {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        kind: &SurfaceKind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer_surface.ack_configure(serial);
                match kind {
                    SurfaceKind::Background => {
                        if width > 0 {
                            state.bg_logical_w = width as i32;
                        }
                        if height > 0 {
                            state.bg_logical_h = height as i32;
                        }
                        state.bg_configured = true;
                    }
                    SurfaceKind::Rail => {
                        if width > 0 {
                            state.rail_logical_w = width as i32;
                        }
                        if height > 0 {
                            state.rail_logical_h = height as i32;
                        }
                        state.rail_configured = true;
                    }
                }
            }
            zwlr_layer_surface_v1::Event::Closed if *kind == SurfaceKind::Rail => {
                state.rail_closed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            state.blur_supported = capabilities_support_blur(flags);
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
        {
            state.fractional_scale_120 = scale;
            state.needs_redraw = true;
        }
    }
}

impl Dispatch<WpPresentation, ()> for StageWaylandState {
    fn event(
        _: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let _ = event;
    }
}

impl Dispatch<WpPresentationFeedback, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented { .. } => {
                state.frames_presented += 1;
                state.presentation_pending = state.presentation_pending.saturating_sub(1);
            }
            wp_presentation_feedback::Event::Discarded => {
                state.frames_discarded += 1;
                state.presentation_pending = state.presentation_pending.saturating_sub(1);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, FeedbackSource> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        _src: &FeedbackSource,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => {
                if let Some(dev_t) = decode_dmabuf_dev_t(&device) {
                    state.main_device_dev_t = Some(dev_t);
                }
            }
            zwp_linux_dmabuf_feedback_v1::Event::FormatTable { fd, .. } => {
                // Close format-table FD immediately; only `main_device` is needed for EGL gating.
                drop(fd);
            }
            zwp_linux_dmabuf_feedback_v1::Event::Done => {
                state.dmabuf_feedback_done = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, SurfaceKind> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        kind: &SurfaceKind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && *kind == SurfaceKind::Rail
        {
            if state.in_idle_phase {
                state.stray_frame_cbs += 1;
            }
            state.rail_frame_cb_pending = false;
            state.rail_frame_cb_ready = true;
        }
    }
}

fn edge_anchor(edge: StageEdge) -> Anchor {
    match edge {
        StageEdge::Left => Anchor::Top | Anchor::Bottom | Anchor::Left,
        StageEdge::Right => Anchor::Top | Anchor::Bottom | Anchor::Right,
        StageEdge::Top => Anchor::Top | Anchor::Left | Anchor::Right,
        StageEdge::Bottom => Anchor::Bottom | Anchor::Left | Anchor::Right,
    }
}

fn apply_rail_regions(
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

fn poll_wayland_once(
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

struct StageSessionObjects {
    conn: Connection,
    eq: EventQueue<StageWaylandState>,
    qh: QueueHandle<StageWaylandState>,
    state: StageWaylandState,
    compositor: wl_compositor::WlCompositor,
    bg_wl_surface: wl_surface::WlSurface,
    bg_layer_surface: ZwlrLayerSurfaceV1,
    bg_viewport: Option<WpViewport>,
    rail_wl_surface: wl_surface::WlSurface,
    rail_layer_surface: ZwlrLayerSurfaceV1,
    rail_viewport: Option<WpViewport>,
    rail_blur_effect: Option<SurfaceBlurEffect>,
    rail_frac_scale: Option<WpFractionalScaleV1>,
    dmabuf_feedback: Option<ZwpLinuxDmabufFeedbackV1>,
}

fn setup_stage_session(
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
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or_else(|| "compositor missing required zwlr_layer_shell_v1".to_string())?;

    // 1. Static background wallpaper surface (empty 0×0 input region, exclusive_zone = -1).
    let bg_wl_surface = compositor.create_surface(&qh, ());
    let empty_region = compositor.create_region(&qh, ());
    bg_wl_surface.set_input_region(Some(&empty_region));
    empty_region.destroy();

    let bg_layer_surface = layer_shell.get_layer_surface(
        &bg_wl_surface,
        None,
        Layer::Background,
        WALLPAPER_NAMESPACE.to_string(),
        &qh,
        SurfaceKind::Background,
    );
    bg_layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    bg_layer_surface.set_exclusive_zone(-1);
    bg_layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
    bg_layer_surface.set_size(0, 0);
    bg_wl_surface.commit();

    // 2. Single tight-edge optical Rail surface.
    let initial_ez = exclusive_zone_override.unwrap_or(rail_width_px + margin_px);
    let thickness = (rail_width_px + margin_px + shadow_pad_px).max(16);
    let rail_wl_surface = compositor.create_surface(&qh, ());
    state.rail_surface_id = Some(rail_wl_surface.id());

    let rail_layer_surface = layer_shell.get_layer_surface(
        &rail_wl_surface,
        None,
        Layer::Top,
        RAIL_NAMESPACE.to_string(),
        &qh,
        SurfaceKind::Rail,
    );
    rail_layer_surface.set_anchor(edge_anchor(edge));
    if edge.is_vertical() {
        rail_layer_surface.set_size(thickness as u32, 0);
    } else {
        rail_layer_surface.set_size(0, thickness as u32);
    }
    rail_layer_surface.set_exclusive_zone(initial_ez);
    rail_layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);

    let bg_viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&bg_wl_surface, &qh, ()));
    let rail_viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&rail_wl_surface, &qh, ()));
    let rail_frac_scale = state
        .fractional_mgr
        .as_ref()
        .map(|fm| fm.get_fractional_scale(&rail_wl_surface, &qh, ()));
    let rail_blur_effect = state
        .bg_effect_mgr
        .as_ref()
        .map(|mgr| SurfaceBlurEffect::bind(mgr, &rail_wl_surface, &qh));

    // Request surface DMA-BUF feedback BEFORE EGL initialization (Edge Gate B).
    let mut dmabuf_feedback = state
        .dmabuf
        .as_ref()
        .map(|d| d.get_surface_feedback(&rail_wl_surface, &qh, FeedbackSource::Surface));

    rail_wl_surface.commit();

    // Roundtrip until both surfaces are configured and `main_device` feedback completes.
    for _ in 0..4 {
        eq.roundtrip(&mut state)
            .map_err(|err| format!("wayland configure roundtrip failed: {err}"))?;
        if state.bg_configured && state.rail_configured && state.dmabuf_feedback_done {
            break;
        }
    }

    // Fallback to `get_default_feedback` if surface feedback did not yield `main_device`.
    if state.main_device_dev_t.is_none()
        && let Some(dmabuf) = state.dmabuf.as_ref()
    {
        if let Some(old) = dmabuf_feedback.take() {
            old.destroy();
        }
        state.dmabuf_feedback_done = false;
        dmabuf_feedback = Some(dmabuf.get_default_feedback(&qh, FeedbackSource::Default));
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
    rail_layer_surface.set_exclusive_zone(effective_ez);
    if edge.is_vertical() {
        rail_layer_surface.set_size(layout.surface_width as u32, 0);
    } else {
        rail_layer_surface.set_size(0, layout.surface_height as u32);
    }
    state.layout = Some(layout.clone());

    let session = StageSessionObjects {
        conn,
        eq,
        qh,
        state,
        compositor,
        bg_wl_surface,
        bg_layer_surface,
        bg_viewport,
        rail_wl_surface,
        rail_layer_surface,
        rail_viewport,
        rail_blur_effect,
        rail_frac_scale,
        dmabuf_feedback,
    };

    Ok((session, layout, effective_ez))
}

/// Run the isolated nested compositor smoke test and return a structured [`StageSmokeReport`].
pub fn run_smoke_nested(opts: &SmokeNestedOptions) -> Result<StageSmokeReport, String> {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

    let (mut session, mut layout, effective_ez) = setup_stage_session(
        opts.edge,
        opts.rail_width_px,
        opts.margin_px,
        opts.shadow_pad_px,
        opts.exclusive_zone_override,
    )?;

    let wl_display_ptr = session.conn.backend().display_ptr().cast();
    // SAFETY: `wl_display_ptr` lives inside `session.conn`, which stays alive until AFTER `egl`,
    // `bg_surface`, `rail_surface`, and `pipeline` are dropped explicitly below.
    let egl = unsafe { StageEglContext::new(wl_display_ptr, session.state.main_device_dev_t)? };

    let (bg_phys_w, bg_phys_h) = session
        .state
        .phys_size(session.state.bg_logical_w, session.state.bg_logical_h);
    let (rail_phys_w, rail_phys_h) = session
        .state
        .phys_size(layout.surface_width, layout.surface_height);

    // SAFETY: `wl_surface` handles live in `session` and outlive both EGL surfaces.
    let bg_surface = unsafe {
        egl.create_window_surface(
            session.bg_wl_surface.id().as_ptr().cast(),
            bg_phys_w,
            bg_phys_h,
        )?
    };
    let mut rail_surface = unsafe {
        egl.create_window_surface(
            session.rail_wl_surface.id().as_ptr().cast(),
            rail_phys_w,
            rail_phys_h,
        )?
    };

    egl.make_current(&rail_surface)?;
    // SAFETY: `rail_surface` context is current on this thread.
    let mut pipeline = unsafe { StageGpuPipeline::new()? };

    let wallpaper_img = match opts.wallpaper_path.as_deref() {
        Some(path) => match decode_image_file(path) {
            Ok(img) => img,
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "wallpaper decode failed; using procedural fallback");
                generate_procedural_wallpaper_rgba(
                    bg_phys_w.min(1920) as u32,
                    bg_phys_h.min(1080) as u32,
                    &theme,
                )
            }
        },
        None => generate_procedural_wallpaper_rgba(
            bg_phys_w.min(1920) as u32,
            bg_phys_h.min(1080) as u32,
            &theme,
        ),
    };
    pipeline.upload_wallpaper(wallpaper_img)?;
    pipeline.ensure_blur_pyramid(bg_phys_w, bg_phys_h)?;

    // Render static background wallpaper surface once.
    egl.make_current(&bg_surface)?;
    if let Some(vp) = session.bg_viewport.as_ref() {
        vp.set_destination(session.state.bg_logical_w, session.state.bg_logical_h);
    }
    pipeline.render_background_surface(bg_phys_w, bg_phys_h, &theme);
    egl.swap_buffers(&bg_surface)?;

    // Switch back to the single tight-edge Rail surface (enforces `eglSwapInterval(0)`).
    egl.make_current(&rail_surface)?;
    if let Some(vp) = session.rail_viewport.as_ref() {
        vp.set_destination(layout.surface_width, layout.surface_height);
    }
    let (mut blur_rect_count, mut input_rect_count) = apply_rail_regions(
        &session.state,
        &session.compositor,
        &session.qh,
        &session.rail_wl_surface,
        session.rail_blur_effect.as_ref(),
        &layout,
    );

    let mut adaptive_ctrl = AdaptiveRefractionController::new(opts.window_adjacent);
    adaptive_ctrl.snap_if_adjacent();
    let mut morph_spring = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
    let animate_morph = opts.exclusive_zone_override.is_none();
    let fft_zero = [0.0_f32; 32];

    let active_cpu_start = process_cpu_time_ns();
    let mut frames_submitted: u32 = 0;
    let mut last_frame_at = Instant::now();
    let mut emitted_ready = false;

    for frame_idx in 0..opts.frames {
        let now = Instant::now();
        let dt = now
            .duration_since(last_frame_at)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.1);
        last_frame_at = now;

        // Exercise subtle morph animation only when NOT in click-through test mode so virtual
        // pointer coordinates match the emitted pill rectangles deterministically.
        if animate_morph {
            if frame_idx == 1 {
                morph_spring.set_target(0.22);
            } else if frame_idx == opts.frames / 2 {
                morph_spring.set_target(0.0);
            }
            let morph = morph_spring.step(dt, false);
            layout = compute_rail_layout(
                opts.edge,
                session.state.bg_logical_w,
                session.state.bg_logical_h,
                opts.rail_width_px,
                opts.margin_px,
                opts.shadow_pad_px,
                morph,
            );
            session.state.layout = Some(layout.clone());
            let (bc, ic) = apply_rail_regions(
                &session.state,
                &session.compositor,
                &session.qh,
                &session.rail_wl_surface,
                session.rail_blur_effect.as_ref(),
                &layout,
            );
            blur_rect_count = bc;
            input_rect_count = ic;
        }

        let fade = adaptive_ctrl.step(dt, false);
        pipeline.step_async_color_field(f64::from(dt), true);

        let (cur_rail_w, cur_rail_h) = session
            .state
            .phys_size(layout.surface_width, layout.surface_height);
        if cur_rail_w != rail_surface.width() || cur_rail_h != rail_surface.height() {
            egl.resize_window_surface(&mut rail_surface, cur_rail_w, cur_rail_h);
        }
        if let Some(vp) = session.rail_viewport.as_ref() {
            vp.set_destination(layout.surface_width, layout.surface_height);
        }

        let cursor_xy = if session.state.pointer_on_rail {
            [session.state.cursor_x as f32, session.state.cursor_y as f32]
        } else {
            let sweep = (frame_idx as f32 / opts.frames.max(1) as f32)
                * layout.surface_height as f32;
            [layout.rail_width_px as f32 * 0.5, sweep]
        };

        let _ = pipeline.render_rail_surface(
            rail_surface.width(),
            rail_surface.height(),
            &layout,
            &theme,
            fade,
            0.0,
            cursor_xy,
            &fft_zero,
        );

        // Request next `wl_surface::frame` callback ONLY for active frames (stop on last frame so
        // idle produces strictly 0 stray callbacks).
        let req_frame_cb = frame_idx + 1 < opts.frames;
        if req_frame_cb {
            let _cb = session
                .rail_wl_surface
                .frame(&session.qh, SurfaceKind::Rail);
            session.state.rail_frame_cb_pending = true;
            session.state.rail_frame_cb_ready = false;
        }

        if let Some(pres) = session.state.presentation.as_ref() {
            let _fb = pres.feedback(&session.rail_wl_surface, &session.qh, ());
            session.state.presentation_pending += 1;
        }

        egl.swap_buffers(&rail_surface)?;
        frames_submitted += 1;

        if !emitted_ready {
            emitted_ready = true;
            let pills_json: Vec<[i32; 4]> = layout
                .pills
                .iter()
                .map(|p| [p.rect.x, p.rect.y, p.rect.width, p.rect.height])
                .collect();
            let ready = serde_json::json!({
                "output_logical_w": session.state.bg_logical_w,
                "output_logical_h": session.state.bg_logical_h,
                "log_width": layout.surface_width,
                "log_height": layout.surface_height,
                "exclusive_zone": effective_ez,
                "pills": pills_json,
            });
            eprintln!("STAGE_READY {ready}");
        }

        if req_frame_cb {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !session.state.rail_frame_cb_ready && Instant::now() < deadline {
                poll_wayland_once(
                    &session.conn,
                    &mut session.eq,
                    &mut session.state,
                    Duration::from_millis(50),
                )?;
            }
            if !session.state.rail_frame_cb_ready {
                return Err(format!(
                    "timed out waiting for wl_surface::frame callback at frame {frame_idx}"
                ));
            }
        }
    }

    // Drain any in-flight `wp_presentation` feedback + final async PBO readback before measuring
    // the strict idle silence window.
    let drain_deadline = Instant::now() + Duration::from_millis(250);
    while (session.state.presentation_pending > 0 || session.state.rail_frame_cb_pending)
        && Instant::now() < drain_deadline
    {
        pipeline.step_async_color_field(0.016, false);
        poll_wayland_once(
            &session.conn,
            &mut session.eq,
            &mut session.state,
            Duration::from_millis(16),
        )?;
    }
    pipeline.step_async_color_field(0.016, false);

    let active_cpu_ms = (process_cpu_time_ns().saturating_sub(active_cpu_start)) as f64 / 1_000_000.0;

    // Idle settle window: zero `wl_surface::frame` requests; poll Wayland FD cleanly (also handles
    // virtual-pointer clicks during Run 3 click-through verification!).
    session.state.in_idle_phase = true;
    session.state.stray_frame_cbs = 0;
    let idle_cpu_start = process_cpu_time_ns();
    let idle_wall_start = Instant::now();
    let idle_target = Duration::from_millis(opts.idle_ms);
    while idle_wall_start.elapsed() < idle_target {
        let remaining = idle_target.saturating_sub(idle_wall_start.elapsed());
        let step = remaining.min(Duration::from_millis(100));
        poll_wayland_once(&session.conn, &mut session.eq, &mut session.state, step)?;
    }
    let idle_wall_ns = idle_wall_start.elapsed().as_nanos().max(1) as f64;
    let idle_cpu_ns = process_cpu_time_ns().saturating_sub(idle_cpu_start) as f64;
    let idle_cpu_pct = (idle_cpu_ns / idle_wall_ns) * 100.0;

    // Collect telemetry & /proc memory/FD metrics BEFORE teardown.
    let tel = pipeline.telemetry();
    let mem = read_proc_memory_metrics();
    let threads = read_proc_thread_count();
    let (dmabuf_fd_count, dmabuf_total_mib) = read_proc_dmabuf_metrics();
    let self_non_main = egl.self_opened_non_main_drm_fds();
    let wl_display_error = u32::from(session.conn.protocol_error().is_some());

    let report = StageSmokeReport {
        main_device_dev_t: session.state.main_device_dev_t,
        main_device_render_node: egl
            .main_device_info()
            .map(|i| i.render_node_path.to_string_lossy().into_owned()),
        bound_render_node: egl
            .bound_render_node()
            .map(|p| p.to_string_lossy().into_owned()),
        main_device_matches_bound: egl.main_device_matches_bound(),
        gl_renderer: egl.gl_renderer(),
        gl_version: egl.gl_version(),
        egl_version: egl.egl_version().to_string(),
        swap_interval: egl.swap_interval(),
        gbm_probe_ok: egl.gbm_probe().libgbm_available && egl.gbm_probe().egl_platform_gbm_supported,
        gbm_probe_detail: egl.gbm_probe().detail.clone(),
        blur_capability_supported: session.state.blur_supported,
        inherited_drm_fds: egl
            .inherited_drm_fds()
            .iter()
            .map(|(fd, p)| format!("fd={fd}:{}", p.display()))
            .collect(),
        self_opened_non_main_drm_fds: self_non_main.len(),
        self_opened_non_main_drm_fd_list: self_non_main
            .iter()
            .map(|(fd, p)| format!("fd={fd}:{}", p.display()))
            .collect(),
        edge: opts.edge.as_str().to_string(),
        output_logical_size: [session.state.bg_logical_w, session.state.bg_logical_h],
        rail_surface_logical_size: [layout.surface_width, layout.surface_height],
        fractional_scale_120: session.state.fractional_scale_120,
        exclusive_zone: effective_ez,
        squircle_blur_rect_count: blur_rect_count,
        input_rect_count,
        window_adjacent: opts.window_adjacent,
        adaptive_fade_factor: tel.last_adaptive_fade,
        effective_refraction_px: tel.last_effective_refraction_px,
        fresnel_strength: tel.last_fresnel_strength,
        edge_luma_p95: tel.last_edge_luma_p95_ubo,
        mean_luma: tel.last_mean_luma,
        frames_requested: opts.frames,
        frames_submitted,
        frames_presented: session.state.frames_presented,
        discarded: session.state.frames_discarded,
        pbo_readbacks_ok: tel.pbo_readbacks_ok,
        gl_finish_stalls: tel.gl_finish_stalls,
        stray_frame_cbs: session.state.stray_frame_cbs,
        idle_ms: opts.idle_ms,
        idle_cpu_pct,
        active_cpu_ms,
        pointer_enters: session.state.pointer_enters,
        pill_clicks: session.state.pill_clicks,
        gap_clicks: session.state.gap_clicks,
        shadow_pad_clicks: session.state.shadow_pad_clicks,
        rss_mib: mem.rss_mib,
        pss_mib: mem.pss_mib,
        private_dirty_mib: mem.private_dirty_mib,
        threads,
        dmabuf_fd_count,
        dmabuf_total_mib,
        wl_display_error,
    };

    // Strict teardown order: GL pipeline -> EGL surfaces -> EGL context -> Wayland proxies -> conn.
    drop(pipeline);
    drop(rail_surface);
    drop(bg_surface);
    drop(egl);
    destroy_session_objects(session);

    let json = serde_json::to_string_pretty(&report)
        .map_err(|err| format!("failed to serialize smoke report: {err}"))?;
    if let Some(path) = opts.report_path.as_deref() {
        write_report_atomic(path, &json)?;
    }
    println!("{json}");
    Ok(report)
}

/// Run the long-lived zero-GTK `selandia-stage` optical daemon until `SIGINT`/`SIGTERM`.
pub fn run_daemon(opts: &StageDaemonOptions) -> Result<(), String> {
    install_shutdown_handlers();

    tracing::info!(
        residence = opts.residence_policy.as_str(),
        ui_renderer = opts.ui_renderer_pref.as_str(),
        edge = opts.edge.as_str(),
        ephemeral = opts.ephemeral,
        "starting selandia-stage daemon"
    );

    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let (mut session, mut layout, _ez) = setup_stage_session(opts.edge, 52, 4, 16, None)?;

    let wl_display_ptr = session.conn.backend().display_ptr().cast();
    let egl = unsafe { StageEglContext::new(wl_display_ptr, session.state.main_device_dev_t)? };

    let (bg_phys_w, bg_phys_h) = session
        .state
        .phys_size(session.state.bg_logical_w, session.state.bg_logical_h);
    let (rail_phys_w, rail_phys_h) = session
        .state
        .phys_size(layout.surface_width, layout.surface_height);

    let bg_surface = unsafe {
        egl.create_window_surface(
            session.bg_wl_surface.id().as_ptr().cast(),
            bg_phys_w,
            bg_phys_h,
        )?
    };
    let mut rail_surface = unsafe {
        egl.create_window_surface(
            session.rail_wl_surface.id().as_ptr().cast(),
            rail_phys_w,
            rail_phys_h,
        )?
    };

    egl.make_current(&rail_surface)?;
    let mut pipeline = unsafe { StageGpuPipeline::new()? };

    let wallpaper_img = match opts.wallpaper_path.as_deref() {
        Some(path) => match decode_image_file(path) {
            Ok(img) => img,
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "wallpaper decode failed; using procedural fallback");
                generate_procedural_wallpaper_rgba(
                    bg_phys_w.min(1920) as u32,
                    bg_phys_h.min(1080) as u32,
                    &theme,
                )
            }
        },
        None => generate_procedural_wallpaper_rgba(
            bg_phys_w.min(1920) as u32,
            bg_phys_h.min(1080) as u32,
            &theme,
        ),
    };
    pipeline.upload_wallpaper(wallpaper_img)?;
    pipeline.ensure_blur_pyramid(bg_phys_w, bg_phys_h)?;

    egl.make_current(&bg_surface)?;
    if let Some(vp) = session.bg_viewport.as_ref() {
        vp.set_destination(session.state.bg_logical_w, session.state.bg_logical_h);
    }
    pipeline.render_background_surface(bg_phys_w, bg_phys_h, &theme);
    egl.swap_buffers(&bg_surface)?;

    egl.make_current(&rail_surface)?;
    if let Some(vp) = session.rail_viewport.as_ref() {
        vp.set_destination(layout.surface_width, layout.surface_height);
    }
    apply_rail_regions(
        &session.state,
        &session.compositor,
        &session.qh,
        &session.rail_wl_surface,
        session.rail_blur_effect.as_ref(),
        &layout,
    );

    let mut fft_monitor = match PipewireMonitor::try_start() {
        Ok(mon) => Some(mon),
        Err(err) => {
            tracing::warn!(%err, "passive PipeWire FFT monitor unavailable; continuing without audio aura");
            None
        }
    };

    let adaptive_ctrl = AdaptiveRefractionController::new(false);
    let mut morph_spring = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
    let mut last_tick = Instant::now();
    let mut dirty = true;

    while !SHUTDOWN_REQUESTED.load(Ordering::Acquire) && !session.state.rail_closed {
        let now = Instant::now();
        let elapsed = now.duration_since(last_tick);
        last_tick = now;
        let dt = elapsed.as_secs_f32().clamp(1.0 / 240.0, 0.25);

        let fft32 = fft_monitor
            .as_mut()
            .map_or([0.0_f32; 32], |mon| mon.poll_fft32(elapsed));
        let audio_active = fft32.iter().any(|&v| v > 0.01);

        if session.state.needs_redraw {
            session.state.needs_redraw = false;
            morph_spring.set_target(if session.state.pointer_on_rail {
                0.08
            } else {
                0.0
            });
            dirty = true;
        }

        let morph = morph_spring.step(dt, theme.reduced_motion);
        let animating = !morph_spring.is_settled() || audio_active;

        if (dirty || animating) && !session.state.rail_frame_cb_pending {
            dirty = false;
            layout = compute_rail_layout(
                opts.edge,
                session.state.bg_logical_w,
                session.state.bg_logical_h,
                52,
                4,
                16,
                morph,
            );
            session.state.layout = Some(layout.clone());
            let (cur_w, cur_h) = session
                .state
                .phys_size(layout.surface_width, layout.surface_height);
            if cur_w != rail_surface.width() || cur_h != rail_surface.height() {
                egl.resize_window_surface(&mut rail_surface, cur_w, cur_h);
            }
            if let Some(vp) = session.rail_viewport.as_ref() {
                vp.set_destination(layout.surface_width, layout.surface_height);
            }
            apply_rail_regions(
                &session.state,
                &session.compositor,
                &session.qh,
                &session.rail_wl_surface,
                session.rail_blur_effect.as_ref(),
                &layout,
            );
            pipeline.step_async_color_field(f64::from(dt), false);
            let cursor_xy = if session.state.pointer_on_rail {
                [session.state.cursor_x as f32, session.state.cursor_y as f32]
            } else {
                [layout.rail_width_px as f32 * 0.5, layout.surface_height as f32 * 0.5]
            };
            let _ = pipeline.render_rail_surface(
                rail_surface.width(),
                rail_surface.height(),
                &layout,
                &theme,
                adaptive_ctrl.fade_factor(),
                0.0,
                cursor_xy,
                &fft32,
            );
            if animating {
                let _cb = session
                    .rail_wl_surface
                    .frame(&session.qh, SurfaceKind::Rail);
                session.state.rail_frame_cb_pending = true;
                session.state.rail_frame_cb_ready = false;
            }
            egl.swap_buffers(&rail_surface)?;
        }

        poll_wayland_once(
            &session.conn,
            &mut session.eq,
            &mut session.state,
            Duration::from_millis(if animating { 16 } else { 250 }),
        )?;
    }

    drop(fft_monitor);
    drop(pipeline);
    drop(rail_surface);
    drop(bg_surface);
    drop(egl);
    destroy_session_objects(session);
    Ok(())
}

fn destroy_session_objects(session: StageSessionObjects) {
    if let Some(fb) = session.dmabuf_feedback {
        fb.destroy();
    }
    if let Some(fs) = session.rail_frac_scale {
        fs.destroy();
    }
    drop(session.rail_blur_effect);
    if let Some(vp) = session.rail_viewport {
        vp.destroy();
    }
    if let Some(vp) = session.bg_viewport {
        vp.destroy();
    }
    session.rail_layer_surface.destroy();
    session.rail_wl_surface.destroy();
    session.bg_layer_surface.destroy();
    session.bg_wl_surface.destroy();
    let _ = session.compositor;
    let _ = session.conn.flush();
}

fn process_cpu_time_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid writable `timespec` stack local.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) } == 0 {
        (ts.tv_sec.max(0) as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(ts.tv_nsec.max(0) as u64)
    } else {
        0
    }
}

struct ProcMemMetrics {
    rss_mib: f64,
    pss_mib: f64,
    private_dirty_mib: f64,
}

fn read_proc_memory_metrics() -> ProcMemMetrics {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let parse_kib = |key: &str| -> f64 {
        text.lines()
            .find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|num| num.parse::<f64>().ok())
            })
            .unwrap_or(0.0)
            / 1024.0
    };
    ProcMemMetrics {
        rss_mib: parse_kib("Rss:"),
        pss_mib: parse_kib("Pss:"),
        private_dirty_mib: parse_kib("Private_Dirty:"),
    }
}

fn read_proc_thread_count() -> u32 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines()
        .find_map(|line| {
            line.strip_prefix("Threads:")
                .and_then(|rest| rest.trim().parse::<u32>().ok())
        })
        .unwrap_or(1)
}

fn read_proc_dmabuf_metrics() -> (usize, f64) {
    let Ok(entries) = std::fs::read_dir(Path::new("/proc/self/fd")) else {
        return (0, 0.0);
    };
    let mut count = 0usize;
    let mut total_bytes: u64 = 0;
    for entry in entries.flatten() {
        let Ok(target) = std::fs::read_link(entry.path()) else {
            continue;
        };
        let target_str = target.to_string_lossy();
        if !target_str.starts_with("/dmabuf:") {
            continue;
        }
        count += 1;
        let fd_name = entry.file_name();
        let fdinfo_path = Path::new("/proc/self/fdinfo").join(fd_name);
        if let Ok(info) = std::fs::read_to_string(fdinfo_path)
            && let Some(sz) = info.lines().find_map(|line| {
                line.strip_prefix("size:")
                    .and_then(|rest| rest.trim().parse::<u64>().ok())
            })
        {
            total_bytes = total_bytes.saturating_add(sz);
        }
    }
    (count, total_bytes as f64 / (1024.0 * 1024.0))
}

fn write_report_atomic(path: &Path, json: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create '{}': {err}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, json)
        .map_err(|err| format!("failed to write '{}': {err}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .map_err(|err| format!("failed to rename '{}' -> '{}': {err}", tmp.display(), path.display()))
}
