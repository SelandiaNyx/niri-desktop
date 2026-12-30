//! Compositor state tracking, surface/scale markers, safe dimension/scale clamping, and bounded
//! pointer event queues for `niridesk-stage`'s Wayland host.

use std::collections::{HashMap, HashSet};

use wayland_client::protocol::{wl_compositor, wl_output, wl_pointer, wl_seat};

use crate::layout::StageSurfaceGeometry;
use crate::output_manager::OutputManager;

/// Minimum supported `wp_fractional_scale_v1` numerator (`0.5×`, aligned with `output_manager` & `multi_output::geometry`).
pub(super) const MIN_FRACTIONAL_SCALE_120: u32 = 60;
/// Maximum supported `wp_fractional_scale_v1` numerator (`4.0×`, aligned with `MAX_INT_SCALE = 4`,
/// `output_manager::MAX_SCALE_120`, and `multi_output::geometry::MAX_SCALE_120`).
pub(super) const MAX_FRACTIONAL_SCALE_120: u32 = 480;
/// Maximum logical surface dimension accepted from compositor events (matches `output_manager` & `multi_output::geometry`).
pub(super) const MAX_LOGICAL_SURFACE_DIM: i32 = 16_384;
/// Maximum physical framebuffer dimension passed to EGL/GLES 3.2 surface allocation (matches `MAX_PHYS_DIM`
/// and conservative `GL_MAX_TEXTURE_SIZE` / VRAM bounds; a 32 768² RGBA8 target would require 4 GiB).
pub(super) const MAX_PHYSICAL_SURFACE_DIM: i32 = 16_384;
pub(super) const MAX_PENDING_POINTER_BUTTONS: usize = 64;
pub(super) const MAX_PENDING_POINTER_SCROLLS: usize = 128;

pub(super) fn clamp_fractional_scale_120(scale: u32) -> u32 {
    scale.clamp(MIN_FRACTIONAL_SCALE_120, MAX_FRACTIONAL_SCALE_120)
}

pub(super) fn clamp_logical_dim(dim: u32) -> i32 {
    dim.min(MAX_LOGICAL_SURFACE_DIM as u32) as i32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wayland_host) enum SurfaceKind {
    Background,
    Rail,
    Osd,
    Tooltip,
    SecondaryBg(u32),
    SecondaryRail(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wayland_host) enum ScaleTarget {
    Primary,
    Osd,
    Tooltip,
    Secondary(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wayland_host) enum FeedbackSource {
    Surface,
    Default,
}

pub(in crate::wayland_host) struct StageWaylandState {
    pub(in crate::wayland_host) compositor: Option<wl_compositor::WlCompositor>,
    pub(in crate::wayland_host) layer_shell:
        Option<niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    pub(in crate::wayland_host) bg_effect_mgr: Option<niridesk_wayland::official::ext_background_effect_v1::ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1>,
    pub(in crate::wayland_host) fractional_mgr: Option<niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    pub(in crate::wayland_host) viewporter:
        Option<niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter>,
    pub(in crate::wayland_host) presentation:
        Option<niridesk_wayland::official::wp_presentation::wp_presentation::WpPresentation>,
    pub(in crate::wayland_host) dmabuf:
        Option<niridesk_wayland::official::zwp_linux_dmabuf_v1::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1>,
    pub(in crate::wayland_host) seat: Option<wl_seat::WlSeat>,
    pub(in crate::wayland_host) pointer: Option<wl_pointer::WlPointer>,
    pub(in crate::wayland_host) outputs: Vec<(u32, wl_output::WlOutput)>,
    pub(in crate::wayland_host) output_manager: OutputManager,
    pub(super) logical_outputs: super::logical_outputs::LogicalOutputs,
    /// Registry name of the output *actually* passed to layer-shell. It
    /// does not change just because a client requested a different policy.
    pub(in crate::wayland_host) bound_output: Option<u32>,
    // Each global owns exactly one release, regardless of how often it
    // switched between primary and secondary before removal.
    pub(in crate::wayland_host) retired_outputs: Vec<wl_output::WlOutput>,
    pub(in crate::wayland_host) outputs_changed: bool,

    pub(in crate::wayland_host) osd_configured: bool,
    pub(in crate::wayland_host) osd_closed: bool,
    pub(in crate::wayland_host) osd_scale_120: u32,
    pub(in crate::wayland_host) osd_logical_w: i32,
    pub(in crate::wayland_host) osd_logical_h: i32,
    pub(in crate::wayland_host) tooltip_configured: bool,
    pub(in crate::wayland_host) tooltip_closed: bool,
    pub(in crate::wayland_host) tooltip_scale_120: u32,

    pub(in crate::wayland_host) secondary_bg_sizes: HashMap<u32, (i32, i32)>,
    pub(in crate::wayland_host) secondary_bg_configured: HashMap<u32, bool>,
    pub(in crate::wayland_host) secondary_bg_closed: HashSet<u32>,
    pub(in crate::wayland_host) secondary_rail_closed: HashSet<u32>,

    pub(in crate::wayland_host) blur_supported: bool,
    pub(in crate::wayland_host) bg_configured: bool,
    pub(in crate::wayland_host) bg_closed: bool,
    pub(in crate::wayland_host) bg_logical_w: i32,
    pub(in crate::wayland_host) bg_logical_h: i32,
    pub(in crate::wayland_host) bg_needs_redraw: bool,
    pub(in crate::wayland_host) rail_closed: bool,

    pub(in crate::wayland_host) rail_views: HashMap<u32,super::rail_views::RailView>,
    pub(in crate::wayland_host) fractional_scale_120: u32,
    pub(in crate::wayland_host) integer_output_scale: i32,
    pub(in crate::wayland_host) scale_changed: bool,

    pub(in crate::wayland_host) main_device_dev_t: Option<u64>,
    pub(in crate::wayland_host) dmabuf_feedback_done: bool,

    pub(in crate::wayland_host) bg_frame_cb_pending: bool,
    pub(in crate::wayland_host) bg_frame_cb_ready: bool,
    pub(in crate::wayland_host) rail_frame_cb_ready: bool,
    pub(in crate::wayland_host) in_idle_phase: bool,
    pub(in crate::wayland_host) stray_frame_cbs: u32,

    pub(in crate::wayland_host) frames_presented: u32,
    pub(in crate::wayland_host) frames_discarded: u32,
    pub(in crate::wayland_host) presentation_pending: u32,

    pub(in crate::wayland_host) layout: Option<StageSurfaceGeometry>,
    pub(in crate::wayland_host) pointer_output: Option<u32>,
    pub(in crate::wayland_host) queued_output: Option<u32>,
    pub(in crate::wayland_host) pointer_changed: bool,
    pub(in crate::wayland_host) cursor_x: f64,
    pub(in crate::wayland_host) cursor_y: f64,
    pub(in crate::wayland_host) pointer_enters: u32,
    pub(in crate::wayland_host) pill_clicks: u32,
    pub(in crate::wayland_host) gap_clicks: u32,
    pub(in crate::wayland_host) shadow_pad_clicks: u32,
    pub(in crate::wayland_host) pending_pointer_buttons: Vec<(u32, f64, f64)>,
    pub(in crate::wayland_host) pending_pointer_scrolls: Vec<(f64, f64, f64)>,
    pub(in crate::wayland_host) needs_redraw: bool,
}

impl StageWaylandState {
    /// A configured size, pending pointer event or compositor callback only
    /// belongs to the surface which received it. Never reuse it for a new role.
    pub(in crate::wayland_host) fn activate_primary(
        &mut self,
        registry: Option<u32>,
        rail_surface: Option<wayland_client::backend::ObjectId>,
    ) {
        if let Some(previous) = self.bound_output {
            self.rail_views.remove(&previous);
            self.forget_rail_input(previous);
        }
        self.bound_output = registry;
        if let (Some(reg), Some(surface)) = (registry, rail_surface) {
            self.bind_rail(reg, surface);
        }
        self.bg_configured = false;
        self.bg_closed = false;
        self.rail_closed = false;
        self.bg_frame_cb_pending = false;
        self.bg_frame_cb_ready = false;
        self.rail_frame_cb_ready = false;
        self.clear_pointer_queue();
        self.layout = None;
        self.needs_redraw = true;
        self.bg_needs_redraw = true;
        self.dmabuf_feedback_done = false;
        if let Some(meta) = registry.and_then(|id| self.output_manager.get(id)) {
            self.integer_output_scale = meta.integer_scale;
            self.bg_logical_w = meta.logical_w.max(1);
            self.bg_logical_h = meta.logical_h.max(1);
            if self.fractional_scale_120 != meta.fractional_scale_120 {
                self.fractional_scale_120 = meta.fractional_scale_120;
                self.scale_changed = true;
            }
        }
    }

    pub(in crate::wayland_host) fn new() -> Self {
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
            logical_outputs: Default::default(),
            bound_output: None,
            retired_outputs: Vec::new(),
            outputs_changed: false,
            osd_configured: false,
            osd_closed: false,
            osd_scale_120: 120,
            osd_logical_w: 0,
            osd_logical_h: 0,
            tooltip_configured: false,
            tooltip_closed: false,
            tooltip_scale_120: 120,
            secondary_bg_sizes: HashMap::new(),
            secondary_bg_configured: HashMap::new(),
            secondary_bg_closed: HashSet::new(),
            secondary_rail_closed: HashSet::new(),
            blur_supported: false,
            bg_configured: false,
            bg_closed: false,
            // Unconfigured surfaces have no usable dimensions. Keep one
            // pixel for the backing window and wait for real geometry.
            bg_logical_w: 1,
            bg_logical_h: 1,
            bg_needs_redraw: false,
            rail_closed: false,
            rail_views: HashMap::new(),
            fractional_scale_120: 120,
            integer_output_scale: 1,
            scale_changed: false,
            main_device_dev_t: None,
            dmabuf_feedback_done: false,
            bg_frame_cb_pending: false,
            bg_frame_cb_ready: false,
            rail_frame_cb_ready: false,
            in_idle_phase: false,
            stray_frame_cbs: 0,
            frames_presented: 0,
            frames_discarded: 0,
            presentation_pending: 0,
            layout: None,
            pointer_output: None,
            queued_output: None,
            pointer_changed: false,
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

    pub(in crate::wayland_host) fn phys_size(&self, logical_w: i32, logical_h: i32) -> (i32, i32) {
        let scale = f64::from(clamp_fractional_scale_120(self.fractional_scale_120)) / 120.0;
        let lw = logical_w.clamp(1, MAX_LOGICAL_SURFACE_DIM);
        let lh = logical_h.clamp(1, MAX_LOGICAL_SURFACE_DIM);
        let pw = (f64::from(lw) * scale)
            .round()
            .clamp(1.0, f64::from(MAX_PHYSICAL_SURFACE_DIM)) as i32;
        let ph = (f64::from(lh) * scale)
            .round()
            .clamp(1.0, f64::from(MAX_PHYSICAL_SURFACE_DIM)) as i32;
        (pw, ph)
    }

    pub(super) fn record_pointer_position(&mut self, x: f64, y: f64) -> bool {
        if x.is_finite() && y.is_finite() {
            self.cursor_x = x;
            self.cursor_y = y;
            true
        } else {
            false
        }
    }

    pub(super) fn push_pointer_button(&mut self, button: u32, x: f64, y: f64) {
        if x.is_finite()
            && y.is_finite()
            && self.pending_pointer_buttons.len() < MAX_PENDING_POINTER_BUTTONS
        {
            self.queued_output = self.pointer_output;
            self.pending_pointer_buttons.push((button, x, y));
        }
    }

    pub(super) fn push_pointer_scroll(&mut self, value: f64, x: f64, y: f64) {
        if !value.is_finite() || !x.is_finite() || !y.is_finite() || value.abs() <= 0.01 {
            return;
        }
        self.queued_output = self.pointer_output;
        if self.pending_pointer_scrolls.len() < MAX_PENDING_POINTER_SCROLLS {
            self.pending_pointer_scrolls.push((value, x, y));
        } else if let Some(last) = self.pending_pointer_scrolls.last_mut() {
            let merged = last.0 + value;
            if merged.is_finite() {
                last.0 = merged;
                last.1 = x;
                last.2 = y;
            }
        }
    }
}
