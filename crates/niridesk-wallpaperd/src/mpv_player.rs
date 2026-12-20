//! Direct `libmpv` playback & OpenGL render-context wrapper with VA-API -> auto -> software
//! fallback and native `MPV_EVENT_END_FILE` (`MPV_END_FILE_REASON_EOF`) signaling.

use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};
use std::os::fd::RawFd;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

use thiserror::Error;

use crate::ffi::mpv;
use crate::ffi::resolve_gl_proc_address;
use crate::fit::{
    FitDisplayOptions, WallpaperFitMode, build_hwdec_fallback_chain, mpv_scale_properties,
    resolve_effective_fit_mode,
};

const USERDATA_HWDEC_CURRENT: u64 = 1;
const USERDATA_VIDEO_WIDTH: u64 = 2;
const USERDATA_VIDEO_HEIGHT: u64 = 3;

#[derive(Debug, Error)]
pub enum MpvError {
    #[error("mpv_create() returned NULL")]
    CreateFailed,

    #[error("mpv error in {op}: {message} (code {code})")]
    Api {
        op: &'static str,
        code: c_int,
        message: String,
    },

    #[error("string parameter contains interior NUL byte")]
    InvalidString,
}

impl MpvError {
    fn from_code(op: &'static str, code: c_int) -> Self {
        Self::Api {
            op,
            code,
            message: mpv::error_string(code),
        }
    }
}

/// High-level events translated from `mpv_wait_event(ctx, 0.0)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MpvEvent {
    FileLoaded { path: Option<String> },
    VideoReconfig { width: Option<u32>, height: Option<u32> },
    PlaybackRestart,
    /// Native `MPV_EVENT_END_FILE` with `MPV_END_FILE_REASON_EOF` (natural video completion).
    EndFileEof { path: Option<String> },
    /// Playback failed with a concrete libmpv error.
    EndFileError { path: Option<String>, error: String },
    /// Active hardware decoder changed (`hwdec-current`).
    HwdecChanged(Option<String>),
    Shutdown,
}

/// Heap-pinned atomic flags & wakeup pipe shared with libmpv callbacks.
struct MpvCallbackState {
    render_update_pending: AtomicBool,
    event_pending: AtomicBool,
    wakeup_fd: Option<RawFd>,
}

impl MpvCallbackState {
    fn poke_pipe(&self) {
        if let Some(fd) = self.wakeup_fd {
            let byte = [1_u8];
            // SAFETY: Non-blocking 1-byte write to the daemon wakeup pipe.
            unsafe {
                let _ = libc::write(fd, byte.as_ptr().cast::<c_void>(), 1);
            }
        }
    }
}

unsafe extern "C" fn on_mpv_wakeup(userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to the pinned `MpvCallbackState` alive for the handle's lifetime.
    let state = unsafe { &*(userdata.cast::<MpvCallbackState>()) };
    state.event_pending.store(true, Ordering::Release);
    state.poke_pipe();
}

unsafe extern "C" fn on_mpv_render_update(userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to the pinned `MpvCallbackState` alive for the render context's lifetime.
    let state = unsafe { &*(userdata.cast::<MpvCallbackState>()) };
    state.render_update_pending.store(true, Ordering::Release);
    state.poke_pipe();
}

unsafe extern "C" fn mpv_get_proc_address(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: `ctx` is our `libGLESv2` dlopen handle (may be NULL) and `name` is NUL-terminated.
    unsafe { resolve_gl_proc_address(ctx, name) }
}

/// Configuration for initializing an [`MpvPlayer`].
#[derive(Debug, Clone)]
pub struct MpvInitConfig {
    pub hwdec: String,
    pub headless_audio_null: bool,
    pub muted: bool,
    pub volume: u8,
    pub speed: f64,
    pub finite_playback: bool,
}

impl Default for MpvInitConfig {
    fn default() -> Self {
        Self {
            hwdec: "vaapi".to_string(),
            headless_audio_null: false,
            muted: false,
            volume: 100,
            speed: 1.0,
            finite_playback: false,
        }
    }
}

/// Owned `libmpv` player handle + optional OpenGL/EGL `mpv_render_context`.
pub struct MpvPlayer {
    handle: *mut mpv::mpv_handle,
    render_ctx: *mut mpv::mpv_render_context,
    callbacks: Box<MpvCallbackState>,
    current_path: Option<String>,
    pending_load_paths: VecDeque<String>,
    entry_paths: HashMap<i64, String>,
    active_entry_id: Option<i64>,
    requested_hwdec: String,
    active_hwdec: Option<String>,
    video_width: Option<u32>,
    video_height: Option<u32>,
    paused: bool,
    finite_playback: bool,
    has_rendered_frame_for_current: bool,
}

static NUMERIC_LOCALE_INIT: Once = Once::new();
static NUMERIC_LOCALE_SET: AtomicBool = AtomicBool::new(false);

/// Set `LC_NUMERIC` to `"C"` as mandated by `libmpv` (`mpv/client.h`).
///
/// # Safety invariant
/// MUST be invoked at process startup (top of `main()`) while the process is strictly
/// single-threaded — calling POSIX `setlocale(3)` after Tokio/worker threads are spawned is
/// undefined behavior in glibc.
pub fn init_mpv_numeric_locale() {
    NUMERIC_LOCALE_INIT.call_once(|| {
        // SAFETY: Called from `main()` before spawning any runtime or background threads.
        unsafe {
            let _ = libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
        }
        NUMERIC_LOCALE_SET.store(true, Ordering::Release);
    });
}

impl MpvPlayer {
    /// Create and initialize an isolated `libmpv` instance configured with `vo=libmpv`
    /// and graceful `hwdec` fallback (`vaapi` -> `auto` -> `no`).
    pub fn new(config: &MpvInitConfig, wakeup_fd: Option<RawFd>) -> Result<Self, MpvError> {
        if !NUMERIC_LOCALE_SET.load(Ordering::Acquire) {
            tracing::warn!(
                "MpvPlayer::new called before init_mpv_numeric_locale(); call it at top of main() before spawning threads to avoid unsafe setlocale()"
            );
        }

        // SAFETY: `mpv_create` takes no arguments and returns NULL on failure.
        let handle = unsafe { mpv::mpv_create() };
        if handle.is_null() {
            return Err(MpvError::CreateFailed);
        }

        let mut player = Self {
            handle,
            render_ctx: ptr::null_mut(),
            callbacks: Box::new(MpvCallbackState {
                render_update_pending: AtomicBool::new(false),
                event_pending: AtomicBool::new(false),
                wakeup_fd,
            }),
            current_path: None,
            pending_load_paths: VecDeque::new(),
            entry_paths: HashMap::new(),
            active_entry_id: None,
            requested_hwdec: if config.hwdec.trim().is_empty() {
                "vaapi".to_string()
            } else {
                config.hwdec.trim().to_string()
            },
            active_hwdec: None,
            video_width: None,
            video_height: None,
            paused: false,
            finite_playback: config.finite_playback,
            has_rendered_frame_for_current: false,
        };

        // Strictly isolate from user's ~/.config/mpv and configure render-API VO.
        player.set_option_str("config", "no")?;
        player.set_option_str("load-scripts", "no")?;
        player.set_option_str("terminal", "no")?;
        player.set_option_str("input-terminal", "no")?;
        player.set_option_str("osc", "no")?;
        player.set_option_str("osd-level", "0")?;
        player.set_option_str("sub-auto", "no")?;
        player.set_option_str("sid", "no")?;
        player.set_option_str("audio-display", "no")?;
        player.set_option_str("idle", "yes")?;
        player.set_option_str("vo", "libmpv")?;
        player.set_option_str("video-timing-offset", "0")?;
        player.set_option_str("hwdec-codecs", "all")?;
        player.set_option_str("background", "color")?;
        player.set_option_str("background-color", "#0b0f14")?;
        player.set_option_str("keep-open", "no")?;
        player.set_option_str(
            "loop-file",
            if config.finite_playback { "no" } else { "inf" },
        )?;

        if config.headless_audio_null {
            player.set_option_str("ao", "null")?;
        } else {
            let _ = player.set_option_str("ao", "pipewire,pulse,auto,null");
        }
        let _ = player.set_option_str("mute", if config.muted { "yes" } else { "no" });
        let _ = player.set_option_str("volume", &config.volume.min(100).to_string());
        let clamped_speed = if config.speed.is_finite() {
            config.speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let _ = player.set_option_str("speed", &format!("{clamped_speed:.2}"));

        // Configure `hwdec` with graceful fallback chain (`vaapi,auto,no`).
        player.apply_hwdec_option(&player.requested_hwdec.clone())?;

        // SAFETY: `self.handle` is a valid uninitialized mpv_handle.
        let rc = unsafe { mpv::mpv_initialize(player.handle) };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_initialize", rc));
        }

        // Observe hardware decoder status and decoded video dimensions.
        // SAFETY: `player.handle` is initialized; static C strings are valid.
        unsafe {
            let _ = mpv::mpv_observe_property(
                player.handle,
                USERDATA_HWDEC_CURRENT,
                c"hwdec-current".as_ptr(),
                mpv::MPV_FORMAT_STRING,
            );
            let _ = mpv::mpv_observe_property(
                player.handle,
                USERDATA_VIDEO_WIDTH,
                c"width".as_ptr(),
                mpv::MPV_FORMAT_INT64,
            );
            let _ = mpv::mpv_observe_property(
                player.handle,
                USERDATA_VIDEO_HEIGHT,
                c"height".as_ptr(),
                mpv::MPV_FORMAT_INT64,
            );
        }

        let cb_ptr = (&*player.callbacks as *const MpvCallbackState)
            .cast_mut()
            .cast::<c_void>();
        // SAFETY: `player.callbacks` is heap-pinned in `Box` and cleared before `mpv_terminate_destroy`.
        unsafe {
            mpv::mpv_set_wakeup_callback(player.handle, Some(on_mpv_wakeup), cb_ptr);
        }

        Ok(player)
    }

    fn set_option_str(&self, name: &str, value: &str) -> Result<(), MpvError> {
        let c_name = CString::new(name).map_err(|_| MpvError::InvalidString)?;
        let c_val = CString::new(value).map_err(|_| MpvError::InvalidString)?;
        // SAFETY: `self.handle` is valid and both C strings are NUL-terminated.
        let rc = unsafe { mpv::mpv_set_option_string(self.handle, c_name.as_ptr(), c_val.as_ptr()) };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_set_option_string", rc));
        }
        Ok(())
    }

    fn apply_hwdec_option(&mut self, requested: &str) -> Result<(), MpvError> {
        let chain = build_hwdec_fallback_chain(requested);
        let combined = chain.join(",");
        if self.set_option_str("hwdec", &combined).is_ok() {
            return Ok(());
        }
        // Step-by-step fallback if the comma-separated list is rejected.
        for candidate in chain {
            if self.set_option_str("hwdec", candidate).is_ok() {
                return Ok(());
            }
        }
        self.set_option_str("hwdec", "no")
    }

    /// Initialize the OpenGL/EGL `mpv_render_context` while the EGL context is current on this thread.
    ///
    /// Pass `wl_display_ptr` so Intel VA-API (`xe`) zero-copy DMA-BUF -> EGLImage interop is enabled.
    ///
    /// # Safety
    /// An OpenGL ES context must be current on the calling thread, and `wl_display_ptr` (if non-null)
    /// must remain valid until [`Self::free_render_context`] is called.
    pub unsafe fn init_opengl_render_context(
        &mut self,
        wl_display_ptr: *mut c_void,
        gles_dl_handle: *mut c_void,
    ) -> Result<(), MpvError> {
        if !self.render_ctx.is_null() {
            return Ok(());
        }

        let mut gl_init = mpv::mpv_opengl_init_params {
            get_proc_address: Some(mpv_get_proc_address),
            get_proc_address_ctx: gles_dl_handle,
        };

        let mut params = [
            mpv::mpv_render_param {
                r#type: mpv::MPV_RENDER_PARAM_API_TYPE,
                data: mpv::MPV_RENDER_API_TYPE_OPENGL.as_ptr().cast_mut().cast::<c_void>(),
            },
            mpv::mpv_render_param {
                r#type: mpv::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&mut gl_init as *mut mpv::mpv_opengl_init_params).cast::<c_void>(),
            },
            mpv::mpv_render_param {
                r#type: if wl_display_ptr.is_null() {
                    mpv::MPV_RENDER_PARAM_INVALID
                } else {
                    mpv::MPV_RENDER_PARAM_WL_DISPLAY
                },
                data: wl_display_ptr,
            },
            mpv::mpv_render_param {
                r#type: mpv::MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];

        let mut out_ctx: *mut mpv::mpv_render_context = ptr::null_mut();
        // SAFETY: Caller guarantees an EGL/GLES context is current and `wl_display_ptr` stays alive.
        let rc = unsafe {
            mpv::mpv_render_context_create(&mut out_ctx, self.handle, params.as_mut_ptr())
        };
        if rc < 0 || out_ctx.is_null() {
            return Err(MpvError::from_code("mpv_render_context_create", rc));
        }

        self.render_ctx = out_ctx;
        let cb_ptr = (&*self.callbacks as *const MpvCallbackState)
            .cast_mut()
            .cast::<c_void>();
        // SAFETY: `self.callbacks` is heap-pinned and cleared before `mpv_render_context_free`.
        unsafe {
            mpv::mpv_render_context_set_update_callback(
                self.render_ctx,
                Some(on_mpv_render_update),
                cb_ptr,
            );
        }
        Ok(())
    }

    /// Free the `mpv_render_context` while the EGL context is still current.
    ///
    /// # Safety
    /// Must be called with the same EGL/GLES context current that created the render context.
    pub unsafe fn free_render_context(&mut self) {
        if !self.render_ctx.is_null() {
            // SAFETY: Clearing callback and destroying our owned render context while GL is current.
            unsafe {
                mpv::mpv_render_context_set_update_callback(self.render_ctx, None, ptr::null_mut());
                mpv::mpv_render_context_free(self.render_ctx);
            }
            self.render_ctx = ptr::null_mut();
        }
    }

    pub fn has_render_context(&self) -> bool {
        !self.render_ctx.is_null()
    }

    pub fn current_path(&self) -> Option<&str> {
        self.current_path.as_deref()
    }

    pub fn requested_hwdec(&self) -> &str {
        &self.requested_hwdec
    }

    pub fn active_hwdec(&self) -> Option<&str> {
        self.active_hwdec.as_deref()
    }

    pub fn video_dims(&self) -> Option<(u32, u32)> {
        match (self.video_width, self.video_height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
            _ => None,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn has_rendered_frame_for_current(&self) -> bool {
        self.has_rendered_frame_for_current
    }

    pub fn take_render_update_pending(&self) -> bool {
        self.callbacks
            .render_update_pending
            .swap(false, Ordering::AcqRel)
    }

    pub fn has_pending_work(&self) -> bool {
        self.callbacks.render_update_pending.load(Ordering::Acquire)
            || self.callbacks.event_pending.load(Ordering::Acquire)
    }

    /// Load and start playing a video file asynchronously (safe on the GL render thread).
    pub fn load_file(&mut self, path: &str) -> Result<(), MpvError> {
        let c_cmd = CString::new("loadfile").map_err(|_| MpvError::InvalidString)?;
        let c_path = CString::new(path).map_err(|_| MpvError::InvalidString)?;
        let c_mode = CString::new("replace").map_err(|_| MpvError::InvalidString)?;
        let args = [c_cmd.as_ptr(), c_path.as_ptr(), c_mode.as_ptr(), ptr::null()];

        // SAFETY: `mpv_command_async` copies `args` immediately and is render-thread safe.
        let rc = unsafe { mpv::mpv_command_async(self.handle, 0, args.as_ptr()) };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_command_async(loadfile)", rc));
        }
        self.current_path = Some(path.to_string());
        self.pending_load_paths.push_back(path.to_string());
        self.video_width = None;
        self.video_height = None;
        self.has_rendered_frame_for_current = false;
        Ok(())
    }

    /// Stop playback cleanly without emitting `MPV_END_FILE_REASON_EOF`.
    pub fn stop(&mut self) -> Result<(), MpvError> {
        let c_cmd = CString::new("stop").map_err(|_| MpvError::InvalidString)?;
        let args = [c_cmd.as_ptr(), ptr::null()];
        // SAFETY: Render-thread safe async command.
        let rc = unsafe { mpv::mpv_command_async(self.handle, 0, args.as_ptr()) };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_command_async(stop)", rc));
        }
        self.current_path = None;
        self.pending_load_paths.clear();
        self.has_rendered_frame_for_current = false;
        Ok(())
    }

    /// Freeze or resume decoding natively inside libmpv (zero SIGSTOP hacks).
    pub fn set_paused(&mut self, paused: bool) -> Result<(), MpvError> {
        self.paused = paused;
        self.set_property_flag_async("pause", paused)
    }

    /// Update audio mute state and volume (`0..=100`).
    pub fn set_audio(&mut self, muted: bool, volume: u8) -> Result<(), MpvError> {
        self.set_property_flag_async("mute", muted)?;
        self.set_property_double_async("volume", f64::from(volume.min(100)))
    }

    /// Update playback speed (clamped to `0.25..=4.0`).
    pub fn set_speed(&mut self, speed: f64) -> Result<(), MpvError> {
        let clamped = if speed.is_finite() {
            speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
        self.set_property_double_async("speed", clamped)
    }

    /// Update finite playback (`loop-file=no` + `keep-open=no`) vs infinite looping (`loop-file=inf`).
    pub fn set_finite_playback(&mut self, finite: bool) -> Result<(), MpvError> {
        self.finite_playback = finite;
        self.set_property_str_async("loop-file", if finite { "no" } else { "inf" })?;
        self.set_property_str_async("keep-open", "no")
    }

    /// Update requested `hwdec` preference live with graceful fallback.
    pub fn set_hwdec(&mut self, requested: &str) -> Result<(), MpvError> {
        let norm = if requested.trim().is_empty() {
            "vaapi"
        } else {
            requested.trim()
        };
        self.requested_hwdec = norm.to_string();
        let chain = build_hwdec_fallback_chain(norm).join(",");
        self.set_property_str_async("hwdec", &chain)
    }

    /// Apply fit mode, alignment, zoom, and background color properties to libmpv.
    /// Returns the resolved effective [`WallpaperFitMode`].
    pub fn apply_display_options(
        &mut self,
        opts: &FitDisplayOptions,
        output_dims: Option<(u32, u32)>,
    ) -> Result<WallpaperFitMode, MpvError> {
        let effective = resolve_effective_fit_mode(opts.fit_mode, self.video_dims(), output_dims);
        let scale = mpv_scale_properties(effective);
        let align_x = opts.clamped_align_x();
        let align_y = opts.clamped_align_y();
        let video_zoom = opts.clamped_zoom().log2();
        let bg_hex = opts.sanitized_bg_hex();

        self.set_property_str_async("background", "color")?;
        self.set_property_str_async("background-color", &bg_hex)?;
        self.set_property_double_async("panscan", scale.panscan)?;
        self.set_property_flag_async("keepaspect", scale.keepaspect)?;
        self.set_property_str_async("video-unscaled", scale.video_unscaled)?;
        self.set_property_double_async("video-align-x", align_x)?;
        self.set_property_double_async("video-align-y", align_y)?;
        self.set_property_double_async("video-zoom", video_zoom)?;
        Ok(effective)
    }

    fn set_property_flag_async(&self, name: &str, value: bool) -> Result<(), MpvError> {
        let c_name = CString::new(name).map_err(|_| MpvError::InvalidString)?;
        let mut flag: c_int = if value { 1 } else { 0 };
        // SAFETY: `mpv_set_property_async` copies `flag` before returning and is render-thread safe.
        let rc = unsafe {
            mpv::mpv_set_property_async(
                self.handle,
                0,
                c_name.as_ptr(),
                mpv::MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast::<c_void>(),
            )
        };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_set_property_async(flag)", rc));
        }
        Ok(())
    }

    fn set_property_double_async(&self, name: &str, value: f64) -> Result<(), MpvError> {
        let c_name = CString::new(name).map_err(|_| MpvError::InvalidString)?;
        let mut v: c_double = value;
        // SAFETY: `mpv_set_property_async` copies `v` before returning and is render-thread safe.
        let rc = unsafe {
            mpv::mpv_set_property_async(
                self.handle,
                0,
                c_name.as_ptr(),
                mpv::MPV_FORMAT_DOUBLE,
                (&mut v as *mut c_double).cast::<c_void>(),
            )
        };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_set_property_async(double)", rc));
        }
        Ok(())
    }

    fn set_property_str_async(&self, name: &str, value: &str) -> Result<(), MpvError> {
        let c_name = CString::new(name).map_err(|_| MpvError::InvalidString)?;
        let c_val = CString::new(value).map_err(|_| MpvError::InvalidString)?;
        let mut ptr_val: *const c_char = c_val.as_ptr();
        // SAFETY: `mpv_set_property_async` copies the string immediately and is render-thread safe.
        let rc = unsafe {
            mpv::mpv_set_property_async(
                self.handle,
                0,
                c_name.as_ptr(),
                mpv::MPV_FORMAT_STRING,
                (&mut ptr_val as *mut *const c_char).cast::<c_void>(),
            )
        };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_set_property_async(string)", rc));
        }
        Ok(())
    }

    /// Check `mpv_render_context_update` and render a new video frame into `fbo` when available
    /// (or whenever `force_redraw` is true).
    ///
    /// Returns `Ok(true)` if a frame was rendered into `fbo`.
    ///
    /// # Safety
    /// The EGL/GLES context that created this render context must be current on the calling thread,
    /// and `fbo` must be a complete GL framebuffer object of size `width x height`.
    pub unsafe fn render_to_fbo(
        &mut self,
        fbo: c_int,
        width: i32,
        height: i32,
        force_redraw: bool,
    ) -> Result<bool, MpvError> {
        if self.render_ctx.is_null() || width <= 0 || height <= 0 {
            return Ok(false);
        }

        // SAFETY: Render context is valid and GL context is current per caller contract.
        let update_flags = unsafe { mpv::mpv_render_context_update(self.render_ctx) };
        let has_new_frame = (update_flags & mpv::MPV_RENDER_UPDATE_FRAME) != 0;
        if !has_new_frame && !force_redraw {
            return Ok(false);
        }

        let mut fbo_param = mpv::mpv_opengl_fbo {
            fbo,
            w: width,
            h: height,
            internal_format: crate::ffi::gles::GL_RGBA8 as c_int,
        };
        let mut flip_y: c_int = 1;
        let mut block_target_time: c_int = 0;

        let mut params = [
            mpv::mpv_render_param {
                r#type: mpv::MPV_RENDER_PARAM_OPENGL_FBO,
                data: (&mut fbo_param as *mut mpv::mpv_opengl_fbo).cast::<c_void>(),
            },
            mpv::mpv_render_param {
                r#type: mpv::MPV_RENDER_PARAM_FLIP_Y,
                data: (&mut flip_y as *mut c_int).cast::<c_void>(),
            },
            mpv::mpv_render_param {
                r#type: mpv::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&mut block_target_time as *mut c_int).cast::<c_void>(),
            },
            mpv::mpv_render_param {
                r#type: mpv::MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];

        // SAFETY: GL context is current and all param pointers live for the duration of the call.
        let rc = unsafe { mpv::mpv_render_context_render(self.render_ctx, params.as_mut_ptr()) };
        if rc < 0 {
            return Err(MpvError::from_code("mpv_render_context_render", rc));
        }

        if has_new_frame && self.video_dims().is_some() {
            self.has_rendered_frame_for_current = true;
        }
        Ok(true)
    }

    /// Notify libmpv after `eglSwapBuffers` for smoother pacing.
    ///
    /// # Safety
    /// The EGL/GLES context that created this render context must be current.
    pub unsafe fn report_swap(&self) {
        if !self.render_ctx.is_null() {
            // SAFETY: Valid render context with GL current.
            unsafe { mpv::mpv_render_context_report_swap(self.render_ctx) };
        }
    }

    /// Drain all queued `libmpv` events non-blockingly (`timeout = 0.0`, render-thread safe).
    pub fn poll_events(&mut self) -> Vec<MpvEvent> {
        self.callbacks.event_pending.store(false, Ordering::Release);
        let mut out = Vec::new();

        loop {
            // SAFETY: `mpv_wait_event(handle, 0.0)` is non-blocking and render-thread safe.
            let ev_ptr = unsafe { mpv::mpv_wait_event(self.handle, 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            // SAFETY: `mpv_wait_event` returns a valid pointer until the next call.
            let ev = unsafe { *ev_ptr };
            match ev.event_id {
                mpv::MPV_EVENT_NONE => break,
                mpv::MPV_EVENT_SHUTDOWN => {
                    out.push(MpvEvent::Shutdown);
                    break;
                }
                mpv::MPV_EVENT_START_FILE => {
                    if !ev.data.is_null() {
                        // SAFETY: For `MPV_EVENT_START_FILE`, `data` points to `mpv_event_start_file`.
                        let start = unsafe { *(ev.data.cast::<mpv::mpv_event_start_file>()) };
                        let entry_id = start.playlist_entry_id;
                        self.active_entry_id = Some(entry_id);
                        if let Some(p) = self.pending_load_paths.pop_front().or_else(|| self.current_path.clone()) {
                            self.entry_paths.insert(entry_id, p);
                        }
                    }
                }
                mpv::MPV_EVENT_FILE_LOADED => {
                    out.push(MpvEvent::FileLoaded {
                        path: self.current_path.clone(),
                    });
                }
                mpv::MPV_EVENT_VIDEO_RECONFIG => {
                    out.push(MpvEvent::VideoReconfig {
                        width: self.video_width,
                        height: self.video_height,
                    });
                }
                mpv::MPV_EVENT_PLAYBACK_RESTART => {
                    out.push(MpvEvent::PlaybackRestart);
                }
                mpv::MPV_EVENT_END_FILE => {
                    if !ev.data.is_null() {
                        // SAFETY: For `MPV_EVENT_END_FILE`, `data` points to `mpv_event_end_file`.
                        let end = unsafe { *(ev.data.cast::<mpv::mpv_event_end_file>()) };
                        let ended_path = self
                            .entry_paths
                            .remove(&end.playlist_entry_id)
                            .or_else(|| self.current_path.clone());
                        let is_stale_replaced = !self.pending_load_paths.is_empty()
                            || self
                                .active_entry_id
                                .is_some_and(|active| active != end.playlist_entry_id);
                        match end.reason {
                            mpv::MPV_END_FILE_REASON_EOF if !is_stale_replaced => {
                                out.push(MpvEvent::EndFileEof { path: ended_path });
                            }
                            mpv::MPV_END_FILE_REASON_ERROR if !is_stale_replaced => {
                                out.push(MpvEvent::EndFileError {
                                    path: ended_path,
                                    error: mpv::error_string(end.error),
                                });
                            }
                            _ => {
                                // STOP / QUIT / REDIRECT or superseded entry: NOT a natural EOF.
                            }
                        }
                    }
                }
                mpv::MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                    // SAFETY: For `MPV_EVENT_PROPERTY_CHANGE`, `data` points to `mpv_event_property`.
                    let prop = unsafe { *(ev.data.cast::<mpv::mpv_event_property>()) };
                    match ev.reply_userdata {
                        USERDATA_HWDEC_CURRENT => {
                            let next = if prop.format == mpv::MPV_FORMAT_STRING
                                && !prop.data.is_null()
                            {
                                // SAFETY: `MPV_FORMAT_STRING` property data is `*const *const c_char`.
                                let c_str_ptr = unsafe { *(prop.data.cast::<*const c_char>()) };
                                if c_str_ptr.is_null() {
                                    None
                                } else {
                                    // SAFETY: Valid NUL-terminated string from mpv.
                                    let s = unsafe { CStr::from_ptr(c_str_ptr) }
                                        .to_string_lossy()
                                        .into_owned();
                                    if s.is_empty() || s == "no" { None } else { Some(s) }
                                }
                            } else {
                                None
                            };
                            self.active_hwdec = next.clone();
                            out.push(MpvEvent::HwdecChanged(next));
                        }
                        USERDATA_VIDEO_WIDTH
                            if prop.format == mpv::MPV_FORMAT_INT64 && !prop.data.is_null() =>
                        {
                            // SAFETY: `MPV_FORMAT_INT64` property data is `*const i64`.
                            let val = unsafe { *(prop.data.cast::<i64>()) };
                            self.video_width = u32::try_from(val).ok().filter(|&v| v > 0);
                            out.push(MpvEvent::VideoReconfig {
                                width: self.video_width,
                                height: self.video_height,
                            });
                        }
                        USERDATA_VIDEO_HEIGHT
                            if prop.format == mpv::MPV_FORMAT_INT64 && !prop.data.is_null() =>
                        {
                            // SAFETY: `MPV_FORMAT_INT64` property data is `*const i64`.
                            let val = unsafe { *(prop.data.cast::<i64>()) };
                            self.video_height = u32::try_from(val).ok().filter(|&v| v > 0);
                            out.push(MpvEvent::VideoReconfig {
                                width: self.video_width,
                                height: self.video_height,
                            });
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        out
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        if !self.render_ctx.is_null() {
            // Best-effort cleanup if caller forgot `free_render_context` (GL context should ideally be current).
            // SAFETY: Disconnecting callback and freeing render context before destroying mpv core.
            unsafe {
                mpv::mpv_render_context_set_update_callback(self.render_ctx, None, ptr::null_mut());
                mpv::mpv_render_context_free(self.render_ctx);
            }
            self.render_ctx = ptr::null_mut();
        }
        if !self.handle.is_null() {
            // SAFETY: Disconnect wakeup callback before destroying mpv core so `self.callbacks`
            // is never accessed after Drop.
            unsafe {
                mpv::mpv_set_wakeup_callback(self.handle, None, ptr::null_mut());
                mpv::mpv_terminate_destroy(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

/// Headless smoke verification of `libmpv` initialization, `vo=libmpv`, `hwdec` fallback chain,
/// async property control, non-blocking event polling, and clean teardown.
pub fn verify_headless_mpv_lifecycle() -> Result<(), MpvError> {
    let cfg = MpvInitConfig {
        hwdec: "vaapi".to_string(),
        headless_audio_null: true,
        muted: true,
        volume: 0,
        speed: 1.0,
        finite_playback: true,
    };
    let mut player = MpvPlayer::new(&cfg, None)?;
    player.set_paused(true)?;
    player.set_audio(true, 50)?;
    player.set_speed(1.25)?;
    let _ = player.apply_display_options(&FitDisplayOptions::default(), Some((3840, 2160)))?;
    let _ = player.poll_events();
    drop(player);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_libmpv_lifecycle_initializes_and_destroys_cleanly() {
        verify_headless_mpv_lifecycle().expect("headless libmpv lifecycle should succeed");
    }
}
