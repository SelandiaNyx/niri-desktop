//! Native `zwlr_layer_shell_v1` multi-output fractional-scale Wayland wallpaper daemon
//! integrating `libmpv`, `EGL 1.5` / `GLES 3.2` GPU crossfade, and the NDJSON Unix socket IPC.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use niridesk_wayland::official::wp_fractional_scale_v1::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use niridesk_wayland::official::wp_viewporter::{
    wp_viewport::WpViewport,
    wp_viewporter::WpViewporter,
};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, watch};
use wayland_client::protocol::{wl_callback, wl_compositor, wl_output, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};

use crate::crossfade::{CrossfadeState, DEFAULT_CROSSFADE_MS};
use crate::fit::{
    FitDisplayOptions, LAYER_SHELL_NAMESPACE, WallpaperFitMode, WallpaperLayer,
    physical_size_from_scale_120, resolve_effective_fit_mode, sanitize_bg_hex,
};
use crate::image_decode::{MediaKind, classify_media_path, decode_static_image};
use crate::ipc::{
    DaemonStatus, IncomingIpcCommand, IpcError, IpcRequest, IpcResponse, LoadRequest, OutputStatus,
    SetFitModeRequest, WallpaperEvent, bind_private_socket, default_socket_path,
    normalize_output_target, run_ipc_server,
};
use crate::mpv_player::{MpvEvent, MpvInitConfig, MpvPlayer};
use crate::renderer::{EglState, OutputSurfaceRenderer, RenderError};

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("Wayland connection failed: {0}")]
    WaylandConnect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    WaylandDispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland wire error: {0}")]
    WaylandBackend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("EGL/GLES renderer error: {0}")]
    Render(#[from] RenderError),

    #[error("IPC server error: {0}")]
    Ipc(#[from] IpcError),

    #[error("system I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Startup configuration for `niridesk-wallpaperd`.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub socket_path: PathBuf,
    pub default_layer: WallpaperLayer,
    pub default_hwdec: String,
    pub default_crossfade_ms: u64,
    pub initial_wallpaper: Option<LoadRequest>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            socket_path: default_socket_path(),
            default_layer: WallpaperLayer::Background,
            default_hwdec: "vaapi".to_string(),
            default_crossfade_ms: DEFAULT_CROSSFADE_MS,
            initial_wallpaper: None,
        }
    }
}

/// Create a non-blocking `O_CLOEXEC | O_NONBLOCK` wakeup pipe `(read_end, write_end)`.
fn create_wakeup_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1_i32; 2];
    // SAFETY: `pipe2` initializes both file descriptors atomically with `O_CLOEXEC | O_NONBLOCK`.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Both fds are freshly created and owned by us.
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read_fd, write_fd))
}

fn drain_wakeup_pipe(fd: RawFd) {
    let mut buf = [0_u8; 64];
    loop {
        // SAFETY: Reading from non-blocking wakeup pipe into local stack buffer.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

/// Per-output runtime state in the native Wayland wallpaper daemon.
struct WaylandOutputState {
    output_name: String,
    wl_output: wl_output::WlOutput,
    wl_surface: wl_surface::WlSurface,
    layer_surface: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    frame_callback: Option<wl_callback::WlCallback>,

    logical_width: u32,
    logical_height: u32,
    integer_scale: i32,
    preferred_scale_120: Option<u32>,
    configured: bool,
    announced: bool,
    closed: bool,

    layer: WallpaperLayer,
    display: FitDisplayOptions,
    active_path: Option<String>,
    fallback_image: Option<String>,
    media_kind: Option<MediaKind>,
    media_dims: Option<(u32, u32)>,
    effective_fit_mode: WallpaperFitMode,

    paused: bool,
    muted: bool,
    volume: u8,
    speed: f64,
    finite_playback: bool,
    at_eof: bool,
    requested_hwdec: String,

    crossfade: CrossfadeState,
    renderer: Option<OutputSurfaceRenderer>,
    mpv: Option<MpvPlayer>,

    frame_ready: bool,
    needs_redraw: bool,
    pending_initial_load: bool,
    color_sampled_for_current: bool,
}

impl WaylandOutputState {
    fn physical_geometry(&self) -> (u32, u32, u32) {
        let lw = self.logical_width.max(1);
        let lh = self.logical_height.max(1);
        if let (Some(scale_120), Some(_)) = (self.preferred_scale_120, &self.viewport)
            && scale_120 > 0
        {
            let (pw, ph) = physical_size_from_scale_120(lw, lh, scale_120);
            return (pw, ph, scale_120);
        }
        let s = self.integer_scale.clamp(1, 4) as u32;
        (lw * s, lh * s, s * 120)
    }

    fn apply_surface_scale_state(&self) {
        if let (Some(scale_120), Some(vp)) = (self.preferred_scale_120, &self.viewport)
            && scale_120 > 0
            && self.logical_width > 0
            && self.logical_height > 0
        {
            self.wl_surface.set_buffer_scale(1);
            vp.set_destination(self.logical_width as i32, self.logical_height as i32);
        } else {
            self.wl_surface
                .set_buffer_scale(self.integer_scale.clamp(1, 4));
        }
    }

    fn to_status(&self) -> OutputStatus {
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
            frame_callbacks_active: self.frame_callback.is_some(),
        }
    }

    /// Tear down mpv render context -> mpv handle -> GL/EGL surface -> Wayland proxies in safe order.
    fn teardown(&mut self, egl: &mut EglState) {
        if let Some(mut mpv) = self.mpv.take() {
            if let Some(ref rend) = self.renderer
                && unsafe { egl.make_current(rend.egl_surface()) }.is_ok()
            {
                // SAFETY: EGL context is current and matches the context that created `render_ctx`.
                unsafe { mpv.free_render_context() };
            }
            drop(mpv);
        }
        if let Some(mut rend) = self.renderer.take() {
            rend.destroy(egl);
        }
        let _ = self.frame_callback.take();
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

struct DaemonApp {
    config: DaemonConfig,
    egl: EglState,
    wakeup_write_fd: RawFd,
    event_tx: broadcast::Sender<WallpaperEvent>,

    compositor: Option<wl_compositor::WlCompositor>,
    layer_shell: Option<ZwlrLayerShellV1>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,

    pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    outputs: HashMap<u32, WaylandOutputState>,

    /// Last global (`output: None`) load request so hotplugged monitors inherit the wallpaper.
    default_media: Option<LoadRequest>,
    should_shutdown: bool,
}

impl DaemonApp {
    fn new(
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

    fn bind_layer_surface_for_output(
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

    fn flush_pending_outputs(&mut self, qh: &QueueHandle<Self>) {
        if self.compositor.is_none() || self.layer_shell.is_none() {
            return;
        }
        let queued = std::mem::take(&mut self.pending_outputs);
        for (name, out) in queued {
            self.bind_layer_surface_for_output(name, out, qh);
        }
    }

    fn remove_output(&mut self, global_name: u32) {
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

    fn handle_ipc_command(&mut self, req: IpcRequest) -> IpcResponse {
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

    fn apply_load_to_output(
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

    /// Poll all per-output `libmpv` event queues non-blockingly and translate `MPV_EVENT_END_FILE`
    /// (`MPV_END_FILE_REASON_EOF`), dimension reconfigs, and fallback error recovery.
    fn process_mpv_events(&mut self) {
        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        let mut fallback_loads: Vec<(u32, String)> = Vec::new();

        for key in keys {
            let Some(out) = self.outputs.get_mut(&key) else {
                continue;
            };
            let events = match out.mpv.as_mut() {
                Some(mpv) => mpv.poll_events(),
                None => continue,
            };

            let (pw, ph, _) = out.physical_geometry();
            for ev in events {
                match ev {
                    MpvEvent::FileLoaded { path } => {
                        let dims = out.mpv.as_ref().and_then(MpvPlayer::video_dims);
                        if let Some((w, h)) = dims {
                            out.media_dims = Some((w, h));
                        }
                        if let Some(p) = path {
                            let (w, h) = out.media_dims.unwrap_or((0, 0));
                            let _ = self.event_tx.send(WallpaperEvent::MediaLoaded {
                                output: out.output_name.clone(),
                                path: p,
                                kind: MediaKind::Video,
                                width: w,
                                height: h,
                            });
                        }
                    }
                    MpvEvent::VideoReconfig { width, height } => {
                        if let (Some(w), Some(h)) = (width, height) {
                            out.media_dims = Some((w, h));
                            if let Some(ref mut mpv) = out.mpv {
                                out.effective_fit_mode = mpv
                                    .apply_display_options(&out.display, Some((pw, ph)))
                                    .unwrap_or(out.effective_fit_mode);
                            }
                            out.needs_redraw = true;
                        }
                    }
                    MpvEvent::PlaybackRestart => {
                        out.needs_redraw = true;
                    }
                    MpvEvent::EndFileEof { path } => {
                        // Last decoded frame stays pinned in `curr_target` FBO (zero black flash!).
                        out.at_eof = true;
                        let eof_path = path
                            .or_else(|| out.active_path.clone())
                            .unwrap_or_default();
                        tracing::info!(
                            "video EOF on output={} path={}",
                            out.output_name,
                            eof_path
                        );
                        let _ = self.event_tx.send(WallpaperEvent::VideoEof {
                            output: out.output_name.clone(),
                            path: eof_path,
                        });
                    }
                    MpvEvent::EndFileError { path, error } => {
                        let err_path = path
                            .or_else(|| out.active_path.clone())
                            .unwrap_or_default();
                        tracing::warn!(
                            "libmpv playback error on output={} path={}: {}",
                            out.output_name,
                            err_path,
                            error
                        );
                        let _ = self.event_tx.send(WallpaperEvent::MediaError {
                            output: out.output_name.clone(),
                            path: err_path,
                            error,
                        });
                        if let Some(ref fallback) = out.fallback_image
                            && Path::new(fallback).is_file()
                        {
                            fallback_loads.push((key, fallback.clone()));
                        } else if let Some(ref mut rend) = out.renderer {
                            rend.rollback_snapshot_on_error();
                            out.crossfade.cancel();
                            out.needs_redraw = true;
                        }
                    }
                    MpvEvent::HwdecChanged(hw) => {
                        tracing::debug!(
                            "output={} active hwdec={:?}",
                            out.output_name,
                            hw
                        );
                    }
                    MpvEvent::Shutdown => {}
                }
            }
        }

        for (key, fb_path) in fallback_loads {
            if let Ok(img) = decode_static_image(Path::new(&fb_path)) {
                let mut req = LoadRequest::new(fb_path);
                req.crossfade_ms = Some(self.config.default_crossfade_ms);
                let _ = self.apply_load_to_output(key, &req, MediaKind::Image, Some(&img));
            }
        }
    }

    /// Render any outputs with pending frames, active video updates, or active 300ms crossfades.
    ///
    /// When an output is paused (or displaying a settled static image) and not crossfading,
    /// NO frame callbacks are requested, keeping CPU/GPU utilization near 0%.
    fn render_ready_outputs(&mut self, qh: &QueueHandle<Self>) {
        // Trigger initial wallpaper load on freshly configured outputs.
        if let Some(default_req) = self.default_media.clone() {
            let pending_keys: Vec<u32> = self
                .outputs
                .iter()
                .filter(|(_, o)| o.configured && o.pending_initial_load)
                .map(|(&k, _)| k)
                .collect();
            if !pending_keys.is_empty() {
                let kind = classify_media_path(Path::new(&default_req.path));
                let decoded = if kind == MediaKind::Image {
                    decode_static_image(Path::new(&default_req.path)).ok()
                } else {
                    None
                };
                for key in pending_keys {
                    let _ =
                        self.apply_load_to_output(key, &default_req, kind, decoded.as_ref());
                }
            }
        }

        let now = Instant::now();
        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for key in keys {
            let Some(out) = self.outputs.get_mut(&key) else {
                continue;
            };
            if !out.configured || out.closed || !out.frame_ready {
                continue;
            }

            let mpv_wants_update = out.mpv.as_ref().is_some_and(|m| {
                (!out.paused || out.crossfade.uses_previous_snapshot())
                    && !out.at_eof
                    && m.take_render_update_pending()
            });
            let animating_crossfade = out.crossfade.is_animating();

            if !out.needs_redraw && !mpv_wants_update && !animating_crossfade {
                continue;
            }

            if out.renderer.is_none() {
                continue;
            }
            out.apply_surface_scale_state();

            let mut mpv_swapped = false;
            if let (Some(rend), Some(mpv)) = (out.renderer.as_mut(), out.mpv.as_mut())
                && !out.at_eof
            {
                // Initialize mpv render context lazily if output configured after Load.
                if !mpv.has_render_context()
                    && unsafe { self.egl.make_current(rend.egl_surface()) }.is_ok()
                {
                    // SAFETY: EGL context is current.
                    let _ = unsafe {
                        mpv.init_opengl_render_context(
                            self.egl.wl_display_ptr(),
                            self.egl.gles_dl_handle(),
                        )
                    };
                }

                let force = out.needs_redraw && !out.crossfade.uses_previous_snapshot();
                if (!out.paused || force || out.crossfade.uses_previous_snapshot())
                    && let Ok(rendered) = rend.render_mpv_into_curr(&mut self.egl, mpv, force)
                    && rendered
                {
                    mpv_swapped = true;
                    if mpv.has_rendered_frame_for_current() {
                        out.crossfade.notify_first_frame_ready(now);
                        if !out.color_sampled_for_current {
                            out.color_sampled_for_current = true;
                            if let Some(rgba) = rend.sample_curr_target_rgba(
                                &mut self.egl,
                                niridesk_design::SAMPLE_WIDTH as i32,
                                niridesk_design::SAMPLE_HEIGHT as i32,
                            ) {
                                let frame =
                                    crate::color_sample::sample_video_first_frame_color_field(
                                        &rgba,
                                    );
                                let _ = self.event_tx.send(
                                    crate::color_sample::frame_to_color_field_event(
                                        out.output_name.clone(),
                                        out.active_path.clone().unwrap_or_default(),
                                        &frame,
                                        true,
                                    ),
                                );
                            }
                        }
                    }
                }
            }

            let mix = out.crossfade.sample(now);
            let bg_rgb = out.display.bg_rgb_f32();

            // Request the next compositor frame callback ONLY if we still have ongoing animation
            // (active crossfade or unpaused video playback); paused/static surfaces stay idle at 0%!
            let keep_ticking = out.crossfade.is_animating()
                || (out.media_kind == Some(MediaKind::Video) && !out.paused && !out.at_eof);
            if keep_ticking {
                let cb = out.wl_surface.frame(qh, key);
                out.frame_callback = Some(cb);
                out.frame_ready = false;
            } else {
                out.frame_ready = true;
            }

            let swap_mpv = if mpv_swapped { out.mpv.as_ref() } else { None };
            if let Some(ref mut rend) = out.renderer {
                if let Err(err) = rend.present(&mut self.egl, mix, bg_rgb, swap_mpv) {
                    tracing::warn!("present failed on output {}: {err}", out.output_name);
                }
                if !out.crossfade.uses_previous_snapshot() && rend.has_prev_target() {
                    rend.release_previous_target(&mut self.egl);
                }
            }
            out.needs_redraw = false;
        }
    }

    fn compute_poll_timeout_ms(&self) -> i32 {
        // Active crossfades tick via compositor frame callbacks, with a 16ms safety ceiling
        // in case a compositor throttles hidden background callbacks.
        if self.outputs.values().any(|o| o.crossfade.is_animating()) {
            return 16;
        }
        // If any unpaused video has a pending mpv callback/event already queued, return immediately.
        if self
            .outputs
            .values()
            .any(|o| !o.paused && o.mpv.as_ref().is_some_and(MpvPlayer::has_pending_work))
        {
            return 0;
        }
        // Completely idle (paused or static settled image): block indefinitely until Wayland/IPC/mpv wakes us!
        -1
    }

    fn teardown_all(&mut self) {
        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for key in keys {
            if let Some(mut out) = self.outputs.remove(&key) {
                out.teardown(&mut self.egl);
            }
        }
        for (_, wl_out) in self.pending_outputs.drain(..) {
            if Proxy::version(&wl_out) >= 3 {
                wl_out.release();
            }
        }
        self.egl.destroy_programs_if_current();
    }
}

fn apply_layer_to_output(out: &mut WaylandOutputState, layer: WallpaperLayer) {
    if out.layer == layer {
        return;
    }
    out.layer = layer;
    if Proxy::version(&out.layer_surface) >= 2 {
        out.layer_surface.set_layer(layer.to_wlr_layer());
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
                        && state.viewporter.is_some()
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
        let Some(out) = state.outputs.get_mut(global_name) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => {
                if !name.trim().is_empty() {
                    out.output_name = name;
                }
            }
            wl_output::Event::Scale { factor } => {
                let clamped = factor.clamp(1, 4);
                if out.integer_scale != clamped {
                    out.integer_scale = clamped;
                    if out.configured {
                        let (pw, ph, _) = out.physical_geometry();
                        if let Some(ref mut rend) = out.renderer {
                            let _ = rend.resize(&mut state.egl, pw as i32, ph as i32);
                            if out.media_kind == Some(MediaKind::Image) {
                                let _ = rend.render_static_into_curr(&mut state.egl, &out.display);
                            }
                        }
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
            && let Some(out) = state.outputs.get_mut(global_name)
            && out.preferred_scale_120 != Some(scale)
        {
            out.preferred_scale_120 = Some(scale);
            if out.configured {
                let (pw, ph, _) = out.physical_geometry();
                if let Some(ref mut rend) = out.renderer {
                    let _ = rend.resize(&mut state.egl, pw as i32, ph as i32);
                    if out.media_kind == Some(MediaKind::Image) {
                        let _ = rend.render_static_into_curr(&mut state.egl, &out.display);
                    }
                }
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
                            pw as i32,
                            ph as i32,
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
                } else if let Some(ref mut rend) = out.renderer {
                    let _ = rend.resize(&mut state.egl, pw as i32, ph as i32);
                    if out.media_kind == Some(MediaKind::Image) {
                        let _ = rend.render_static_into_curr(&mut state.egl, &out.display);
                    }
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
        _proxy: &wl_callback::WlCallback,
        event: wl_callback::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && let Some(out) = state.outputs.get_mut(global_name)
        {
            out.frame_callback = None;
            out.frame_ready = true;
        }
    }
}

/// Run the full native Wayland + libmpv + EGL/GLES 3.2 + NDJSON IPC wallpaper daemon.
pub fn run_daemon(config: DaemonConfig) -> Result<(), DaemonError> {
    let conn = Connection::connect_to_env()?;
    let wl_display_ptr = conn.backend().display_ptr().cast::<c_void>();

    // SAFETY: `conn` outlives `egl` for the entire lifetime of `run_daemon`.
    let egl = unsafe { EglState::new_wayland(wl_display_ptr)? };

    let (wakeup_read, wakeup_write) = create_wakeup_pipe()?;
    let wakeup_write_raw = wakeup_write.as_raw_fd();

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<IncomingIpcCommand>();
    let (event_tx, _event_rx) = broadcast::channel::<WallpaperEvent>(128);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Spawn dedicated Tokio runtime for the Unix-socket NDJSON IPC server & POSIX signals.
    let ipc_socket_path = config.socket_path.clone();
    let ipc_event_tx = event_tx.clone();
    let ipc_shutdown_tx = shutdown_tx.clone();
    let ipc_ready_tx = std::sync::mpsc::sync_channel::<Result<(), IpcError>>(1);
    let (ready_sender, ready_receiver) = ipc_ready_tx;

    let ipc_thread = thread::Builder::new()
        .name("wallpaperd-ipc".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = ready_sender.send(Err(IpcError::Io(err)));
                    return;
                }
            };

            rt.block_on(async move {
                let listener = match bind_private_socket(&ipc_socket_path).await {
                    Ok(l) => {
                        let _ = ready_sender.send(Ok(()));
                        l
                    }
                    Err(err) => {
                        let _ = ready_sender.send(Err(err));
                        return;
                    }
                };

                // Graceful SIGTERM / SIGINT bridge into daemon wakeup pipe.
                let sig_shutdown = ipc_shutdown_tx.clone();
                let sig_cmd_tx = cmd_tx.clone();
                tokio::spawn(async move {
                    let mut sigterm =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                            .ok();
                    let mut sigint =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
                            .ok();
                    tokio::select! {
                        _ = async {
                            if let Some(ref mut s) = sigterm {
                                let _ = s.recv().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                        _ = async {
                            if let Some(ref mut s) = sigint {
                                let _ = s.recv().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                    }
                    let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
                    let _ = sig_cmd_tx.send(IncomingIpcCommand {
                        request: IpcRequest::Shutdown,
                        reply_tx,
                    });
                    let byte = [1_u8];
                    // SAFETY: Non-blocking wakeup write.
                    unsafe {
                        let _ = libc::write(
                            wakeup_write_raw,
                            byte.as_ptr().cast::<c_void>(),
                            1,
                        );
                    }
                    let _ = sig_shutdown.send(true);
                });

                run_ipc_server(
                    listener,
                    ipc_socket_path,
                    cmd_tx,
                    ipc_event_tx,
                    shutdown_rx,
                    Some(wakeup_write_raw),
                )
                .await;
            });
        })?;

    match ready_receiver.recv() {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(DaemonError::Ipc(err)),
        Err(_) => {
            return Err(DaemonError::Io(io::Error::other(
                "IPC thread terminated before binding socket",
            )));
        }
    }

    let mut event_queue: EventQueue<DaemonApp> = conn.new_event_queue();
    let qh = event_queue.handle();
    let display = conn.display();
    let _registry = display.get_registry(&qh, ());

    let mut app = DaemonApp::new(config, egl, wakeup_write_raw, event_tx);

    // Initial roundtrip discovers compositor, layer-shell, viewporter, fractional-scale, and outputs.
    event_queue.roundtrip(&mut app)?;
    if app.compositor.is_none() {
        app.teardown_all();
        let _ = shutdown_tx.send(true);
        let _ = ipc_thread.join();
        return Err(DaemonError::MissingGlobal("wl_compositor"));
    }
    if app.layer_shell.is_none() {
        app.teardown_all();
        let _ = shutdown_tx.send(true);
        let _ = ipc_thread.join();
        return Err(DaemonError::MissingGlobal("zwlr_layer_shell_v1"));
    }
    // Now that optional globals (`wp_viewporter`, `wp_fractional_scale_manager_v1`) have arrived,
    // bind all startup `wl_output`s into layer surfaces before the second roundtrip.
    app.flush_pending_outputs(&qh);
    // Second roundtrip receives initial wl_output names & zwlr_layer_surface_v1 configures.
    event_queue.roundtrip(&mut app)?;

    let wl_fd = conn.as_fd().as_raw_fd();
    let wake_fd = wakeup_read.as_raw_fd();

    let mut loop_err: Option<DaemonError> = None;
    while !app.should_shutdown {
        // 1. Drain any incoming NDJSON IPC commands immediately.
        while let Ok(cmd) = cmd_rx.try_recv() {
            let resp = app.handle_ipc_command(cmd.request);
            let _ = cmd.reply_tx.send(resp);
            if app.should_shutdown {
                break;
            }
        }
        if app.should_shutdown {
            break;
        }

        // 2. Drain libmpv events (EOF, dimension reconfig, errors) before rendering.
        app.process_mpv_events();

        // 3. Render ready outputs (paused/static settled outputs skip frame callbacks for ~0% load).
        app.render_ready_outputs(&qh);

        // 4. Dispatch pending Wayland events and flush outgoing requests.
        if let Err(err) = event_queue.dispatch_pending(&mut app) {
            loop_err = Some(err.into());
            break;
        }
        let _ = conn.flush();

        if app.should_shutdown {
            break;
        }

        // Drain any Wayland events already buffered in libwayland (e.g. by `eglSwapBuffers`)
        // BEFORE blocking in `poll(2)`, preventing lost-event deadlocks.
        let read_guard = {
            let mut g = None;
            let mut dispatch_err = None;
            for _ in 0..8 {
                if let Some(guard) = event_queue.prepare_read() {
                    g = Some(guard);
                    break;
                }
                if let Err(err) = event_queue.dispatch_pending(&mut app) {
                    dispatch_err = Some(err);
                    break;
                }
            }
            if let Some(err) = dispatch_err {
                loop_err = Some(err.into());
                break;
            }
            if g.is_none() {
                continue;
            }
            g
        };

        // 5. Block cleanly in `poll(2)` until Wayland, IPC, or libmpv wakes us.
        let timeout_ms = app.compute_poll_timeout_ms();
        let mut pfds = [
            libc::pollfd {
                fd: wl_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        // SAFETY: Valid `pollfd` array of length 2.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            drop(read_guard);
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            loop_err = Some(DaemonError::Io(err));
            break;
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            drain_wakeup_pipe(wake_fd);
        }

        if (pfds[0].revents & (libc::POLLERR | libc::POLLHUP)) != 0 {
            drop(read_guard);
            tracing::info!("Wayland display closed; shutting down niridesk-wallpaperd");
            break;
        }

        if (pfds[0].revents & libc::POLLIN) != 0 {
            if let Some(guard) = read_guard
                && let Err(err) = guard.read()
            {
                tracing::warn!("Wayland read error: {err}");
                break;
            }
            if let Err(err) = event_queue.dispatch_pending(&mut app) {
                loop_err = Some(err.into());
                break;
            }
        } else {
            drop(read_guard);
        }
    }

    app.teardown_all();
    let _ = shutdown_tx.send(true);
    // Keep `wakeup_write` alive until IPC server exits on ALL exit paths (prevents FD UAF).
    let _ = ipc_thread.join();
    drop(wakeup_write);
    drop(wakeup_read);
    if let Some(err) = loop_err {
        return Err(err);
    }
    Ok(())
}

// ============================================================================
// Headless IPC & EOF Verification Harness (used by `--self-test` and tests)
// ============================================================================

/// Headless in-process IPC daemon harness for testing the full NDJSON protocol,
/// state updates, and `VideoEof { output, path }` subscriber broadcast over a real Unix socket.
pub struct HeadlessDaemonHarness {
    socket_path: PathBuf,
    event_tx: broadcast::Sender<WallpaperEvent>,
    shutdown_tx: watch::Sender<bool>,
    server_task: tokio::task::JoinHandle<()>,
    loop_task: tokio::task::JoinHandle<()>,
}

impl HeadlessDaemonHarness {
    /// Start a headless wallpaper daemon on `socket_path` with a virtual 4K @ 1.25x output `"SELFTEST-OUT-1"`.
    pub async fn start(socket_path: PathBuf) -> Result<Self, IpcError> {
        let listener = bind_private_socket(&socket_path).await?;
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<IncomingIpcCommand>();
        let (event_tx, _event_rx) = broadcast::channel::<WallpaperEvent>(64);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let srv_path = socket_path.clone();
        let srv_events = event_tx.clone();
        let srv_shutdown = shutdown_rx.clone();
        let server_task = tokio::spawn(async move {
            run_ipc_server(listener, srv_path, cmd_tx, srv_events, srv_shutdown, None).await;
        });

        let loop_path = socket_path.clone();
        let loop_events = event_tx.clone();
        let loop_shutdown_tx = shutdown_tx.clone();
        let loop_task = tokio::spawn(async move {
            let mut output = OutputStatus {
                name: "SELFTEST-OUT-1".to_string(),
                logical_width: 3072,
                logical_height: 1728,
                physical_width: 3840,
                physical_height: 2160,
                scale_120: 150,
                layer: WallpaperLayer::Background,
                active_path: None,
                media_kind: None,
                media_width: None,
                media_height: None,
                requested_fit_mode: WallpaperFitMode::Auto,
                effective_fit_mode: WallpaperFitMode::Contain,
                paused: false,
                muted: false,
                volume: 100,
                speed: 1.0,
                finite_playback: false,
                requested_hwdec: "vaapi".to_string(),
                active_hwdec: Some("vaapi".to_string()),
                crossfade_active: false,
                frame_callbacks_active: false,
            };

            while let Some(cmd) = cmd_rx.recv().await {
                let mut should_stop = false;
                let resp = match cmd.request {
                    IpcRequest::Ping => IpcResponse::Pong {
                        pid: std::process::id(),
                        version: env!("CARGO_PKG_VERSION").to_string(),
                    },
                    IpcRequest::Status => IpcResponse::Status(DaemonStatus {
                        pid: std::process::id(),
                        version: env!("CARGO_PKG_VERSION").to_string(),
                        socket_path: loop_path.display().to_string(),
                        headless: true,
                        default_hwdec: "vaapi".to_string(),
                        default_layer: output.layer,
                        crossfade_ms: DEFAULT_CROSSFADE_MS,
                        outputs: vec![output.clone()],
                    }),
                    IpcRequest::Load(load) => {
                        let kind = classify_media_path(Path::new(&load.path));
                        output.active_path = Some(load.path.clone());
                        output.media_kind = Some(kind);
                        if let Some(fit) = load.fit_mode {
                            output.requested_fit_mode = fit;
                        }
                        if let Some(finite) = load.finite_playback {
                            output.finite_playback = finite;
                        }
                        if let Some(paused) = load.paused {
                            output.paused = paused;
                        }
                        if let Some(muted) = load.muted {
                            output.muted = muted;
                        }
                        if let Some(vol) = load.volume {
                            output.volume = vol.min(100);
                        }
                        if let Some(speed) = load.speed
                            && speed.is_finite()
                        {
                            output.speed = speed.clamp(0.25, 4.0);
                        }
                        if let Some(layer) = load.layer {
                            output.layer = layer;
                        }
                        output.effective_fit_mode = resolve_effective_fit_mode(
                            output.requested_fit_mode,
                            Some((3840, 2160)),
                            Some((output.physical_width, output.physical_height)),
                        );
                        output.frame_callbacks_active = kind == MediaKind::Video && !output.paused;
                        let _ = loop_events.send(WallpaperEvent::MediaLoaded {
                            output: output.name.clone(),
                            path: load.path.clone(),
                            kind,
                            width: 3840,
                            height: 2160,
                        });
                        IpcResponse::Ok {
                            message: format!("loaded '{}' (headless)", load.path),
                        }
                    }
                    IpcRequest::SetPaused { paused, .. } => {
                        output.paused = paused;
                        output.frame_callbacks_active =
                            output.media_kind == Some(MediaKind::Video) && !paused;
                        let _ = loop_events.send(WallpaperEvent::PausedChanged {
                            output: output.name.clone(),
                            paused,
                        });
                        IpcResponse::Ok {
                            message: format!("paused={paused}"),
                        }
                    }
                    IpcRequest::SetAudio { muted, volume, .. } => {
                        if let Some(m) = muted {
                            output.muted = m;
                        }
                        if let Some(v) = volume {
                            output.volume = v.min(100);
                        }
                        IpcResponse::Ok {
                            message: "audio updated".to_string(),
                        }
                    }
                    IpcRequest::SetSpeed { speed, .. } => {
                        output.speed = if speed.is_finite() {
                            speed.clamp(0.25, 4.0)
                        } else {
                            1.0
                        };
                        IpcResponse::Ok {
                            message: format!("speed={:.2}", output.speed),
                        }
                    }
                    IpcRequest::SetFitMode(req) => {
                        output.requested_fit_mode = req.fit_mode;
                        if let Some(finite) = req.finite_playback {
                            output.finite_playback = finite;
                        }
                        output.effective_fit_mode = resolve_effective_fit_mode(
                            req.fit_mode,
                            Some((3840, 2160)),
                            Some((output.physical_width, output.physical_height)),
                        );
                        IpcResponse::Ok {
                            message: format!("fit_mode={}", req.fit_mode.as_str()),
                        }
                    }
                    IpcRequest::SetLayer { layer, .. } => {
                        output.layer = layer;
                        IpcResponse::Ok {
                            message: format!("layer={}", layer.as_str()),
                        }
                    }
                    IpcRequest::Shutdown => {
                        should_stop = true;
                        let _ = loop_events.send(WallpaperEvent::ShuttingDown);
                        let _ = loop_shutdown_tx.send(true);
                        IpcResponse::Ok {
                            message: "shutting down".to_string(),
                        }
                    }
                    IpcRequest::Subscribe => IpcResponse::Subscribed,
                };
                let _ = cmd.reply_tx.send(resp);
                if should_stop {
                    break;
                }
            }
        });

        Ok(Self {
            socket_path,
            event_tx,
            shutdown_tx,
            server_task,
            loop_task,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Broadcast a `VideoEof { output, path }` event (mirroring `MPV_EVENT_END_FILE` with
    /// `MPV_END_FILE_REASON_EOF`) to all active `Subscribe` connections.
    pub fn emit_video_eof(&self, output: impl Into<String>, path: impl Into<String>) {
        let _ = self.event_tx.send(WallpaperEvent::VideoEof {
            output: output.into(),
            path: path.into(),
        });
    }

    /// Cleanly stop the headless IPC server and remove its temporary socket file.
    pub async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.server_task).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), self.loop_task).await;
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::WallpaperdClient;

    #[tokio::test]
    async fn headless_ipc_roundtrip_and_video_eof_subscriber_delivery() {
        let sock = std::env::temp_dir().join(format!(
            "niridesk-wallpaperd-test-{}-{}.sock",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let harness = HeadlessDaemonHarness::start(sock.clone()).await.unwrap();
        let client = WallpaperdClient::new(&sock);

        let (pid, ver) = client.ping().await.unwrap();
        assert_eq!(pid, std::process::id());
        assert!(!ver.is_empty());

        let mut sub = client.subscribe().await.unwrap();

        let mut load = LoadRequest::new("/wallpapers/miku-4k.mp4");
        load.fit_mode = Some(WallpaperFitMode::Auto);
        load.finite_playback = Some(true);
        client.load(load).await.unwrap();

        let loaded_ev = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            loaded_ev,
            WallpaperEvent::MediaLoaded {
                kind: MediaKind::Video,
                ..
            }
        ));

        // Verify pause stops frame callbacks cleanly
        client.set_paused(true, None).await.unwrap();
        let paused_ev = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            paused_ev,
            WallpaperEvent::PausedChanged {
                output: "SELFTEST-OUT-1".to_string(),
                paused: true
            }
        );

        let st = client.status().await.unwrap();
        assert_eq!(st.outputs.len(), 1);
        assert!(st.outputs[0].paused);
        assert!(!st.outputs[0].frame_callbacks_active);
        assert_eq!(st.outputs[0].effective_fit_mode, WallpaperFitMode::Cover);

        // Verify audio, speed, fit mode, and layer live updates
        client.set_audio(Some(true), Some(42), None).await.unwrap();
        client.set_speed(1.5, None).await.unwrap();
        client
            .set_fit_mode(SetFitModeRequest {
                fit_mode: WallpaperFitMode::Contain,
                align_x: None,
                align_y: None,
                zoom: None,
                bg_color: None,
                blur_backdrop: None,
                finite_playback: Some(true),
                output: None,
            })
            .await
            .unwrap();
        client.set_layer(WallpaperLayer::Bottom, None).await.unwrap();

        let st2 = client.status().await.unwrap();
        assert!(st2.outputs[0].muted);
        assert_eq!(st2.outputs[0].volume, 42);
        assert!((st2.outputs[0].speed - 1.5).abs() < 1e-6);
        assert_eq!(st2.outputs[0].effective_fit_mode, WallpaperFitMode::Contain);
        assert_eq!(st2.outputs[0].layer, WallpaperLayer::Bottom);

        // Verify exact `VideoEof { output, path }` delivery over Unix socket
        harness.emit_video_eof("SELFTEST-OUT-1", "/wallpapers/miku-4k.mp4");
        let eof_ev = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            eof_ev,
            WallpaperEvent::VideoEof {
                output: "SELFTEST-OUT-1".to_string(),
                path: "/wallpapers/miku-4k.mp4".to_string(),
            }
        );

        client.shutdown().await.unwrap();
        harness.stop().await;
    }
}
