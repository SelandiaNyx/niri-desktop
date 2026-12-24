//! `DaemonApp` state struct, layer-surface binding, output management, and IPC command handlers.

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::time::Instant;

use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter;
use tokio::sync::broadcast;
use wayland_client::protocol::{wl_compositor, wl_output};
use wayland_client::QueueHandle;

use crate::crossfade::CrossfadeState;
use crate::fit::{
    FitDisplayOptions, LAYER_SHELL_NAMESPACE, WallpaperFitMode, WallpaperLayer,
    resolve_effective_fit_mode, sanitize_bg_hex,
};
use crate::image_decode::{MediaKind, classify_media_path, decode_static_image};
use crate::ipc::{
    DaemonStatus, IpcRequest, IpcResponse, LoadRequest, OutputStatus, SetFitModeRequest,
    WallpaperEvent, normalize_output_target,
};
use crate::mpv_player::{MpvInitConfig, MpvPlayer};
use crate::renderer::EglState;

use super::{DaemonConfig, WaylandOutputState, apply_layer_to_output};

pub(super) struct DaemonApp {
    pub(super) config: DaemonConfig,
    pub(super) egl: EglState,
    pub(super) wakeup_write_fd: RawFd,
    pub(super) event_tx: broadcast::Sender<WallpaperEvent>,

    pub(super) compositor: Option<wl_compositor::WlCompositor>,
    pub(super) layer_shell: Option<ZwlrLayerShellV1>,
    pub(super) fractional_manager: Option<WpFractionalScaleManagerV1>,
    pub(super) viewporter: Option<WpViewporter>,

    pub(super) pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    pub(super) outputs: HashMap<u32, WaylandOutputState>,

    /// Last global (`output: None`) load request so hotplugged monitors inherit the wallpaper.
    pub(super) default_media: Option<LoadRequest>,
    pub(super) should_shutdown: bool,
}

impl DaemonApp {
    pub(super) fn new(
        config: DaemonConfig,
        egl: EglState,
        wakeup_write_fd: RawFd,
        event_tx: broadcast::Sender<WallpaperEvent>,
    ) -> Self {
        let default_media = config.initial_wallpaper.clone();
        Self {
            config,
            egl,
            wakeup_write_fd,
            event_tx,
            compositor: None,
            layer_shell: None,
            fractional_manager: None,
            viewporter: None,
            pending_outputs: Vec::new(),
            outputs: HashMap::new(),
            default_media,
            should_shutdown: false,
        }
    }

    pub(super) fn bind_layer_surface_for_output(
        &mut self,
        global_name: u32,
        wl_output: wl_output::WlOutput,
        qh: &QueueHandle<Self>,
    ) {
        if self.outputs.contains_key(&global_name) {
            return;
        }
        let (Some(comp), Some(layer_shell)) = (&self.compositor, &self.layer_shell) else {
            self.pending_outputs.push((global_name, wl_output));
            return;
        };

        let wl_surface = comp.create_surface(qh, ());
        // Empty input region so wallpaper never intercepts desktop pointer clicks.
        let empty_region = comp.create_region(qh, ());
        wl_surface.set_input_region(Some(&empty_region));
        empty_region.destroy();

        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale = self
            .fractional_manager
            .as_ref()
            .map(|fm| fm.get_fractional_scale(&wl_surface, qh, global_name));

        let layer = self.config.default_layer;
        let layer_surface = layer_shell.get_layer_surface(
            &wl_surface,
            Some(&wl_output),
            layer.to_wlr_layer(),
            LAYER_SHELL_NAMESPACE.to_string(),
            qh,
            global_name,
        );
        layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer_surface.set_size(0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        wl_surface.commit();

        let has_default = self.default_media.is_some();
        self.outputs.insert(
            global_name,
            WaylandOutputState {
                output_name: format!("output-{global_name}"),
                wl_output,
                wl_surface,
                layer_surface,
                viewport,
                fractional_scale,
                frame_callback: None,
                logical_width: 0,
                logical_height: 0,
                integer_scale: 1,
                preferred_scale_120: None,
                configured: false,
                announced: false,
                closed: false,
                layer,
                display: FitDisplayOptions::default(),
                active_path: None,
                fallback_image: None,
                media_kind: None,
                media_dims: None,
                effective_fit_mode: WallpaperFitMode::Contain,
                paused: false,
                muted: false,
                volume: 100,
                speed: 1.0,
                finite_playback: false,
                at_eof: false,
                requested_hwdec: self.config.default_hwdec.clone(),
                crossfade: CrossfadeState::new(),
                renderer: None,
                mpv: None,
                frame_ready: true,
                needs_redraw: false,
                pending_initial_load: has_default,
                color_sampled_for_current: false,
            },
        );
    }

    pub(super) fn flush_pending_outputs(&mut self, qh: &QueueHandle<Self>) {
        if self.compositor.is_none() || self.layer_shell.is_none() {
            return;
        }
        let queued = std::mem::take(&mut self.pending_outputs);
        for (name, out) in queued {
            self.bind_layer_surface_for_output(name, out, qh);
        }
    }

    pub(super) fn remove_output(&mut self, global_name: u32) {
        if let Some(mut out) = self.outputs.remove(&global_name) {
            let name = out.output_name.clone();
            out.teardown(&mut self.egl);
            let _ = self
                .event_tx
                .send(WallpaperEvent::OutputRemoved { output: name });
        }
    }

    fn matching_output_keys(&self, target: Option<&str>) -> Vec<u32> {
        let norm = normalize_output_target(target);
        match norm {
            None => self.outputs.keys().copied().collect(),
            Some(wanted) => self
                .outputs
                .iter()
                .filter(|(_, o)| o.output_name.eq_ignore_ascii_case(&wanted))
                .map(|(&k, _)| k)
                .collect(),
        }
    }

    pub(super) fn handle_ipc_command(&mut self, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::Ping => IpcResponse::Pong {
                pid: std::process::id(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            IpcRequest::Status => IpcResponse::Status(self.build_status()),
            IpcRequest::Shutdown => {
                self.should_shutdown = true;
                let _ = self.event_tx.send(WallpaperEvent::ShuttingDown);
                IpcResponse::Ok {
                    message: "shutting down".to_string(),
                }
            }
            IpcRequest::Load(load) => self.handle_load(load),
            IpcRequest::SetPaused { paused, output } => {
                self.handle_set_paused(paused, output.as_deref())
            }
            IpcRequest::SetAudio {
                muted,
                volume,
                output,
            } => self.handle_set_audio(muted, volume, output.as_deref()),
            IpcRequest::SetSpeed { speed, output } => {
                self.handle_set_speed(speed, output.as_deref())
            }
            IpcRequest::SetFitMode(fit_req) => self.handle_set_fit_mode(fit_req),
            IpcRequest::SetLayer { layer, output } => {
                self.handle_set_layer(layer, output.as_deref())
            }
            IpcRequest::Subscribe => IpcResponse::Subscribed,
        }
    }

    fn build_status(&self) -> DaemonStatus {
        let mut outputs: Vec<OutputStatus> =
            self.outputs.values().map(WaylandOutputState::to_status).collect();
        outputs.sort_by(|a, b| a.name.cmp(&b.name));
        DaemonStatus {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            socket_path: self.config.socket_path.display().to_string(),
            headless: false,
            default_hwdec: self.config.default_hwdec.clone(),
            default_layer: self.config.default_layer,
            crossfade_ms: self.config.default_crossfade_ms,
            outputs,
        }
    }

    fn handle_load(&mut self, load: LoadRequest) -> IpcResponse {
        let path = PathBuf::from(&load.path);
        if !path.is_file() {
            return IpcResponse::Error {
                message: format!("wallpaper file does not exist: {}", load.path),
            };
        }

        if normalize_output_target(load.output.as_deref()).is_none() {
            self.default_media = Some(load.clone());
        }

        let keys = self.matching_output_keys(load.output.as_deref());
        if keys.is_empty() {
            return IpcResponse::Ok {
                message: format!(
                    "queued '{}' for next configured output",
                    load.path
                ),
            };
        }

        let kind = classify_media_path(&path);
        let decoded_image = if kind == MediaKind::Image {
            match decode_static_image(&path) {
                Ok(img) => Some(img),
                Err(err) => {
                    return IpcResponse::Error {
                        message: err.to_string(),
                    };
                }
            }
        } else {
            None
        };

        let mut loaded_count = 0_usize;
        let mut last_err: Option<String> = None;
        for key in keys {
            match self.apply_load_to_output(key, &load, kind, decoded_image.as_ref()) {
                Ok(()) => loaded_count += 1,
                Err(err) => last_err = Some(err),
            }
        }

        if loaded_count == 0
            && let Some(err) = last_err
        {
            IpcResponse::Error { message: err }
        } else {
            IpcResponse::Ok {
                message: format!("loaded '{}' onto {loaded_count} output(s)", load.path),
            }
        }
    }

    pub(super) fn apply_load_to_output(
        &mut self,
        key: u32,
        load: &LoadRequest,
        kind: MediaKind,
        decoded_image: Option<&crate::image_decode::DecodedImage>,
    ) -> Result<(), String> {
        let Some(out) = self.outputs.get_mut(&key) else {
            return Err("output no longer exists".to_string());
        };

        if let Some(fit_mode) = load.fit_mode {
            out.display.fit_mode = fit_mode;
        }
        if let Some(ax) = load.align_x {
            out.display.align_x = ax;
        }
        if let Some(ay) = load.align_y {
            out.display.align_y = ay;
        }
        if let Some(z) = load.zoom {
            out.display.zoom = z;
        }
        if let Some(ref bg) = load.bg_color {
            out.display.bg_color = sanitize_bg_hex(bg);
        }
        if let Some(blur) = load.blur_backdrop {
            out.display.blur_backdrop = blur;
        }
        if let Some(finite) = load.finite_playback {
            out.finite_playback = finite;
        }
        if let Some(paused) = load.paused {
            out.paused = paused;
        }
        if let Some(muted) = load.muted {
            out.muted = muted;
        }
        if let Some(vol) = load.volume {
            out.volume = vol.min(100);
        }
        if let Some(speed) = load.speed
            && speed.is_finite()
        {
            out.speed = speed.clamp(0.25, 4.0);
        }
        if let Some(ref hw) = load.hwdec
            && !hw.trim().is_empty()
        {
            out.requested_hwdec = hw.trim().to_string();
        }
        if let Some(layer) = load.layer {
            apply_layer_to_output(out, layer);
        }
        out.fallback_image = load.fallback_image.clone();

        let crossfade_ms = load
            .crossfade_ms
            .unwrap_or(self.config.default_crossfade_ms);
        let (pw, ph, _) = out.physical_geometry();

        // Capture snapshot of currently displayed frame before replacing so there is NEVER a black flash.
        let had_prev = if let Some(ref mut rend) = out.renderer {
            rend.snapshot_current_to_previous(&mut self.egl)
                .unwrap_or(false)
        } else {
            false
        };

        out.active_path = Some(load.path.clone());
        out.media_kind = Some(kind);
        out.at_eof = false;
        out.pending_initial_load = false;
        out.color_sampled_for_current = false;

        match kind {
            MediaKind::Image => {
                // Stop & destroy any libmpv player when showing a static image (0 background threads!).
                if let Some(mut mpv) = out.mpv.take() {
                    if let Some(ref rend) = out.renderer
                        // SAFETY: `rend.egl_surface()` is a valid live `EGLSurface` owned by `out`.
                        && unsafe { self.egl.make_current(rend.egl_surface()) }.is_ok()
                    {
                        // SAFETY: EGL context is current.
                        unsafe { mpv.free_render_context() };
                    }
                    drop(mpv);
                }
                let Some(img) = decoded_image else {
                    return Err("missing decoded image payload".to_string());
                };
                out.media_dims = Some((img.width, img.height));
                out.effective_fit_mode = resolve_effective_fit_mode(
                    out.display.fit_mode,
                    out.media_dims,
                    Some((pw, ph)),
                );
                if let Some(ref mut rend) = out.renderer {
                    rend.upload_static_image(&mut self.egl, img)
                        .map_err(|e| e.to_string())?;
                    rend.render_static_into_curr(&mut self.egl, &out.display)
                        .map_err(|e| e.to_string())?;
                }
                if had_prev && crossfade_ms > 0 {
                    out.crossfade.begin_blend(Instant::now(), crossfade_ms);
                } else {
                    out.crossfade.cancel();
                }
                out.needs_redraw = true;
                let _ = self.event_tx.send(WallpaperEvent::MediaLoaded {
                    output: out.output_name.clone(),
                    path: load.path.clone(),
                    kind: MediaKind::Image,
                    width: img.width,
                    height: img.height,
                });
                let frame = crate::color_sample::sample_static_image_color_field(
                    Path::new(&load.path),
                    img,
                );
                out.color_sampled_for_current = true;
                let _ = self.event_tx.send(crate::color_sample::frame_to_color_field_event(
                    out.output_name.clone(),
                    load.path.clone(),
                    &frame,
                    true,
                ));
                Ok(())
            }
            MediaKind::Video => {
                if let Some(ref mut rend) = out.renderer {
                    rend.clear_static_texture(&mut self.egl);
                }

                // Lazily create `MpvPlayer` + OpenGL render context on this output's EGL context.
                if out.mpv.is_none() {
                    let init_cfg = MpvInitConfig {
                        hwdec: out.requested_hwdec.clone(),
                        headless_audio_null: false,
                        muted: out.muted,
                        volume: out.volume,
                        speed: out.speed,
                        finite_playback: out.finite_playback,
                    };
                    let mut mpv = MpvPlayer::new(&init_cfg, Some(self.wakeup_write_fd))
                        .map_err(|e| e.to_string())?;
                    if let Some(ref rend) = out.renderer {
                        // SAFETY: `rend.egl_surface()` is a valid live EGLSurface owned by `out`.
                        unsafe { self.egl.make_current(rend.egl_surface()) }
                            .map_err(|e| e.to_string())?;
                        // SAFETY: EGL context is current and `wl_display_ptr` lives for daemon lifetime.
                        unsafe {
                            mpv.init_opengl_render_context(
                                self.egl.wl_display_ptr(),
                                self.egl.gles_dl_handle(),
                            )
                            .map_err(|e| e.to_string())?;
                        }
                    }
                    out.mpv = Some(mpv);
                }

                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_hwdec(&out.requested_hwdec);
                    let _ = mpv.set_finite_playback(out.finite_playback);
                    let _ = mpv.set_audio(out.muted, out.volume);
                    let _ = mpv.set_speed(out.speed);
                    let _ = mpv.set_paused(out.paused);
                    out.effective_fit_mode = mpv
                        .apply_display_options(&out.display, Some((pw, ph)))
                        .unwrap_or(WallpaperFitMode::Contain);
                    mpv.load_file(&load.path).map_err(|e| e.to_string())?;
                }

                out.media_dims = None;
                if had_prev && crossfade_ms > 0 {
                    // Hold previous snapshot at 100% until mpv delivers frame 1 of the new video!
                    out.crossfade.arm_after_snapshot(crossfade_ms);
                } else {
                    out.crossfade.cancel();
                }
                out.needs_redraw = true;
                Ok(())
            }
        }
    }

    fn handle_set_paused(&mut self, paused: bool, output: Option<&str>) -> IpcResponse {
        let keys = self.matching_output_keys(output);
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                out.paused = paused;
                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_paused(paused);
                }
                if !paused {
                    out.needs_redraw = true;
                }
                let _ = self.event_tx.send(WallpaperEvent::PausedChanged {
                    output: out.output_name.clone(),
                    paused,
                });
            }
        }
        IpcResponse::Ok {
            message: format!("paused={paused}"),
        }
    }

    fn handle_set_audio(
        &mut self,
        muted: Option<bool>,
        volume: Option<u8>,
        output: Option<&str>,
    ) -> IpcResponse {
        let keys = self.matching_output_keys(output);
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                if let Some(m) = muted {
                    out.muted = m;
                }
                if let Some(v) = volume {
                    out.volume = v.min(100);
                }
                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_audio(out.muted, out.volume);
                }
            }
        }
        IpcResponse::Ok {
            message: "audio updated".to_string(),
        }
    }

    fn handle_set_speed(&mut self, speed: f64, output: Option<&str>) -> IpcResponse {
        let clamped = if speed.is_finite() {
            speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let keys = self.matching_output_keys(output);
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                out.speed = clamped;
                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_speed(clamped);
                }
            }
        }
        IpcResponse::Ok {
            message: format!("speed={clamped:.2}"),
        }
    }

    fn handle_set_fit_mode(&mut self, req: SetFitModeRequest) -> IpcResponse {
        let keys = self.matching_output_keys(req.output.as_deref());
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                out.display.fit_mode = req.fit_mode;
                if let Some(ax) = req.align_x {
                    out.display.align_x = ax;
                }
                if let Some(ay) = req.align_y {
                    out.display.align_y = ay;
                }
                if let Some(z) = req.zoom {
                    out.display.zoom = z;
                }
                if let Some(ref bg) = req.bg_color {
                    out.display.bg_color = sanitize_bg_hex(bg);
                }
                if let Some(blur) = req.blur_backdrop {
                    out.display.blur_backdrop = blur;
                }
                if let Some(finite) = req.finite_playback {
                    out.finite_playback = finite;
                    if let Some(ref mut mpv) = out.mpv {
                        let _ = mpv.set_finite_playback(finite);
                    }
                    // If switched back from finite to looping while parked at EOF, reload cleanly.
                    if !finite
                        && out.at_eof
                        && let Some(ref path) = out.active_path.clone()
                        && let Some(ref mut mpv) = out.mpv
                    {
                        let _ = mpv.load_file(path);
                        out.at_eof = false;
                    }
                }

                let (pw, ph, _) = out.physical_geometry();
                if let Some(ref mut mpv) = out.mpv {
                    out.effective_fit_mode = mpv
                        .apply_display_options(&out.display, Some((pw, ph)))
                        .unwrap_or(WallpaperFitMode::Contain);
                } else {
                    out.effective_fit_mode = resolve_effective_fit_mode(
                        out.display.fit_mode,
                        out.media_dims,
                        Some((pw, ph)),
                    );
                    if let Some(ref mut rend) = out.renderer {
                        let _ = rend.render_static_into_curr(&mut self.egl, &out.display);
                    }
                }
                out.needs_redraw = true;
            }
        }
        IpcResponse::Ok {
            message: format!("fit_mode={}", req.fit_mode.as_str()),
        }
    }

    fn handle_set_layer(&mut self, layer: WallpaperLayer, output: Option<&str>) -> IpcResponse {
        if normalize_output_target(output).is_none() {
            self.config.default_layer = layer;
        }
        let keys = self.matching_output_keys(output);
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                apply_layer_to_output(out, layer);
                out.needs_redraw = true;
            }
        }
        IpcResponse::Ok {
            message: format!("layer={}", layer.as_str()),
        }
    }
}
