//! Async playback controls, display-fit property setters, and OpenGL FBO frame rendering for
//! [`MpvPlayer`].
//!
//! - **What this file owns**: `load_file`, `stop`, `set_paused`, `set_audio`, `set_speed`,
//!   `set_finite_playback`, `set_hwdec`, `apply_display_options`, `render_to_fbo`, and `report_swap`.
//! - **Does NOT own**: Handle creation/teardown (`lifecycle.rs`) or event polling (`events.rs`).
//! - **Safety & stability**: Caps `pending_load_paths` at [`MAX_PENDING_LOAD_PATHS`], clears entry
//!   tracking on `stop()`, and sanitizes non-finite doubles (`NaN`/`±Inf` -> `0.0`) before passing
//!   them to `mpv_set_property_async`.

use std::ffi::{CString, c_char, c_double, c_int, c_void};
use std::ptr;

use crate::ffi::mpv;
use crate::fit::{
    FitDisplayOptions, WallpaperFitMode, build_hwdec_fallback_chain, mpv_scale_properties,
    resolve_effective_fit_mode,
};

use super::lifecycle::MpvPlayer;
use super::types::{MAX_PENDING_LOAD_PATHS, MpvError};

impl MpvPlayer {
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
        while self.pending_load_paths.len() >= MAX_PENDING_LOAD_PATHS {
            self.pending_load_paths.pop_front();
        }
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
        self.entry_paths.clear();
        self.active_entry_id = None;
        self.video_width = None;
        self.video_height = None;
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
        let chain = build_hwdec_fallback_chain(requested);
        let norm = chain.first().copied().unwrap_or("vaapi");
        self.requested_hwdec = norm.to_string();
        self.set_property_str_async("hwdec", &chain.join(","))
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
        let raw_zoom = opts.clamped_zoom().log2();
        let video_zoom = if raw_zoom.is_finite() { raw_zoom } else { 0.0 };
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
        let mut v: c_double = if value.is_finite() { value } else { 0.0 };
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
}
