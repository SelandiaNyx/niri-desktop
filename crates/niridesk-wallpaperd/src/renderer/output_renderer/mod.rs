//! Per-output `OutputSurfaceRenderer` lifecycle facade: `wl_egl_window` + `EGLSurface` creation,
//! ping-pong offscreen FBO snapshot/rollback, resize, and deterministic teardown.
//!
//! Submodules:
//! - `validation`: GL-free RGBA/sample/viewport bounds and finite-float sanitization helpers.
//! - `passes`: static image upload, fit pass, `libmpv` video pass, color sampling, and present.
//!
//! Boundaries:
//! - Zero GTK/GDK/Adw dependencies; operates strictly via `libwayland-egl`, `EGL 1.5`, and `GLES 3.2`.
//! - Callers must invoke `destroy(&mut self, egl)` before dropping while `EglState` is still alive.

use std::ffi::c_void;
use std::ptr;

use super::egl_state::EglState;
use super::gl_programs::{RenderError, egl_err};
use super::render_target::{RenderTarget, StaticTexture};
use crate::ffi::egl::{self, EGLSurface};
use crate::ffi::gles;

mod passes;
mod reservation;
mod validation;

#[cfg(test)]
mod tests;

pub(crate) use validation::{checked_sample_rgba_len, is_valid_rgba_image};
use validation::clamp_viewport_size;

/// Per-output Wayland EGL surface + ping-pong FBO crossfade compositor.
pub struct OutputSurfaceRenderer {
    wl_egl_window: *mut egl::wl_egl_window,
    egl_surface: EGLSurface,
    width: i32,
    height: i32,
    prev_target: Option<RenderTarget>,
    curr_target: Option<RenderTarget>,
    has_prev_frame: bool,
    has_curr_frame: bool,
    static_texture: Option<StaticTexture>,
    held_texture: Option<StaticTexture>,
}

impl OutputSurfaceRenderer {
    /// Create a `wl_egl_window` and `EGLSurface` for `wl_surface_ptr` at physical pixel size `(width, height)`.
    ///
    /// # Safety
    /// `wl_surface_ptr` must be a valid `*mut wl_surface` alive for the lifetime of this renderer.
    pub unsafe fn new(
        egl: &mut EglState,
        wl_surface_ptr: *mut c_void,
        width: i32,
        height: i32,
    ) -> Result<Self, RenderError> {
        let (w, h) = clamp_viewport_size(width, height);
        // SAFETY: `wl_surface_ptr` is valid per caller contract.
        let wl_egl_window = unsafe { egl::wl_egl_window_create(wl_surface_ptr, w, h) };
        if wl_egl_window.is_null() {
            return Err(RenderError::WaylandEglWindow { width: w, height: h });
        }

        // SAFETY: Create EGL window surface backed by `wl_egl_window`.
        let mut egl_surface = unsafe {
            egl::eglCreatePlatformWindowSurface(
                egl.display,
                egl.config,
                wl_egl_window.cast::<c_void>(),
                ptr::null(),
            )
        };
        if egl_surface == egl::EGL_NO_SURFACE {
            // SAFETY: Fallback to legacy `eglCreateWindowSurface` using the same valid `egl.display`,
            // `egl.config`, and `wl_egl_window`.
            egl_surface = unsafe {
                egl::eglCreateWindowSurface(
                    egl.display,
                    egl.config,
                    wl_egl_window.cast::<c_void>(),
                    ptr::null(),
                )
            };
        }
        if egl_surface == egl::EGL_NO_SURFACE {
            // SAFETY: `wl_egl_window` was created above and no EGLSurface references it.
            unsafe { egl::wl_egl_window_destroy(wl_egl_window) };
            return Err(egl_err("eglCreatePlatformWindowSurface"));
        }

        // SAFETY: `egl_surface` was just created on `egl.display`.
        if let Err(err) = unsafe { egl.make_current(egl_surface) } {
            // SAFETY: Roll back partial EGLSurface and `wl_egl_window` before returning.
            unsafe {
                let _ = egl::eglDestroySurface(egl.display, egl_surface);
                egl::wl_egl_window_destroy(wl_egl_window);
            }
            return Err(err);
        }

        // SAFETY: EGL context is now current. Allocate only `curr_target` initially; `prev_target`
        // is allocated lazily only during an active crossfade and released immediately afterwards
        // (saving a full 4K 32 MiB offscreen FBO in steady state).
        let curr_target = match unsafe { RenderTarget::create(w, h) } {
            Ok(target) => Some(target),
            Err(err) => {
                egl.release_current();
                // SAFETY: Context was released above; destroy partially initialized handles.
                unsafe {
                    let _ = egl::eglDestroySurface(egl.display, egl_surface);
                    egl::wl_egl_window_destroy(wl_egl_window);
                }
                return Err(err);
            }
        };

        Ok(Self {
            wl_egl_window,
            egl_surface,
            width: w,
            height: h,
            prev_target: None,
            curr_target,
            has_prev_frame: false,
            has_curr_frame: false,
            static_texture: None,
            held_texture: None,
        })
    }

    pub fn egl_surface(&self) -> EGLSurface {
        self.egl_surface
    }

    pub fn physical_size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    pub fn has_curr_frame(&self) -> bool {
        self.has_curr_frame
    }

    /// A managed receipt must not count the fallback clear path or a no-op
    /// swap as a presented frame. Check the actual program and texture inputs.
    pub(crate) fn can_present_frame(&self, egl: &EglState) -> bool {
        self.egl_surface != egl::EGL_NO_SURFACE
            && self.has_curr_frame
            && self
                .curr_target
                .as_ref()
                .is_some_and(|target| target.tex != 0)
            && egl
                .programs
                .as_ref()
                .is_some_and(|programs| programs.crossfade_prog != 0)
            && (!self.has_prev_frame
                || self
                    .prev_target
                    .as_ref()
                    .is_some_and(|target| target.tex != 0))
    }

    pub fn has_prev_frame(&self) -> bool {
        self.has_prev_frame
    }

    pub fn has_prev_target(&self) -> bool {
        self.prev_target.is_some()
    }

    /// Release the offscreen `prev_target` FBO once crossfade completes so steady-state static
    /// or video playback does not retain an unused full-resolution GPU framebuffer.
    pub fn release_previous_target(&mut self, egl: &mut EglState) {
        self.has_prev_frame = false;
        if self.prev_target.is_none() || self.egl_surface == egl::EGL_NO_SURFACE {
            return;
        }
        // SAFETY: `self.egl_surface` is a valid live `EGLSurface` owned by `self`.
        if unsafe { egl.make_current(self.egl_surface) }.is_err() {
            // Keep `self.prev_target` stored so a later call with a valid context destroys it cleanly.
            return;
        }
        if let Some(mut prev) = self.prev_target.take() {
            // SAFETY: Context is current; destroying owned offscreen FBO + texture.
            unsafe { prev.destroy() };
        }
    }

    /// Resize the Wayland EGL window and offscreen FBO targets when logical size or fractional scale changes.
    pub fn resize(&mut self, egl: &mut EglState, width: i32, height: i32) -> Result<(), RenderError> {
        if self.wl_egl_window.is_null() || self.egl_surface == egl::EGL_NO_SURFACE {
            return Ok(());
        }
        let (w, h) = clamp_viewport_size(width, height);
        if self.width == w && self.height == h {
            return Ok(());
        }
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        // SAFETY: EGL context is current.
        unsafe {
            if let Some(ref mut curr) = self.curr_target {
                curr.ensure_size(w, h)?;
            }
            if !self.has_prev_frame
                && let Some(ref mut prev) = self.prev_target
            {
                prev.ensure_size(w, h)?;
            }
        }
        self.resize_window_only(w, h);
        Ok(())
    }

    /// An ownerless video has only its last committed framebuffer left.
    /// Reallocating that texture on a configure would erase the picture.
    /// Present samples it at normalized coordinates. The next reservation
    /// allocates a correctly sized output target before touching the old one.
    pub(crate) fn resize_window_only(&mut self, width: i32, height: i32) {
        if self.wl_egl_window.is_null() || self.egl_surface == egl::EGL_NO_SURFACE {
            return;
        }
        let (w, h) = clamp_viewport_size(width, height);
        if self.width == w && self.height == h {
            return;
        }
        // SAFETY: `self.wl_egl_window` is valid and owned (non-null checked above).
        unsafe {
            egl::wl_egl_window_resize(self.wl_egl_window, w, h, 0, 0);
        }
        self.width = w;
        self.height = h;
    }

    /// Promote the currently displayed frame (`curr_target`) into `prev_target` via zero-copy
    /// ping-pong FBO swap before loading incoming media, guaranteeing zero black flash.
    pub fn snapshot_current_to_previous(&mut self, egl: &mut EglState) -> Result<bool, RenderError> {
        if !self.has_curr_frame || self.egl_surface == egl::EGL_NO_SURFACE {
            return Ok(false);
        }
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };

        let recycled_curr = match self.prev_target.take() {
            Some(mut prev) => {
                // SAFETY: EGL context is current.
                unsafe { prev.ensure_size(self.width, self.height)? };
                prev
            }
            None => {
                // SAFETY: EGL context is current.
                unsafe { RenderTarget::create(self.width, self.height)? }
            }
        };
        let old_curr = self.curr_target.replace(recycled_curr);
        self.prev_target = old_curr;
        self.has_prev_frame = self.prev_target.is_some();
        self.has_curr_frame = false;
        Ok(self.has_prev_frame)
    }

    /// A prepared video may already have drawn a frame when a different
    /// target fails. The previous framebuffer is held until the entire
    /// generation commits. Restore it even if the candidate drew correctly.
    pub(crate) fn discard_prepared_frame(&mut self) {
        if self.has_prev_frame && self.prev_target.is_some() {
            self.has_curr_frame = false;
            self.rollback_snapshot_on_error();
        }
    }

    /// Restore `prev_target` back to `curr_target` if an incoming media transition fails.
    pub fn rollback_snapshot_on_error(&mut self) {
        if self.has_prev_frame && !self.has_curr_frame {
            let has_prev = self.prev_target.is_some();
            if has_prev {
                std::mem::swap(&mut self.prev_target, &mut self.curr_target);
            }
            self.has_curr_frame = has_prev;
            self.has_prev_frame = false;
        }
    }

    /// Release all GL, EGLSurface, and `wl_egl_window` resources cleanly in exact teardown order.
    pub fn destroy(&mut self, egl: &mut EglState) {
        self.finish_texture(egl, true);
        if self.egl_surface != egl::EGL_NO_SURFACE {
            // SAFETY: `self.egl_surface` is valid until `eglDestroySurface` below.
            if unsafe { egl.make_current(self.egl_surface) }.is_ok() {
                // SAFETY: Context is current; deleting owned FBOs and textures.
                unsafe {
                    if let Some(ref mut prev) = self.prev_target {
                        prev.destroy();
                    }
                    if let Some(ref mut curr) = self.curr_target {
                        curr.destroy();
                    }
                    if let Some(st) = self.static_texture.take()
                        && st.tex != 0
                    {
                        gles::glDeleteTextures(1, &st.tex);
                    }
                }
            }
            self.prev_target = None;
            self.curr_target = None;
            self.static_texture = None;
            self.has_prev_frame = false;
            self.has_curr_frame = false;
            egl.release_current();
            // SAFETY: Destroying owned EGLSurface after releasing current.
            unsafe {
                let _ = egl::eglDestroySurface(egl.display, self.egl_surface);
            }
            self.egl_surface = egl::EGL_NO_SURFACE;
        }

        if !self.wl_egl_window.is_null() {
            // SAFETY: Destroying owned `wl_egl_window` after `eglDestroySurface`.
            unsafe {
                egl::wl_egl_window_destroy(self.wl_egl_window);
            }
            self.wl_egl_window = ptr::null_mut();
        }
    }
}
