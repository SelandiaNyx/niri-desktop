//! Per-output Wayland state, fractional-scale sizing, safe teardown, and Wayland protocol
//! `Dispatch` implementations for `niridesk-wallpaperd`.

mod frames;

use std::ffi::c_void;

use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use niridesk_wayland::official::wp_viewporter::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};
use wayland_client::protocol::{wl_callback, wl_compositor, wl_output, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};

use crate::crossfade::CrossfadeState;
use crate::fit::{
    FitDisplayOptions, WallpaperFitMode, WallpaperLayer, physical_size_from_scale_120,
};
use crate::image_decode::MediaKind;
use crate::ipc::{OutputStatus, WallpaperEvent};
use crate::mpv_player::MpvPlayer;
use crate::renderer::{EglState, OutputSurfaceRenderer};

use super::DaemonApp;

/// Per-output runtime state in the native Wayland wallpaper daemon.
pub(super) struct WaylandOutputState {
    pub(super) output_name: String,
    /// Synthetic output-N labels and sanitized aliases cannot authorize
    /// connector-specific assignments.
    pub(super) named: bool,
    pub(super) wl_output: wl_output::WlOutput,
    pub(super) wl_surface: wl_surface::WlSurface,
    pub(super) layer_surface: ZwlrLayerSurfaceV1,
    pub(super) viewport: Option<WpViewport>,
    pub(super) fractional_scale: Option<WpFractionalScaleV1>,
    pub(super) frames: frames::Frames,

    pub(super) logical_width: u32,
    pub(super) logical_height: u32,
    pub(super) integer_scale: i32,
    pub(super) preferred_scale_120: Option<u32>,
    pub(super) configured: bool,
    pub(super) announced: bool,
    pub(super) closed: bool,

    pub(super) layer: WallpaperLayer,
    pub(super) display: FitDisplayOptions,
    pub(super) active_path: Option<String>,
    pub(super) fallback_image: Option<String>,
    pub(super) media_kind: Option<MediaKind>,
    pub(super) media_dims: Option<(u32, u32)>,
    pub(super) effective_fit_mode: WallpaperFitMode,

    pub(super) paused: bool,
    pub(super) muted: bool,
    pub(super) volume: u8,
    pub(super) speed: f64,
    pub(super) finite_playback: bool,
    pub(super) at_eof: bool,
    pub(super) requested_hwdec: String,

    pub(super) crossfade: CrossfadeState,
    pub(super) renderer: Option<OutputSurfaceRenderer>,
    pub(super) mpv: Option<MpvPlayer>,

    pub(super) needs_redraw: bool,
    pub(super) pending_initial_load: bool,
    pub(super) color_sampled_for_current: bool,
}

impl WaylandOutputState {
    pub(super) fn physical_geometry(&self) -> (u32, u32, u32) {
        let lw = self.logical_width.max(1);
        let lh = self.logical_height.max(1);
        if let (Some(scale_120), Some(_)) = (self.preferred_scale_120, &self.viewport)
            && scale_120 > 0
        {
            let (pw, ph) = physical_size_from_scale_120(lw, lh, scale_120);
            return (pw, ph, scale_120);
        }
        let s = self.integer_scale.clamp(1, 4) as u32;
        (lw.saturating_mul(s), lh.saturating_mul(s), s * 120)
    }

    /// Normal videos can redraw after a resize. A parked video has
    /// deliberately released its decoder. Keep its only surviving frame
    /// while the window adapts to a new geometry or fractional scale.
    fn resize_renderer(&mut self, egl: &mut EglState, width: u32, height: u32) {
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let (w, h) = (u32_to_i32_clamped(width), u32_to_i32_clamped(height));
        if self.media_kind == Some(MediaKind::Video) && self.mpv.is_none() {
            renderer.resize_window_only(w, h);
        } else {
            let _ = renderer.resize(egl, w, h);
            if self.media_kind == Some(MediaKind::Image) {
                let _ = renderer.render_static_into_curr(egl, &self.display);
            }
        }
    }

    pub(super) fn apply_surface_scale_state(&self) {
        if let (Some(scale_120), Some(vp)) = (self.preferred_scale_120, &self.viewport)
            && scale_120 > 0
            && self.logical_width > 0
            && self.logical_height > 0
        {
            self.wl_surface.set_buffer_scale(1);
            vp.set_destination(
                u32_to_i32_clamped(self.logical_width),
                u32_to_i32_clamped(self.logical_height),
            );
        } else {
            self.wl_surface
                .set_buffer_scale(self.integer_scale.clamp(1, 4));
        }
    }

    pub(super) fn to_status(&self) -> OutputStatus {
        let (pw, ph, scale_120) = self.physical_geometry();
        OutputStatus {
            name: self.output_name.clone(),
            logical_width: self.logical_width,
            logical_height: self.logical_height,
            physical_width: pw,
            physical_height: ph,
            scale_120,
            layer: self.layer,
            active_path: self.active_path.clone(),
            media_kind: self.media_kind,
            media_width: self.media_dims.map(|(w, _)| w),
            media_height: self.media_dims.map(|(_, h)| h),
            requested_fit_mode: self.display.fit_mode,
            effective_fit_mode: self.effective_fit_mode,
            paused: self.paused,
            muted: self.muted,
            volume: self.volume,
            speed: self.speed,
            finite_playback: self.finite_playback,
            requested_hwdec: self.requested_hwdec.clone(),
            active_hwdec: self
                .mpv
                .as_ref()
                .and_then(|m| m.active_hwdec().map(ToOwned::to_owned)),
            crossfade_active: self.crossfade.uses_previous_snapshot(),
            frame_callbacks_active: self.frames.pending(),
        }
    }

    pub(super) fn release_player(&self, player: Option<MpvPlayer>, egl: &mut EglState) {
        if let Some(mut mpv) = player {
            if let Some(ref rend) = self.renderer
                // SAFETY: `rend.egl_surface()` is a valid live `EGLSurface` owned by `self`.
                && unsafe { egl.make_current(rend.egl_surface()) }.is_ok()
            {
                // SAFETY: EGL context is current and matches the context that created `render_ctx`.
                unsafe { mpv.free_render_context() };
            }
            drop(mpv);
        }
    }

    /// Tear down mpv render context -> mpv handle -> GL/EGL surface -> Wayland proxies in safe order.
    pub(super) fn teardown(&mut self, egl: &mut EglState) {
        let mpv = self.mpv.take();
        self.release_player(mpv, egl);
        if let Some(mut rend) = self.renderer.take() {
            rend.destroy(egl);
        }
        self.frames.retire();
        self.layer_surface.destroy();
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.wl_surface.destroy();
        if Proxy::version(&self.wl_output) >= 3 {
            self.wl_output.release();
        }
    }
}

/// Clamp a Wayland `u32` pixel dimension to non-negative `i32` without wrap-around.
fn u32_to_i32_clamped(v: u32) -> i32 {
    v.min(i32::MAX as u32) as i32
}

pub(super) fn apply_layer_to_output(out: &mut WaylandOutputState, layer: WallpaperLayer) {
    if out.layer == layer {
        return;
    }
    out.layer = layer;
    if Proxy::version(&out.layer_surface) >= 2 {
        out.layer_surface.set_layer(crate::fit::to_wlr_layer(layer));
        out.wl_surface.commit();
    }
}

// ============================================================================
// Wayland Dispatch Implementations
// ============================================================================

delegate_noop!(DaemonApp: ignore wl_compositor::WlCompositor);
delegate_noop!(DaemonApp: ignore wl_surface::WlSurface);
delegate_noop!(DaemonApp: ignore wayland_client::protocol::wl_region::WlRegion);
delegate_noop!(DaemonApp: ignore ZwlrLayerShellV1);
delegate_noop!(DaemonApp: ignore WpFractionalScaleManagerV1);
delegate_noop!(DaemonApp: ignore WpViewporter);
delegate_noop!(DaemonApp: ignore WpViewport);

impl Dispatch<wl_registry::WlRegistry, ()> for DaemonApp {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wp_fractional_scale_manager_v1" => {
                    state.fractional_manager = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wp_viewporter" => {
                    state.viewporter = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wl_output" => {
                    let out: wl_output::WlOutput =
                        registry.bind(name, version.min(4), qh, name);
                    if state.compositor.is_some()
                        && state.layer_shell.is_some()
                        && (state.globals_discovered || state.viewporter.is_some())
                    {
                        state.bind_layer_surface_for_output(name, out, qh);
                    } else {
                        state.pending_outputs.push((name, out));
                    }
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.remove_output(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for DaemonApp {
    fn event(
        state: &mut Self,
        _proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let changed = state
            .outputs
            .get(global_name)
            .is_some_and(|out| match &event {
                wl_output::Event::Scale { factor } => (*factor).clamp(1, 4) != out.integer_scale,
                wl_output::Event::Name { name } => name != &out.output_name,
                _ => false,
            });
        if changed {
            state.cancel_for_output(*global_name);
        }
        let Some(out) = state.outputs.get_mut(global_name) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => {
                let clean: String = name
                    .chars()
                    .filter(|&c| !c.is_control() && !super::is_bidi_format_char(c))
                    .take(128)
                    .collect();
                let trimmed = clean.trim();
                out.named = !trimmed.is_empty() && trimmed == name;
                if !trimmed.is_empty() {
                    out.output_name = trimmed.to_string();
                }
            }
            wl_output::Event::Scale { factor } => {
                let clamped = factor.clamp(1, 4);
                if out.integer_scale != clamped {
                    out.integer_scale = clamped;
                    if out.configured {
                        let (pw, ph, _) = out.physical_geometry();
                        out.resize_renderer(&mut state.egl, pw, ph);
                        out.needs_redraw = true;
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u32> for DaemonApp {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
            && state
                .outputs
                .get(global_name)
                .is_some_and(|out| out.preferred_scale_120 != Some(scale))
        {
            state.cancel_for_output(*global_name);
            let Some(out) = state.outputs.get_mut(global_name) else {
                return;
            };
            out.preferred_scale_120 = Some(scale);
            if out.configured {
                let (pw, ph, _) = out.physical_geometry();
                out.resize_renderer(&mut state.egl, pw, ph);
                out.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u32> for DaemonApp {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer_surface.ack_configure(serial);
                if state.outputs.get(global_name).is_some_and(|out| {
                    (width > 0 && width != out.logical_width)
                        || (height > 0 && height != out.logical_height)
                }) {
                    state.cancel_for_output(*global_name);
                }
                let Some(out) = state.outputs.get_mut(global_name) else {
                    return;
                };
                if width > 0 {
                    out.logical_width = width;
                }
                if height > 0 {
                    out.logical_height = height;
                }
                let (pw, ph, scale_120) = out.physical_geometry();
                out.apply_surface_scale_state();

                if out.renderer.is_none() {
                    let surface_ptr = out.wl_surface.id().as_ptr().cast::<c_void>();
                    // SAFETY: `surface_ptr` is our live `wl_surface` proxy pointer.
                    match unsafe {
                        OutputSurfaceRenderer::new(
                            &mut state.egl,
                            surface_ptr,
                            u32_to_i32_clamped(pw),
                            u32_to_i32_clamped(ph),
                        )
                    } {
                        Ok(rend) => out.renderer = Some(rend),
                        Err(err) => {
                            tracing::error!(
                                "failed to create EGL surface for output {}: {err}",
                                out.output_name
                            );
                            return;
                        }
                    }
                } else {
                    out.resize_renderer(&mut state.egl, pw, ph);
                }

                out.configured = true;
                out.needs_redraw = true;
                if !out.announced {
                    out.announced = true;
                    let _ = state.event_tx.send(WallpaperEvent::OutputAdded {
                        output: out.output_name.clone(),
                        logical_width: out.logical_width,
                        logical_height: out.logical_height,
                        physical_width: pw,
                        physical_height: ph,
                        scale_120,
                    });
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.remove_output(*global_name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u32> for DaemonApp {
    fn event(
        state: &mut Self,
        proxy: &wl_callback::WlCallback,
        event: wl_callback::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && let Some(out) = state.outputs.get_mut(global_name)
            && out.frames.finish(proxy)
        {
            // A Done queued before a rollback cannot acknowledge the next
            // load. Only the callback attached to this swap is eligible.
            state.note_frame(*global_name);
        }
    }
}
