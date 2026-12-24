//! Per-output `OutputSurfaceRenderer`: ping-pong snapshot crossfade, static image fit pass,
//! `libmpv` render pass, `64x36` color sampling, and `eglSwapBuffers` presentation.

use std::ffi::{c_int, c_void};
use std::ptr;

use super::egl_state::EglState;
use super::gl_programs::{RenderError, egl_err};
use super::render_target::{RenderTarget, StaticTexture};
use crate::ffi::egl::{self, EGLSurface};
use crate::ffi::gles::{self, GLint, GLsizei};
use crate::fit::{FitDisplayOptions, compute_draw_rect};
use crate::image_decode::DecodedImage;
use crate::mpv_player::MpvPlayer;

/// Maximum dimension supported for a static wallpaper RGBA8 GPU upload.
const MAX_UPLOAD_DIMENSION: u32 = 16_384;
/// Maximum total pixel count supported for a static wallpaper RGBA8 GPU upload (~256 MiB RGBA8).
const MAX_UPLOAD_PIXELS: usize = 64 * 1024 * 1024;
/// Maximum edge length accepted by `sample_curr_target_rgba`.
const MAX_SAMPLE_DIMENSION: i32 = 1024;

/// Validate that `(width, height)` and `byte_len` describe a non-empty, bounded, tightly-packed
/// `RGBA8` buffer before calling `glTexImage2D`.
pub(crate) fn is_valid_rgba_image(width: u32, height: u32, byte_len: usize) -> bool {
    if width == 0
        || height == 0
        || width > MAX_UPLOAD_DIMENSION
        || height > MAX_UPLOAD_DIMENSION
    {
        return false;
    }
    let (Ok(w), Ok(h)) = (usize::try_from(width), usize::try_from(height)) else {
        return false;
    };
    w.checked_mul(h)
        .filter(|&px| px <= MAX_UPLOAD_PIXELS)
        .and_then(|px| px.checked_mul(4))
        == Some(byte_len)
}

/// Compute the bounded byte length (`dst_w * dst_h * 4`) for `glReadPixels` color sampling.
pub(crate) fn checked_sample_rgba_len(dst_w: i32, dst_h: i32) -> Option<usize> {
    if dst_w <= 0 || dst_h <= 0 || dst_w > MAX_SAMPLE_DIMENSION || dst_h > MAX_SAMPLE_DIMENSION {
        return None;
    }
    let (Ok(w), Ok(h)) = (usize::try_from(dst_w), usize::try_from(dst_h)) else {
        return None;
    };
    w.checked_mul(h)?.checked_mul(4)
}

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
        let w = width.max(1);
        let h = height.max(1);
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
        if let Some(mut prev) = self.prev_target.take()
            && self.egl_surface != egl::EGL_NO_SURFACE
            // SAFETY: `self.egl_surface` is a valid live `EGLSurface` owned by `self`.
            && unsafe { egl.make_current(self.egl_surface) }.is_ok()
        {
            // SAFETY: Context is current; destroying owned offscreen FBO + texture.
            unsafe { prev.destroy() };
        }
    }

    /// Resize the Wayland EGL window and offscreen FBO targets when logical size or fractional scale changes.
    pub fn resize(&mut self, egl: &mut EglState, width: i32, height: i32) -> Result<(), RenderError> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return Ok(());
        }
        self.width = w;
        self.height = h;
        // SAFETY: `self.wl_egl_window` is valid and owned.
        unsafe {
            egl::wl_egl_window_resize(self.wl_egl_window, w, h, 0, 0);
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
        Ok(())
    }

    /// Promote the currently displayed frame (`curr_target`) into `prev_target` via zero-copy
    /// ping-pong FBO swap before loading incoming media, guaranteeing zero black flash.
    pub fn snapshot_current_to_previous(&mut self, egl: &mut EglState) -> Result<bool, RenderError> {
        if !self.has_curr_frame {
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

    /// Restore `prev_target` back to `curr_target` if an incoming media transition fails.
    pub fn rollback_snapshot_on_error(&mut self) {
        if self.has_prev_frame && !self.has_curr_frame {
            std::mem::swap(&mut self.prev_target, &mut self.curr_target);
            self.has_curr_frame = true;
            self.has_prev_frame = false;
        }
    }

    /// Clear any cached static image GPU texture (e.g., when switching to live video).
    pub fn clear_static_texture(&mut self, egl: &mut EglState) {
        if let Some(st) = self.static_texture.take()
            // SAFETY: `self.egl_surface` is a valid live `EGLSurface` owned by `self`.
            && unsafe { egl.make_current(self.egl_surface) }.is_ok()
        {
            // SAFETY: Context is current; deleting owned texture.
            unsafe { gles::glDeleteTextures(1, &st.tex) };
        }
    }

    /// Upload a CPU-decoded static `RGBA8` image into a GPU texture.
    pub fn upload_static_image(
        &mut self,
        egl: &mut EglState,
        image: &DecodedImage,
    ) -> Result<(), RenderError> {
        if !is_valid_rgba_image(image.width, image.height, image.rgba.len()) {
            return Err(RenderError::InvalidImageBuffer {
                width: image.width,
                height: image.height,
                bytes: image.rgba.len(),
            });
        }
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        if let Some(old) = self.static_texture.take() {
            // SAFETY: Context is current.
            unsafe { gles::glDeleteTextures(1, &old.tex) };
        }
        // SAFETY: Context is current and `image.rgba` holds `width * height * 4` bytes.
        let tex = unsafe {
            let mut tex = 0_u32;
            gles::glGenTextures(1, &mut tex);
            if tex == 0 {
                return Err(RenderError::FramebufferIncomplete { status: 0 });
            }
            gles::glBindTexture(gles::GL_TEXTURE_2D, tex);
            gles::glPixelStorei(gles::GL_UNPACK_ALIGNMENT, 1);
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_MIN_FILTER,
                gles::GL_LINEAR,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_MAG_FILTER,
                gles::GL_LINEAR,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_S,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_T,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexImage2D(
                gles::GL_TEXTURE_2D,
                0,
                gles::GL_RGBA8 as GLint,
                image.width as GLsizei,
                image.height as GLsizei,
                0,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                image.rgba.as_ptr().cast::<c_void>(),
            );
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
            tex
        };
        self.static_texture = Some(StaticTexture {
            tex,
            width: image.width,
            height: image.height,
        });
        Ok(())
    }

    /// Render the currently uploaded static image texture into `curr_target` applying exact fit math.
    pub fn render_static_into_curr(
        &mut self,
        egl: &mut EglState,
        display: &FitDisplayOptions,
    ) -> Result<bool, RenderError> {
        let Some(ref st) = self.static_texture else {
            return Ok(false);
        };
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        let Some(ref mut curr) = self.curr_target else {
            return Ok(false);
        };
        // SAFETY: EGL context is current.
        unsafe { curr.ensure_size(self.width, self.height)? };
        let Some(ref progs) = egl.programs else {
            return Ok(false);
        };

        let rect = compute_draw_rect(
            f64::from(self.width),
            f64::from(self.height),
            f64::from(st.width),
            f64::from(st.height),
            display,
        );
        let uv_rect = rect.to_uv_rect(f64::from(self.width), f64::from(self.height));
        let (bg_r, bg_g, bg_b) = display.bg_rgb_f32();
        let blur = if display.blur_backdrop { 1.0_f32 } else { 0.0_f32 };

        // SAFETY: Context is current; FBO, program, VAO, and texture are valid.
        unsafe {
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, curr.fbo);
            gles::glViewport(0, 0, self.width, self.height);
            gles::glDisable(gles::GL_BLEND);
            gles::glDisable(gles::GL_SCISSOR_TEST);
            gles::glDisable(gles::GL_DEPTH_TEST);
            gles::glDisable(gles::GL_STENCIL_TEST);

            gles::glUseProgram(progs.image_prog);
            gles::glActiveTexture(gles::GL_TEXTURE0);
            gles::glBindTexture(gles::GL_TEXTURE_2D, st.tex);
            gles::glUniform1i(progs.img_u_image, 0);
            gles::glUniform4f(
                progs.img_u_rect,
                uv_rect[0],
                uv_rect[1],
                uv_rect[2],
                uv_rect[3],
            );
            gles::glUniform3f(progs.img_u_bg_color, bg_r, bg_g, bg_b);
            gles::glUniform1f(progs.img_u_blur_backdrop, blur);

            gles::glBindVertexArray(progs.vao);
            gles::glDrawArrays(gles::GL_TRIANGLE_STRIP, 0, 4);
            gles::glBindVertexArray(0);
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
        }

        self.has_curr_frame = true;
        Ok(true)
    }

    /// Render the latest `libmpv` video frame into `curr_target` FBO.
    pub fn render_mpv_into_curr(
        &mut self,
        egl: &mut EglState,
        mpv: &mut MpvPlayer,
        force_redraw: bool,
    ) -> Result<bool, RenderError> {
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        let Some(ref mut curr) = self.curr_target else {
            return Ok(false);
        };
        // SAFETY: Context is current.
        unsafe { curr.ensure_size(self.width, self.height)? };
        let fbo_id = curr.fbo as c_int;
        // SAFETY: Context is current and `fbo_id` is complete with exact `(self.width, self.height)`.
        let rendered = unsafe { mpv.render_to_fbo(fbo_id, self.width, self.height, force_redraw) }
            .unwrap_or(false);
        if rendered {
            self.has_curr_frame = true;
        }
        Ok(rendered)
    }

    /// One-shot hardware-downsampled RGBA8 readback (`dst_w × dst_h`, e.g. `64×36 = 9.2 KiB`) from
    /// `curr_target` via `glBlitFramebuffer` + `glReadPixels`, immediately destroying the tiny
    /// scratch FBO so steady-state VRAM footprint remains `0 B`.
    pub fn sample_curr_target_rgba(
        &mut self,
        egl: &mut EglState,
        dst_w: i32,
        dst_h: i32,
    ) -> Option<Vec<u8>> {
        let byte_len = checked_sample_rgba_len(dst_w, dst_h)?;
        if !self.has_curr_frame {
            return None;
        }
        let curr_fbo = self.curr_target.as_ref()?.fbo;
        // SAFETY: `self.egl_surface` is a valid live EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface) }.ok()?;

        // SAFETY: EGL context is current; allocate tiny temporary FBO, blit `curr_target` with
        // vertical flip to match top-left image origin, read RGBA8, then destroy temporary FBO.
        unsafe {
            let mut scratch = RenderTarget::create(dst_w, dst_h).ok()?;
            gles::glBindFramebuffer(gles::GL_READ_FRAMEBUFFER, curr_fbo);
            gles::glBindFramebuffer(gles::GL_DRAW_FRAMEBUFFER, scratch.fbo);
            gles::glBlitFramebuffer(
                0,
                self.height,
                self.width,
                0,
                0,
                0,
                dst_w,
                dst_h,
                gles::GL_COLOR_BUFFER_BIT,
                gles::GL_LINEAR as gles::GLenum,
            );
            gles::glBindFramebuffer(gles::GL_READ_FRAMEBUFFER, scratch.fbo);
            gles::glPixelStorei(gles::GL_PACK_ALIGNMENT, 1);
            let mut buf = vec![0_u8; byte_len];
            gles::glReadPixels(
                0,
                0,
                dst_w,
                dst_h,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                buf.as_mut_ptr().cast::<c_void>(),
            );
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
            scratch.destroy();
            Some(buf)
        }
    }

    /// Composite `prev_target` and `curr_target` with cubic ease-out `mix` (`0.0..=1.0`) onto the
    /// default Wayland EGL framebuffer and present via `eglSwapBuffers`.
    pub fn present(
        &mut self,
        egl: &mut EglState,
        mix: f32,
        bg_rgb: (f32, f32, f32),
        mpv_for_swap_report: Option<&MpvPlayer>,
    ) -> Result<(), RenderError> {
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };

        // SAFETY: Context is current.
        unsafe {
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
            gles::glViewport(0, 0, self.width, self.height);
            gles::glDisable(gles::GL_BLEND);
            gles::glDisable(gles::GL_SCISSOR_TEST);
            gles::glDisable(gles::GL_DEPTH_TEST);
            gles::glDisable(gles::GL_STENCIL_TEST);

            let prev_tex = self.prev_target.as_ref().map(|t| t.tex).unwrap_or(0);
            let curr_tex = self.curr_target.as_ref().map(|t| t.tex).unwrap_or(0);
            let textures_valid = match (self.has_prev_frame, self.has_curr_frame) {
                (true, true) => prev_tex != 0 && curr_tex != 0,
                (true, false) => prev_tex != 0,
                (false, true) => curr_tex != 0,
                (false, false) => false,
            };

            if let Some(ref progs) = egl.programs
                && textures_valid
            {
                let (tex_a, tex_b, effective_mix) = match (self.has_prev_frame, self.has_curr_frame)
                {
                    (true, true) => (prev_tex, curr_tex, mix.clamp(0.0, 1.0)),
                    (true, false) => (prev_tex, prev_tex, 0.0_f32),
                    (false, true) => (curr_tex, curr_tex, 1.0_f32),
                    (false, false) => unreachable!(),
                };

                gles::glUseProgram(progs.crossfade_prog);
                gles::glActiveTexture(gles::GL_TEXTURE0);
                gles::glBindTexture(gles::GL_TEXTURE_2D, tex_a);
                gles::glUniform1i(progs.cf_u_prev, 0);

                gles::glActiveTexture(gles::GL_TEXTURE1);
                gles::glBindTexture(gles::GL_TEXTURE_2D, tex_b);
                gles::glUniform1i(progs.cf_u_curr, 1);

                gles::glUniform1f(progs.cf_u_mix, effective_mix);

                gles::glBindVertexArray(progs.vao);
                gles::glDrawArrays(gles::GL_TRIANGLE_STRIP, 0, 4);
                gles::glBindVertexArray(0);
                gles::glActiveTexture(gles::GL_TEXTURE1);
                gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
                gles::glActiveTexture(gles::GL_TEXTURE0);
                gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
            } else {
                gles::glClearColor(bg_rgb.0, bg_rgb.1, bg_rgb.2, 1.0);
                gles::glClear(gles::GL_COLOR_BUFFER_BIT);
            }

            if egl::eglSwapBuffers(egl.display, self.egl_surface) == egl::EGL_FALSE {
                return Err(egl_err("eglSwapBuffers"));
            }
            if let Some(mpv) = mpv_for_swap_report {
                mpv.report_swap();
            }
        }
        Ok(())
    }

    /// Release all GL, EGLSurface, and `wl_egl_window` resources cleanly in exact teardown order.
    pub fn destroy(&mut self, egl: &mut EglState) {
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
                    if let Some(st) = self.static_texture.take() {
                        gles::glDeleteTextures(1, &st.tex);
                    }
                }
            }
            self.prev_target = None;
            self.curr_target = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_rgba_upload_dimensions_and_byte_length() {
        assert!(is_valid_rgba_image(1, 1, 4));
        assert!(is_valid_rgba_image(3840, 2160, 3840 * 2160 * 4));
        assert!(!is_valid_rgba_image(0, 10, 0));
        assert!(!is_valid_rgba_image(10, 0, 0));
        assert!(!is_valid_rgba_image(16_385, 1, 16_385 * 4));
        assert!(!is_valid_rgba_image(16_384, 16_384, 16_384 * 16_384 * 4));
        assert!(!is_valid_rgba_image(2, 2, 15));
    }

    #[test]
    fn validates_sample_readback_dimensions() {
        assert_eq!(checked_sample_rgba_len(64, 36), Some(64 * 36 * 4));
        assert_eq!(checked_sample_rgba_len(1024, 1024), Some(1024 * 1024 * 4));
        assert_eq!(checked_sample_rgba_len(0, 36), None);
        assert_eq!(checked_sample_rgba_len(64, -1), None);
        assert_eq!(checked_sample_rgba_len(1025, 36), None);
    }
}
