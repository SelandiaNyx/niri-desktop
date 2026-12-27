//! `libmpv` instance creation, locale guard, `mpv_render_context` lifecycle, getters, and Drop.
//!
//! - **What this file owns**: [`MpvPlayer`], [`init_mpv_numeric_locale`],
//!   [`verify_headless_mpv_lifecycle`], and `Drop`.
//! - **Does NOT own**: Async playback/render methods (`controls_render.rs`) or event polling
//!   (`events.rs`).
//! - **Safety invariants**: Disconnects wakeup and render-update callbacks before freeing handles
//!   so pinned `Box<MpvCallbackState>` is never accessed after `Drop`.

use std::collections::{HashMap, VecDeque};
use std::ffi::{CString, c_void};
use std::os::fd::RawFd;
use std::ptr;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ffi::mpv;
use crate::fit::{FitDisplayOptions, build_hwdec_fallback_chain};

use super::types::{
    MpvCallbackState, MpvError, MpvInitConfig, USERDATA_HWDEC_CURRENT, USERDATA_VIDEO_HEIGHT,
    USERDATA_VIDEO_WIDTH, mpv_get_proc_address, on_mpv_render_update, on_mpv_wakeup,
};

/// Owned `libmpv` player handle + optional OpenGL/EGL `mpv_render_context`.
pub struct MpvPlayer {
    pub(super) handle: *mut mpv::mpv_handle,
    pub(super) render_ctx: *mut mpv::mpv_render_context,
    pub(super) callbacks: Box<MpvCallbackState>,
    pub(super) current_path: Option<String>,
    pub(super) pending_load_paths: VecDeque<String>,
    pub(super) entry_paths: HashMap<i64, String>,
    pub(super) active_entry_id: Option<i64>,
    pub(super) requested_hwdec: String,
    pub(super) active_hwdec: Option<String>,
    pub(super) video_width: Option<u32>,
    pub(super) video_height: Option<u32>,
    pub(super) paused: bool,
    pub(super) finite_playback: bool,
    pub(super) has_rendered_frame_for_current: bool,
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
            requested_hwdec: build_hwdec_fallback_chain(&config.hwdec)
                .first()
                .copied()
                .unwrap_or("vaapi")
                .to_string(),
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
