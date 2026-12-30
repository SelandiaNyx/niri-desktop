//! Rendering passes for `OutputSurfaceRenderer`: static RGBA8 texture upload/draw,
//! `libmpv` FBO rendering, downsampled `glReadPixels` color sampling, and crossfade presentation.
//!
//! Safety invariants:
//! - Every GLES entry point executes only after `egl.make_current(self.egl_surface)` succeeds on a
//!   non-`EGL_NO_SURFACE` handle owned by `self`.
//! - All float uniforms (`u_rect`, `u_mix`, `glClearColor`) are sanitized against `NaN`/`Inf` and
//!   zero divisors via `validation`.
//! - Zero GTK/GDK/Adw dependencies.

use std::ffi::{c_int, c_void};

use super::validation::{sanitize_fade_mix, sanitize_rgb, sanitize_uv_rect};
use super::{OutputSurfaceRenderer, checked_sample_rgba_len, is_valid_rgba_image};
use crate::ffi::egl;
use crate::ffi::gles::{self, GLint, GLsizei};
use crate::fit::{FitDisplayOptions, compute_draw_rect};
use crate::image_decode::DecodedImage;
use crate::mpv_player::MpvPlayer;
use crate::renderer::egl_state::EglState;
use crate::renderer::gl_programs::{RenderError, egl_err};
use crate::renderer::render_target::{RenderTarget, StaticTexture};

impl OutputSurfaceRenderer {
    /// Clear any cached static image GPU texture (e.g., when switching to live video).
    pub fn clear_static_texture(&mut self, egl: &mut EglState) {
        let Some(ref st) = self.static_texture else {
            return;
        };
        if st.tex == 0 {
            self.static_texture = None;
            return;
        }
        if self.egl_surface == egl::EGL_NO_SURFACE {
            return;
        }
        // SAFETY: `self.egl_surface` is a valid live `EGLSurface` owned by `self`.
        if unsafe { egl.make_current(self.egl_surface) }.is_err() {
            // Keep `self.static_texture` stored so a later call with a valid context deletes it cleanly.
            return;
        }
        if let Some(st) = self.static_texture.take()
            && st.tex != 0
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
        if self.egl_surface == egl::EGL_NO_SURFACE {
            return Err(egl_err("upload_static_image"));
        }
        let (Ok(tex_w), Ok(tex_h)) = (GLsizei::try_from(image.width), GLsizei::try_from(image.height))
        else {
            return Err(RenderError::InvalidImageBuffer {
                width: image.width,
                height: image.height,
                bytes: image.rgba.len(),
            });
        };
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        if let Some(old) = self.static_texture.take()
            && old.tex != 0
        {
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
                tex_w,
                tex_h,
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
        if self.egl_surface == egl::EGL_NO_SURFACE {
            return Ok(false);
        }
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
        let uv_rect = sanitize_uv_rect(rect.to_uv_rect(f64::from(self.width), f64::from(self.height)));
        let (bg_r, bg_g, bg_b) = sanitize_rgb(display.bg_rgb_f32());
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
        if self.egl_surface == egl::EGL_NO_SURFACE {
            return Ok(false);
        }
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        let Some(ref mut curr) = self.curr_target else {
            return Ok(false);
        };
        // SAFETY: Context is current.
        unsafe { curr.ensure_size(self.width, self.height)? };
        let Ok(fbo_id) = c_int::try_from(curr.fbo) else {
            return Ok(false);
        };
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
        if !self.has_curr_frame || self.egl_surface == egl::EGL_NO_SURFACE {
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
        self.present_in_viewport(egl, mix, bg_rgb, mpv_for_swap_report, None)
    }

    /// Only an ownerless video keeps its former output-sized texture
    /// across resizes. Its original pixels are also the rollback source.
    pub(crate) fn frozen_viewport(&self) -> Option<[i32; 4]> {
        let frame = self.curr_target.as_ref()?;
        super::validation::frozen_viewport((frame.width, frame.height), self.physical_size())
    }

    pub(crate) fn present_frozen(
        &mut self,
        egl: &mut EglState,
        bg_rgb: (f32, f32, f32),
    ) -> Result<(), RenderError> {
        self.present_in_viewport(egl, 1.0, bg_rgb, None, self.frozen_viewport())
    }

    fn present_in_viewport(
        &mut self,
        egl: &mut EglState,
        mix: f32,
        bg_rgb: (f32, f32, f32),
        mpv_for_swap_report: Option<&MpvPlayer>,
        viewport: Option<[i32; 4]>,
    ) -> Result<(), RenderError> {
        if self.egl_surface == egl::EGL_NO_SURFACE {
            return Ok(());
        }
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };

        // SAFETY: Context is current.
        unsafe {
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
            let [x, y, w, h] = viewport.unwrap_or([0, 0, self.width, self.height]);
            gles::glViewport(x, y, w, h);
            gles::glDisable(gles::GL_BLEND);
            gles::glDisable(gles::GL_SCISSOR_TEST);
            gles::glDisable(gles::GL_DEPTH_TEST);
            gles::glDisable(gles::GL_STENCIL_TEST);

            if viewport.is_some() {
                // With scissoring disabled the clear also covers both
                // margins, including stale pixels in a reused backbuffer.
                let (r, g, b) = sanitize_rgb(bg_rgb);
                gles::glClearColor(r, g, b, 1.0);
                gles::glClear(gles::GL_COLOR_BUFFER_BIT);
            }
            let prev_tex = self.prev_target.as_ref().map(|t| t.tex).unwrap_or(0);
            let curr_tex = self.curr_target.as_ref().map(|t| t.tex).unwrap_or(0);
            let crossfade_inputs = match (self.has_prev_frame, self.has_curr_frame) {
                (true, true) if prev_tex != 0 && curr_tex != 0 => {
                    Some((prev_tex, curr_tex, sanitize_fade_mix(mix)))
                }
                (true, false) if prev_tex != 0 => Some((prev_tex, prev_tex, 0.0_f32)),
                (false, true) if curr_tex != 0 => Some((curr_tex, curr_tex, 1.0_f32)),
                _ => None,
            };

            if let Some(ref progs) = egl.programs
                && let Some((tex_a, tex_b, effective_mix)) = crossfade_inputs
            {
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
                let (bg_r, bg_g, bg_b) = sanitize_rgb(bg_rgb);
                gles::glClearColor(bg_r, bg_g, bg_b, 1.0);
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
}
