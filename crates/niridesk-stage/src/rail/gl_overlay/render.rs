//! Frame-level GLES 3.2 overlay render pass for [`RailUiOverlayPass`].
//!
//! # Responsibilities
//! - Resolves text labels in the LRU [`TextAtlas`] and flushes incremental sub-rect uploads.
//! - Premultiplies and uploads dirty HiDPI tray icons strictly after dimension/buffer validation.
//! - Draws rounded fills, axis-aware level gauges, tray icons (with subtle in-flight dots), and
//!   aligned text sprites using premultiplied-alpha Porter-Duff OVER compositing.
//!
//! # Non-Responsibilities
//! - Does NOT compile shaders or own EGL display/context lifecycle.
//! - Guards against `tex == 0`, `vao == 0`, `prog == 0`, invalid viewport dimensions, and non-finite
//!   floats (rects, UV, alpha, radii, scale).

use std::ffi::c_void;

use crate::ffi::gles::*;
use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH, TextAtlas};
use crate::rail::{RailMeterAxis, RailSceneLayout, RailTextAlign, TrayIconCache};

use super::RailUiOverlayPass;
use super::validate::{
    checked_atlas_alloc_bytes, checked_viewport_dims, is_valid_atlas_upload_rect,
    is_valid_icon_rgba_buffer, premultiply_rgba8, sanitize_alpha, sanitize_meter_fraction,
    sanitize_resolution, sanitize_scale_factor, sanitize_uv_rect,
};

/// Subtle neutral placeholder dot RGBA for tray icons whose HiDPI upload is in-flight.
const MISSING_ICON_DOT_RGBA: [f32; 4] = [0.65, 0.72, 0.76, 0.32];
const MISSING_ICON_DOT_PX: f32 = 5.0;

impl RailUiOverlayPass {
    /// Upload pending text atlas sub-rectangles and dirty HiDPI tray icons, then draw all UI
    /// elements of `scene` on top of the optical glass rail surface.
    ///
    /// # Safety
    /// Caller must have the rail EGL surface current and `vao` valid.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn render_overlay(
        &mut self,
        vao: GLuint,
        phys_w: i32,
        phys_h: i32,
        scene: &RailSceneLayout,
        text_atlas: &mut TextAtlas,
        tray_icons: &mut TrayIconCache,
    ) {
        let Some((vp_w, vp_h)) = checked_viewport_dims(phys_w, phys_h) else {
            return;
        };
        if vao == 0 || self.fill_prog == 0 || self.sprite_prog == 0 {
            return;
        }
        let (log_w, log_h) =
            sanitize_resolution(scene.geometry.surface_width, scene.geometry.surface_height);
        let scale = sanitize_scale_factor(text_atlas.scale_120());

        // 1. Ensure all text entries for this frame exist in the LRU atlas (0 work when cached!).
        let mut resolved_texts = Vec::with_capacity(scene.texts.len());
        for t in &scene.texts {
            if let Some(entry) =
                text_atlas.get_or_rasterize(&t.text, t.logical_px, t.bold, t.mono, t.color_rgba)
            {
                resolved_texts.push((t.rect, t.align, entry));
            }
        }

        // 2. Upload incremental text atlas deltas (0 GL uploads on steady-state frames).
        let clear_atlas = text_atlas.take_full_clear_pending();
        let uploads = text_atlas.drain_uploads();
        if self.text_atlas_tex != 0 && (clear_atlas || !uploads.is_empty()) {
            let clear_bytes = if clear_atlas {
                checked_atlas_alloc_bytes()
            } else {
                None
            };
            // SAFETY: Valid current GLES context and non-zero `text_atlas_tex`; each sub-rect
            // upload is bounds- and length-checked by `is_valid_atlas_upload_rect` before passing
            // `rect.rgba.as_ptr()`, and `ATLAS_WIDTH`/`ATLAS_HEIGHT` fit `GLsizei`.
            unsafe {
                glBindTexture(GL_TEXTURE_2D, self.text_atlas_tex);
                glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
                if let Some(byte_len) = clear_bytes
                    && let Ok(atlas_w) = GLsizei::try_from(ATLAS_WIDTH)
                    && let Ok(atlas_h) = GLsizei::try_from(ATLAS_HEIGHT)
                {
                    let zeros = vec![0_u8; byte_len];
                    glTexSubImage2D(
                        GL_TEXTURE_2D,
                        0,
                        0,
                        0,
                        atlas_w,
                        atlas_h,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        zeros.as_ptr().cast::<c_void>(),
                    );
                }
                for rect in &uploads {
                    if is_valid_atlas_upload_rect(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                        rect.rgba.len(),
                    ) {
                        glTexSubImage2D(
                            GL_TEXTURE_2D,
                            0,
                            rect.x as GLint,
                            rect.y as GLint,
                            rect.width as GLsizei,
                            rect.height as GLsizei,
                            GL_RGBA,
                            GL_UNSIGNED_BYTE,
                            rect.rgba.as_ptr().cast::<c_void>(),
                        );
                    }
                }
            }
        }

        // 3. Upload newly arrived HiDPI tray icon textures (hash-incremental; 0 work on cache hit).
        for (icon_hash, w, h, mut rgba) in tray_icons.drain_gpu_dirty() {
            if !is_valid_icon_rgba_buffer(w, h, rgba.len()) {
                continue;
            }
            // Premultiply straight RGBA8 once at upload time for clean halo-free alpha blending.
            premultiply_rgba8(&mut rgba);
            // SAFETY: Valid current GLES context; `upload_icon_texture` re-validates `rgba` bounds.
            unsafe {
                self.upload_icon_texture(icon_hash, w, h, &rgba);
            }
        }

        // 4. Draw rounded fills, axis-aware level gauges, HiDPI tray icons, and crisp text labels.
        // SAFETY: Caller has the rail EGL surface current and `vao`, `fill_prog`, `sprite_prog`
        // were verified non-zero above. All textures are checked non-zero before binding, all
        // uniform locations are checked `>= 0`, and all float uniforms are sanitized finite.
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(0, 0, vp_w, vp_h);
            glEnable(GL_BLEND);
            // Premultiplied-alpha Porter-Duff OVER compositing over Wayland ARGB surface.
            glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
            glBindVertexArray(vao);

            // 4a. Solid/translucent rounded UI rects + axis-aware level gauges.
            glUseProgram(self.fill_prog);
            if self.fill_locs.u_resolution >= 0 {
                glUniform2f(self.fill_locs.u_resolution, log_w, log_h);
            }
            if self.fill_locs.u_uv_rect >= 0 {
                glUniform4f(self.fill_locs.u_uv_rect, 0.0, 0.0, 1.0, 1.0);
            }

            for fill in &scene.fills {
                self.draw_fill_rect(
                    fill.rect.x as f32,
                    fill.rect.y as f32,
                    fill.rect.width as f32,
                    fill.rect.height as f32,
                    fill.radius_px,
                    fill.rgba,
                );
            }
            for meter in &scene.meters {
                let r = meter.track_rect;
                let (x, y, w, h) = (r.x as f32, r.y as f32, r.width as f32, r.height as f32);
                let rad = (w.min(h) * 0.5).min(1.5);
                self.draw_fill_rect(x, y, w, h, rad, meter.track_rgba);
                let f = sanitize_meter_fraction(meter.fill_fraction);
                if f > 0.0 && w > 0.0 && h > 0.0 {
                    match meter.axis {
                        RailMeterAxis::Horizontal => {
                            let fw = (w * f).max(2.0).min(w);
                            self.draw_fill_rect(x, y, fw, h, rad, meter.fill_rgba);
                        }
                        RailMeterAxis::VerticalUp => {
                            let fh = (h * f).max(2.0).min(h);
                            self.draw_fill_rect(x, y + h - fh, w, fh, rad, meter.fill_rgba);
                        }
                    }
                }
            }

            // 4b. HiDPI SNI tray icons (or subtle accent dot fallback while icon upload is in-flight).
            glUseProgram(self.sprite_prog);
            if self.sprite_locs.u_resolution >= 0 {
                glUniform2f(self.sprite_locs.u_resolution, log_w, log_h);
            }
            if self.sprite_locs.u_tex >= 0 {
                glUniform1i(self.sprite_locs.u_tex, 0);
            }
            if self.sprite_locs.u_alpha >= 0 {
                glUniform1f(self.sprite_locs.u_alpha, sanitize_alpha(1.0));
            }
            glActiveTexture(GL_TEXTURE0);

            let mut missing_icon_rects = Vec::new();
            for icon in &scene.icons {
                if let Some(slot) = self.icon_textures.get_mut(&icon.icon_hash)
                    && slot.tex != 0
                {
                    let (w, h) = (icon.rect.width as f32, icon.rect.height as f32);
                    if w <= 0.0 || h <= 0.0 {
                        continue;
                    }
                    self.icon_clock = self.icon_clock.saturating_add(1);
                    slot.last_used = self.icon_clock;
                    glBindTexture(GL_TEXTURE_2D, slot.tex);
                    if self.sprite_locs.u_rect >= 0 {
                        glUniform4f(
                            self.sprite_locs.u_rect,
                            icon.rect.x as f32,
                            icon.rect.y as f32,
                            w,
                            h,
                        );
                    }
                    if self.sprite_locs.u_uv_rect >= 0 {
                        glUniform4f(self.sprite_locs.u_uv_rect, 0.0, 0.0, 1.0, 1.0);
                    }
                    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
                } else {
                    missing_icon_rects.push(icon.rect);
                }
            }

            // 4c. Aligned Pango/Cairo LRU text sprites from single `512×512` atlas bind.
            if self.text_atlas_tex != 0 {
                glBindTexture(GL_TEXTURE_2D, self.text_atlas_tex);
                for (slot_rect, align, entry) in resolved_texts {
                    let Some(uv) = sanitize_uv_rect(entry.u0, entry.v0, entry.u1, entry.v1) else {
                        continue;
                    };
                    let slot_w = slot_rect.width as f32;
                    let slot_h = slot_rect.height as f32;
                    let draw_w = (entry.width as f32 / scale).min(slot_w);
                    let draw_h = (entry.height as f32 / scale).min(slot_h);
                    if !draw_w.is_finite() || !draw_h.is_finite() || draw_w <= 0.0 || draw_h <= 0.0
                    {
                        continue;
                    }
                    let dx = match align {
                        RailTextAlign::Left => slot_rect.x as f32,
                        RailTextAlign::Center => slot_rect.x as f32 + (slot_w - draw_w) * 0.5,
                        RailTextAlign::Right => slot_rect.x as f32 + (slot_w - draw_w),
                    };
                    let dy = slot_rect.y as f32 + (slot_h - draw_h) * 0.5;
                    if !dx.is_finite() || !dy.is_finite() {
                        continue;
                    }
                    if self.sprite_locs.u_rect >= 0 {
                        glUniform4f(self.sprite_locs.u_rect, dx, dy, draw_w, draw_h);
                    }
                    if self.sprite_locs.u_uv_rect >= 0 {
                        glUniform4f(self.sprite_locs.u_uv_rect, uv[0], uv[1], uv[2], uv[3]);
                    }
                    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
                }
            }

            // Draw subtle placeholder dot for any icon whose HiDPI upload is briefly in-flight.
            if !missing_icon_rects.is_empty() {
                glUseProgram(self.fill_prog);
                if self.fill_locs.u_resolution >= 0 {
                    glUniform2f(self.fill_locs.u_resolution, log_w, log_h);
                }
                for r in missing_icon_rects {
                    let dx = r.x as f32 + (r.width as f32 - MISSING_ICON_DOT_PX) * 0.5;
                    let dy = r.y as f32 + (r.height as f32 - MISSING_ICON_DOT_PX) * 0.5;
                    self.draw_fill_rect(
                        dx,
                        dy,
                        MISSING_ICON_DOT_PX,
                        MISSING_ICON_DOT_PX,
                        MISSING_ICON_DOT_PX * 0.5,
                        MISSING_ICON_DOT_RGBA,
                    );
                }
            }

            glBindTexture(GL_TEXTURE_2D, 0);
            glDisable(GL_BLEND);
        }
    }
}
