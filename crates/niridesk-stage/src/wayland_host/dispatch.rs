//! Wayland protocol `Dispatch` implementations and compositor state tracking for `niridesk-stage`.
//!
//! - **Protocols**: `wl_output`, `wl_registry`, `wl_seat`, `wl_pointer`, `zwlr_layer_shell_v1`,
//!   `ext_background_effect_manager_v1`, `wp_fractional_scale_v1`, `wp_presentation`,
//!   `zwp_linux_dmabuf_v1`, and `wl_callback`.
//! - **Explicitly does NOT touch**: EGL setup, IPC server polling, or `/proc/self` smoke metrics.

use std::collections::{HashMap, HashSet};

use niridesk_wayland::dmabuf_device::decode_dmabuf_dev_t;
use niridesk_wayland::idle_and_effects::capabilities_support_blur;
use niridesk_wayland::official::ext_background_effect_v1::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use niridesk_wayland::official::wp_fractional_scale_v1::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use niridesk_wayland::official::wp_presentation::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use niridesk_wayland::official::wp_viewporter::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use niridesk_wayland::official::zwp_linux_dmabuf_v1::{
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};
use wayland_client::protocol::{
    wl_callback, wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};

use crate::layout::{PointerHitResult, StageSurfaceGeometry};
use crate::output_manager::OutputManager;
use crate::rail::{BTN_MIDDLE, BTN_RIGHT};

use super::BTN_LEFT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SurfaceKind {
    Background,
    Rail,
    Osd,
    Tooltip,
    SecondaryBg(u32),
    SecondaryRail(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScaleTarget {
    Primary,
    Osd,
    Tooltip,
    Secondary(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FeedbackSource {
    Surface,
    Default,
}

pub(super) struct StageWaylandState {
    pub(super) compositor: Option<wl_compositor::WlCompositor>,
    pub(super) layer_shell: Option<ZwlrLayerShellV1>,
    pub(super) bg_effect_mgr: Option<ExtBackgroundEffectManagerV1>,
    pub(super) fractional_mgr: Option<WpFractionalScaleManagerV1>,
    pub(super) viewporter: Option<WpViewporter>,
    pub(super) presentation: Option<WpPresentation>,
    pub(super) dmabuf: Option<ZwpLinuxDmabufV1>,
    pub(super) seat: Option<wl_seat::WlSeat>,
    pub(super) pointer: Option<wl_pointer::WlPointer>,
    pub(super) outputs: Vec<(u32, wl_output::WlOutput)>,
    pub(super) output_manager: OutputManager,
    pub(super) outputs_changed: bool,

    pub(super) osd_configured: bool,
    pub(super) osd_closed: bool,
    pub(super) osd_scale_120: u32,
    pub(super) tooltip_configured: bool,
    pub(super) tooltip_closed: bool,
    pub(super) tooltip_scale_120: u32,

    pub(super) secondary_bg_sizes: HashMap<u32, (i32, i32)>,
    pub(super) secondary_rail_sizes: HashMap<u32, (i32, i32)>,
    pub(super) secondary_bg_configured: HashMap<u32, bool>,
    pub(super) secondary_rail_configured: HashMap<u32, bool>,
    pub(super) secondary_bg_closed: HashSet<u32>,
    pub(super) secondary_rail_closed: HashSet<u32>,

    pub(super) blur_supported: bool,
    pub(super) bg_configured: bool,
    pub(super) bg_closed: bool,
    pub(super) bg_logical_w: i32,
    pub(super) bg_logical_h: i32,
    pub(super) bg_needs_redraw: bool,
    pub(super) rail_configured: bool,
    pub(super) rail_logical_w: i32,
    pub(super) rail_logical_h: i32,
    pub(super) rail_closed: bool,

    pub(super) rail_surface_id: Option<wayland_client::backend::ObjectId>,
    pub(super) fractional_scale_120: u32,
    pub(super) integer_output_scale: i32,
    pub(super) scale_changed: bool,

    pub(super) main_device_dev_t: Option<u64>,
    pub(super) dmabuf_feedback_done: bool,

    pub(super) bg_frame_cb_pending: bool,
    pub(super) bg_frame_cb_ready: bool,
    pub(super) rail_frame_cb: Option<wl_callback::WlCallback>,
    pub(super) rail_frame_cb_pending: bool,
    pub(super) rail_frame_cb_ready: bool,
    pub(super) in_idle_phase: bool,
    pub(super) stray_frame_cbs: u32,

    pub(super) frames_presented: u32,
    pub(super) frames_discarded: u32,
    pub(super) presentation_pending: u32,

    pub(super) layout: Option<StageSurfaceGeometry>,
    pub(super) pointer_on_rail: bool,
    pub(super) cursor_x: f64,
    pub(super) cursor_y: f64,
    pub(super) pointer_enters: u32,
    pub(super) pill_clicks: u32,
    pub(super) gap_clicks: u32,
    pub(super) shadow_pad_clicks: u32,
    pub(super) pending_pointer_buttons: Vec<(u32, f64, f64)>,
    pub(super) pending_pointer_scrolls: Vec<(f64, f64, f64)>,
    pub(super) needs_redraw: bool,
}

impl StageWaylandState {
    pub(super) fn new() -> Self {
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
            outputs: Vec::new(),
            output_manager: OutputManager::new(),
            outputs_changed: false,
            osd_configured: false,
            osd_closed: false,
            osd_scale_120: 120,
            tooltip_configured: false,
            tooltip_closed: false,
            tooltip_scale_120: 120,
            secondary_bg_sizes: HashMap::new(),
            secondary_rail_sizes: HashMap::new(),
            secondary_bg_configured: HashMap::new(),
            secondary_rail_configured: HashMap::new(),
            secondary_bg_closed: HashSet::new(),
            secondary_rail_closed: HashSet::new(),
            blur_supported: false,
            bg_configured: false,
            bg_closed: false,
            bg_logical_w: 1280,
            bg_logical_h: 720,
            bg_needs_redraw: false,
            rail_configured: false,
            rail_logical_w: 72,
            rail_logical_h: 720,
            rail_closed: false,
            rail_surface_id: None,
            fractional_scale_120: 120,
            integer_output_scale: 1,
            scale_changed: false,
            main_device_dev_t: None,
            dmabuf_feedback_done: false,
            bg_frame_cb_pending: false,
            bg_frame_cb_ready: false,
            rail_frame_cb: None,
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
            pending_pointer_buttons: Vec::new(),
            pending_pointer_scrolls: Vec::new(),
            needs_redraw: false,
        }
    }

    pub(super) fn phys_size(&self, logical_w: i32, logical_h: i32) -> (i32, i32) {
        let scale = f64::from(self.fractional_scale_120.max(60)) / 120.0;
        let pw = (f64::from(logical_w.max(1)) * scale).round().max(1.0) as i32;
        let ph = (f64::from(logical_h.max(1)) * scale).round().max(1.0) as i32;
        (pw, ph)
    }
}

delegate_noop!(StageWaylandState: ignore wl_compositor::WlCompositor);
delegate_noop!(StageWaylandState: ignore wl_surface::WlSurface);
delegate_noop!(StageWaylandState: ignore wl_region::WlRegion);

impl Dispatch<wl_output::WlOutput, u32> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        registry_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let reg = *registry_name;
        match event {
            wl_output::Event::Name { name } => {
                state.output_manager.update_name(reg, name);
                state.outputs_changed = true;
            }
            wl_output::Event::Description { description } => {
                state.output_manager.update_description(reg, description);
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(mode_flags),
                width,
                height,
                refresh,
            } if mode_flags.contains(wl_output::Mode::Current) => {
                state.output_manager.update_mode(reg, width, height, refresh);
                state.outputs_changed = true;
            }
            wl_output::Event::Scale { factor } => {
                let has_frac = state.fractional_mgr.is_some();
                state
                    .output_manager
                    .update_integer_scale(reg, factor, has_frac);
                let clamped = factor.clamp(1, 4);
                if state.output_manager.primary_registry_name() == Some(reg)
                    && state.integer_output_scale != clamped
                {
                    state.integer_output_scale = clamped;
                    if !has_frac {
                        let s120 = (clamped as u32) * 120;
                        if state.fractional_scale_120 != s120 {
                            state.fractional_scale_120 = s120;
                            state.scale_changed = true;
                            state.bg_needs_redraw = true;
                        }
                    }
                }
                state.outputs_changed = true;
            }
            wl_output::Event::Done => {
                state.output_manager.mark_done(reg);
            }
            _ => {}
        }
    }
}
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
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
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
                    let out = registry.bind(name, version.min(4), qh, name);
                    state.outputs.push((name, out));
                    state.output_manager.register_output(name);
                    state.outputs_changed = true;
                    state.bg_needs_redraw = true;
                    state.needs_redraw = true;
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                let before = state.outputs.len();
                state.outputs.retain(|(n, _)| *n != name);
                state.output_manager.remove_output(name);
                state.secondary_bg_sizes.remove(&name);
                state.secondary_rail_sizes.remove(&name);
                state.secondary_bg_configured.remove(&name);
                state.secondary_rail_configured.remove(&name);
                state.secondary_bg_closed.remove(&name);
                state.secondary_rail_closed.remove(&name);
                if state.outputs.len() != before {
                    state.outputs_changed = true;
                    state.bg_needs_redraw = true;
                    state.needs_redraw = true;
                }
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
                if ptr.version() >= 3 {
                    ptr.release();
                }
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
                    && matches!(btn_state, WEnum::Value(wl_pointer::ButtonState::Pressed))
                {
                    if matches!(button, BTN_LEFT | BTN_RIGHT | BTN_MIDDLE) {
                        state
                            .pending_pointer_buttons
                            .push((button, state.cursor_x, state.cursor_y));
                    }
                    if button == BTN_LEFT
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
            }
            wl_pointer::Event::Axis { axis, value, .. }
                if state.pointer_on_rail
                    && matches!(axis, WEnum::Value(wl_pointer::Axis::VerticalScroll))
                    && value.is_finite()
                    && value.abs() > 0.01 =>
            {
                state
                    .pending_pointer_scrolls
                    .push((value, state.cursor_x, state.cursor_y));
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
                        let new_w = if width > 0 { width as i32 } else { state.bg_logical_w };
                        let new_h = if height > 0 { height as i32 } else { state.bg_logical_h };
                        if new_w != state.bg_logical_w || new_h != state.bg_logical_h {
                            state.bg_needs_redraw = true;
                        }
                        state.bg_logical_w = new_w;
                        state.bg_logical_h = new_h;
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
                    SurfaceKind::Osd => {
                        state.osd_configured = true;
                    }
                    SurfaceKind::Tooltip => {
                        state.tooltip_configured = true;
                    }
                    SurfaceKind::SecondaryBg(reg) => {
                        if width > 0 && height > 0 {
                            state
                                .secondary_bg_sizes
                                .insert(*reg, (width as i32, height as i32));
                        }
                        state.secondary_bg_configured.insert(*reg, true);
                        state.outputs_changed = true;
                    }
                    SurfaceKind::SecondaryRail(reg) => {
                        if width > 0 && height > 0 {
                            state
                                .secondary_rail_sizes
                                .insert(*reg, (width as i32, height as i32));
                        }
                        state.secondary_rail_configured.insert(*reg, true);
                        state.outputs_changed = true;
                    }
                }
            }
            zwlr_layer_surface_v1::Event::Closed => match kind {
                SurfaceKind::Background => state.bg_closed = true,
                SurfaceKind::Rail => state.rail_closed = true,
                SurfaceKind::Osd => state.osd_closed = true,
                SurfaceKind::Tooltip => state.tooltip_closed = true,
                SurfaceKind::SecondaryBg(reg) => {
                    state.secondary_bg_configured.insert(*reg, false);
                    state.secondary_bg_closed.insert(*reg);
                    state.outputs_changed = true;
                }
                SurfaceKind::SecondaryRail(reg) => {
                    state.secondary_rail_configured.insert(*reg, false);
                    state.secondary_rail_closed.insert(*reg);
                    state.outputs_changed = true;
                }
            },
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

impl Dispatch<WpFractionalScaleV1, ScaleTarget> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        target: &ScaleTarget,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
        {
            match *target {
                ScaleTarget::Primary => {
                    if scale != state.fractional_scale_120 {
                        state.fractional_scale_120 = scale;
                        state.scale_changed = true;
                        state.bg_needs_redraw = true;
                        state.needs_redraw = true;
                    }
                }
                ScaleTarget::Osd => {
                    state.osd_scale_120 = scale;
                }
                ScaleTarget::Tooltip => {
                    state.tooltip_scale_120 = scale;
                }
                ScaleTarget::Secondary(reg) => {
                    if state.output_manager.update_fractional_scale(reg, scale) {
                        state.outputs_changed = true;
                    }
                }
            }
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
        if let wl_callback::Event::Done { .. } = event {
            match kind {
                SurfaceKind::Background => {
                    if state.in_idle_phase {
                        state.stray_frame_cbs += 1;
                    }
                    state.bg_frame_cb_pending = false;
                    state.bg_frame_cb_ready = true;
                }
                SurfaceKind::Rail => {
                    if state.in_idle_phase {
                        state.stray_frame_cbs += 1;
                    }
                    state.rail_frame_cb = None;
                    state.rail_frame_cb_pending = false;
                    state.rail_frame_cb_ready = true;
                }
                SurfaceKind::Osd
                | SurfaceKind::Tooltip
                | SurfaceKind::SecondaryBg(_)
                | SurfaceKind::SecondaryRail(_) => {}
            }
        }
    }
}

