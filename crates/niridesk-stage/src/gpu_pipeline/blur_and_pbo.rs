//! Dual-Kawase blur pyramid (`bg/4 -> /8 -> /16 -> /8 -> /4`) and zero-`glFinish()` double-buffered
//! async PBO color-field sampling for [`StageGpuPipeline`].
//!
//! # Responsibilities
//! - Allocates and updates the 1/4-resolution blur FBO pyramid from the static wallpaper texture.
//! - Blits the top-down `64×36` color-field target with Y flip matching screen top.
//! - Enqueues and polls non-blocking `glClientWaitSync(timeout = 0)` PBO DMA transfers to feed
//!   [`extract_color_field_from_rgba`] and [`ColorFieldDamper`](niridesk_design::color_field::ColorFieldDamper).
//!
//! # Non-Responsibilities
//! - Does NOT own wallpaper upload, surface presentation, or GL object teardown.
//!
//! # Safety & Invariants
//! - Strictly zero `glFinish()` calls; stale readbacks from superseded wallpaper generations are
//!   discarded without stalling.

use niridesk_design::color_field::{SAMPLE_HEIGHT, SAMPLE_WIDTH, extract_color_field_from_rgba};
use niridesk_protocol::stage::StageWallpaperFitMode;

use crate::ffi::gles::{
    GL_ALREADY_SIGNALED, GL_BLEND, GL_COLOR_BUFFER_BIT, GL_CONDITION_SATISFIED, GL_DEPTH_TEST,
    GL_DRAW_FRAMEBUFFER, GL_FRAMEBUFFER, GL_LINEAR, GL_MAP_READ_BIT, GL_PACK_ALIGNMENT,
    GL_PIXEL_PACK_BUFFER, GL_READ_FRAMEBUFFER, GL_RGBA, GL_SCISSOR_TEST, GL_STENCIL_TEST,
    GL_SYNC_FLUSH_COMMANDS_BIT, GL_SYNC_GPU_COMMANDS_COMPLETE, GL_TEXTURE_2D, GL_TEXTURE0,
    GL_TEXTURE1, GL_TRIANGLE_STRIP, GL_UNSIGNED_BYTE, GL_WAIT_FAILED, GLenum, GLsizeiptr,
    glActiveTexture, glBindBuffer, glBindFramebuffer, glBindTexture, glBindVertexArray,
    glBlitFramebuffer, glClientWaitSync, glDeleteSync, glDisable, glDrawArrays, glFenceSync,
    glMapBufferRange, glPixelStorei, glReadPixels, glUniform1f, glUniform1i, glUniform2f,
    glUniform3f, glUnmapBuffer, glUseProgram, glViewport,
};

use super::gl_helpers::OffscreenTarget;
use super::{COLOR_FIELD_BYTES, PBO_SLOTS, StageGpuPipeline};

impl StageGpuPipeline {
    /// Ensure the 1/4-res Dual-Kawase blur pyramid (`bg/4 -> /8 -> /16 -> /8 -> /4`) matches
    /// `(bg_w, bg_h)` and blit the top-down `64×36` color-field target.
    pub fn ensure_blur_pyramid(&mut self, bg_w: i32, bg_h: i32) -> Result<(), String> {
        let w4 = (bg_w / 4).max(16);
        let h4 = (bg_h / 4).max(16);
        let w8 = (w4 / 2).max(8);
        let h8 = (h4 / 2).max(8);
        let w16 = (w8 / 2).max(4);
        let h16 = (h8 / 2).max(4);

        let needs_alloc = self.lvl8.is_none()
            || self.lvl16.is_none()
            || self.blur_out.is_none()
            || self
                .quarter_src
                .as_ref()
                .is_none_or(|t| t.width != w4 || t.height != h4);
        if needs_alloc {
            self.release_pyramid_targets();
            // SAFETY: Caller invokes `ensure_blur_pyramid` while the owning GLES context is current.
            // Release all partially allocated targets on error so subsequent calls retry cleanly.
            let alloc_res = (|| -> Result<(), String> {
                unsafe {
                    self.quarter_src = Some(OffscreenTarget::new(w4, h4)?);
                    self.lvl8 = Some(OffscreenTarget::new(w8, h8)?);
                    self.lvl16 = Some(OffscreenTarget::new(w16, h16)?);
                    self.blur_out = Some(OffscreenTarget::new(w4, h4)?);
                }
                Ok(())
            })();
            if let Err(err) = alloc_res {
                self.release_pyramid_targets();
                return Err(err);
            }
            self.blur_dirty = true;
        }

        if !self.blur_dirty {
            return Ok(());
        }

        let (Some(q_src), Some(l8), Some(l16), Some(b_out)) = (
            self.quarter_src.as_ref(),
            self.lvl8.as_ref(),
            self.lvl16.as_ref(),
            self.blur_out.as_ref(),
        ) else {
            return Ok(());
        };

        // SAFETY: Valid current GLES context and complete offscreen FBOs.
        unsafe {
            glDisable(GL_BLEND);
            glDisable(GL_DEPTH_TEST);
            glDisable(GL_STENCIL_TEST);
            glDisable(GL_SCISSOR_TEST);
            glBindVertexArray(self.vao);

            // Step 1: cover-fit static wallpaper directly into `quarter_src` (u_flip_y=1 puts
            // screen top at v_uv.y=1 matching Wayland EGL surfaces). Bind `wallpaper_tex` on unit 1
            // with `u_blur_backdrop=0` to avoid any FBO feedback loop with `blur_out`.
            glBindFramebuffer(GL_FRAMEBUFFER, q_src.fbo);
            glViewport(0, 0, q_src.width, q_src.height);
            glUseProgram(self.wallpaper_prog);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, self.wallpaper_tex);
            glUniform1i(self.wallpaper_locs.u_tex, 0);
            glActiveTexture(GL_TEXTURE1);
            glBindTexture(GL_TEXTURE_2D, self.wallpaper_tex);
            glUniform1i(self.wallpaper_locs.u_blur_tex, 1);
            glUniform2f(
                self.wallpaper_locs.u_img_size,
                self.wallpaper_w as f32,
                self.wallpaper_h as f32,
            );
            glUniform2f(
                self.wallpaper_locs.u_view_size,
                bg_w.max(1) as f32,
                bg_h.max(1) as f32,
            );
            glUniform1i(
                self.wallpaper_locs.u_fit_mode,
                StageWallpaperFitMode::Cover.as_shader_int(),
            );
            glUniform2f(self.wallpaper_locs.u_align, 0.5, 0.5);
            glUniform1f(self.wallpaper_locs.u_zoom, 1.0);
            let bg_rgb = self.display.bg_color_rgb_f32();
            glUniform3f(
                self.wallpaper_locs.u_bg_color,
                bg_rgb[0],
                bg_rgb[1],
                bg_rgb[2],
            );
            glUniform1i(self.wallpaper_locs.u_blur_backdrop, 0);
            glUniform1f(self.wallpaper_locs.u_flip_y, 1.0);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

            // Step 2: downsample quarter_src -> lvl8 -> lvl16.
            glActiveTexture(GL_TEXTURE0);
            glUseProgram(self.blur_down_prog);
            glUniform1i(self.blur_down_locs.u_tex, 0);
            glUniform1f(self.blur_down_locs.u_offset, 1.5);

            glBindFramebuffer(GL_FRAMEBUFFER, l8.fbo);
            glViewport(0, 0, l8.width, l8.height);
            glBindTexture(GL_TEXTURE_2D, q_src.tex);
            glUniform2f(
                self.blur_down_locs.u_halfpixel,
                0.5 / q_src.width as f32,
                0.5 / q_src.height as f32,
            );
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

            glBindFramebuffer(GL_FRAMEBUFFER, l16.fbo);
            glViewport(0, 0, l16.width, l16.height);
            glBindTexture(GL_TEXTURE_2D, l8.tex);
            glUniform2f(
                self.blur_down_locs.u_halfpixel,
                0.5 / l8.width as f32,
                0.5 / l8.height as f32,
            );
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

            // Step 3: upsample lvl16 -> lvl8 -> blur_out.
            glUseProgram(self.blur_up_prog);
            glUniform1i(self.blur_up_locs.u_tex, 0);
            glUniform1f(self.blur_up_locs.u_offset, 1.5);

            glBindFramebuffer(GL_FRAMEBUFFER, l8.fbo);
            glViewport(0, 0, l8.width, l8.height);
            glBindTexture(GL_TEXTURE_2D, l16.tex);
            glUniform2f(
                self.blur_up_locs.u_halfpixel,
                0.5 / l16.width as f32,
                0.5 / l16.height as f32,
            );
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

            glBindFramebuffer(GL_FRAMEBUFFER, b_out.fbo);
            glViewport(0, 0, b_out.width, b_out.height);
            glBindTexture(GL_TEXTURE_2D, l8.tex);
            glUniform2f(
                self.blur_up_locs.u_halfpixel,
                0.5 / l8.width as f32,
                0.5 / l8.height as f32,
            );
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

            // Step 4: linear blit `quarter_src` -> `64×36` `color_field_fbo`, flipping Y so row 0
            // matches screen top for `extract_color_field_from_rgba`.
            glBindFramebuffer(GL_READ_FRAMEBUFFER, q_src.fbo);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.color_field_fbo.fbo);
            glBlitFramebuffer(
                0,
                q_src.height,
                q_src.width,
                0,
                0,
                0,
                self.color_field_fbo.width,
                self.color_field_fbo.height,
                GL_COLOR_BUFFER_BIT,
                GL_LINEAR as GLenum,
            );
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
        }

        self.blur_dirty = false;
        if self.pending_color_field_enqueue {
            self.enqueue_color_field_pbo();
        }
        Ok(())
    }

    fn enqueue_color_field_pbo(&mut self) {
        // Never snapshot `color_field_fbo` while `blur_dirty` is set (would read previous wallpaper).
        if self.blur_dirty || self.pbo_in_flight[self.pbo_write_slot] {
            return;
        }
        let slot = self.pbo_write_slot;
        // SAFETY: Valid current GLES context; `pbos[slot]` holds `COLOR_FIELD_BYTES` bytes.
        unsafe {
            glBindFramebuffer(GL_READ_FRAMEBUFFER, self.color_field_fbo.fbo);
            glBindBuffer(GL_PIXEL_PACK_BUFFER, self.pbos[slot]);
            glPixelStorei(GL_PACK_ALIGNMENT, 1);
            glReadPixels(
                0,
                0,
                self.color_field_fbo.width,
                self.color_field_fbo.height,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null_mut(),
            );
            let fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
            glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            if !fence.is_null() {
                self.fences[slot] = fence;
                self.pbo_in_flight[slot] = true;
                self.pbo_generation[slot] = self.wallpaper_generation;
                self.pbo_write_slot = (slot + 1) % PBO_SLOTS;
                self.pending_color_field_enqueue = false;
            }
        }
    }

    /// Poll completed async PBO readbacks (non-blocking `glClientWaitSync(timeout = 0)`) and
    /// optionally enqueue the next `64×36` `glReadPixels` DMA transfer when a slot is free.
    ///
    /// Strictly ZERO `glFinish()` calls.
    pub fn step_async_color_field(&mut self, dt_secs: f64, enqueue_new: bool) {
        // 1. Harvest any signaled PBO slots without blocking.
        for slot in 0..PBO_SLOTS {
            if !self.pbo_in_flight[slot] {
                continue;
            }
            let fence = self.fences[slot];
            if fence.is_null() {
                self.pbo_in_flight[slot] = false;
                continue;
            }
            // SAFETY: Non-null `fence` created by `glFenceSync`; `timeout = 0` never stalls CPU.
            let wait_res = unsafe { glClientWaitSync(fence, GL_SYNC_FLUSH_COMMANDS_BIT, 0) };
            if wait_res == GL_WAIT_FAILED {
                // SAFETY: `fence` is non-null and uniquely owned by slot `slot`; release it so
                // failed sync objects never leak or pin `has_pending_pbo_readback()` true forever.
                unsafe {
                    glDeleteSync(fence);
                }
                self.fences[slot] = std::ptr::null_mut();
                self.pbo_in_flight[slot] = false;
                continue;
            }
            if wait_res == GL_ALREADY_SIGNALED || wait_res == GL_CONDITION_SATISFIED {
                // SAFETY: `fence` is non-null and uniquely owned by slot `slot` in the current context.
                unsafe {
                    glDeleteSync(fence);
                }
                self.fences[slot] = std::ptr::null_mut();
                self.pbo_in_flight[slot] = false;

                // Discard stale readbacks from superseded wallpaper generations without stalling.
                if self.pbo_generation[slot] != self.wallpaper_generation {
                    continue;
                }

                // SAFETY: Fence signaled completion; map the 9,216-byte PBO read-only.
                unsafe {
                    glBindBuffer(GL_PIXEL_PACK_BUFFER, self.pbos[slot]);
                    let ptr = glMapBufferRange(
                        GL_PIXEL_PACK_BUFFER,
                        0,
                        COLOR_FIELD_BYTES as GLsizeiptr,
                        GL_MAP_READ_BIT,
                    );
                    if !ptr.is_null() {
                        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), COLOR_FIELD_BYTES);
                        let frame = extract_color_field_from_rgba(
                            bytes,
                            SAMPLE_WIDTH as u32,
                            SAMPLE_HEIGHT as u32,
                        );
                        let damped = self.color_damper.step(&frame, dt_secs);
                        // Remap `ColorFieldFrame` `[top, bottom, left, right]` to
                        // `ThemeUniformBlock` `[top, right, bottom, left]`.
                        self.last_edge_luma_p95_ubo = [
                            frame.edge_luma_p95[0],
                            frame.edge_luma_p95[3],
                            frame.edge_luma_p95[1],
                            frame.edge_luma_p95[2],
                        ];
                        self.last_mean_luma = frame.mean_luma;
                        self.last_scene_cut = damped.scene_cut;
                        self.ready_color_field = Some(frame);
                        self.pbo_readbacks_ok += 1;
                    }
                    let _ = glUnmapBuffer(GL_PIXEL_PACK_BUFFER);
                    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
                }
            }
        }

        // 2. Enqueue a fresh async DMA transfer into the next free PBO slot.
        if enqueue_new || self.pending_color_field_enqueue {
            self.enqueue_color_field_pbo();
        }
    }
}
