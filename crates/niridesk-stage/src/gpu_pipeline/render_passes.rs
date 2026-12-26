//! On-screen surface render passes for [`StageGpuPipeline`]: static wallpaper background,
//! Squircle Snell bevel optical rail, and Milestone 3 UI overlay pass.
//!
//! # Responsibilities
//! - Draws the opaque aspect-adapted static wallpaper onto the bound background surface.
//! - Uploads the exact 256-byte `std140` [`ThemeUniformBlock`] and renders the optical rail SDF.
//! - Delegates rounded fills, gauges, HiDPI tray icons, and text atlas drawing to
//!   [`RailUiOverlayPass`](crate::rail::RailUiOverlayPass).
//!
//! # Non-Responsibilities
//! - Does NOT allocate shaders/FBOs, upload wallpapers, or poll PBO fences.

use std::ffi::c_void;

use niridesk_design::{ResolvedTheme, ThemeUniformBlock};

use crate::ffi::gles::{
    GL_BLEND, GL_COLOR_BUFFER_BIT, GL_DEPTH_TEST, GL_FRAMEBUFFER, GL_SCISSOR_TEST, GL_STENCIL_TEST,
    GL_TEXTURE_2D, GL_TEXTURE0, GL_TEXTURE1, GL_TRIANGLE_STRIP, GL_UNIFORM_BUFFER, GLsizeiptr,
    glActiveTexture, glBindBuffer, glBindBufferBase, glBindFramebuffer, glBindTexture,
    glBindVertexArray, glBufferSubData, glClear, glClearColor, glDisable, glDrawArrays,
    glUniform1f, glUniform1fv, glUniform1i, glUniform2f, glUniform3f, glUniform4fv, glUseProgram,
    glViewport,
};
use crate::ffi::text_atlas::TextAtlas;
use crate::layout::StageSurfaceGeometry;
use crate::rail::{RailSceneLayout, TrayIconCache};

use super::{MAX_PILLS, StageGpuPipeline, THEME_UBO_BYTES};

impl StageGpuPipeline {
    /// Render the opaque aspect-adapted static wallpaper onto the currently bound background surface.
    pub fn render_background_surface(&self, phys_w: i32, phys_h: i32, _theme: &ResolvedTheme) {
        let bg_rgb = self.display.bg_color_rgb_f32();
        let blur_tex = self.blur_out.as_ref().map_or(self.wallpaper_tex, |t| t.tex);
        // SAFETY: Caller made the background `StageWindowSurface` current.
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(0, 0, phys_w.max(1), phys_h.max(1));
            glDisable(GL_BLEND);
            glDisable(GL_DEPTH_TEST);
            glDisable(GL_STENCIL_TEST);
            glDisable(GL_SCISSOR_TEST);
            glClearColor(bg_rgb[0], bg_rgb[1], bg_rgb[2], 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            glBindVertexArray(self.vao);
            glUseProgram(self.wallpaper_prog);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, self.wallpaper_tex);
            glUniform1i(self.wallpaper_locs.u_tex, 0);
            glActiveTexture(GL_TEXTURE1);
            glBindTexture(GL_TEXTURE_2D, blur_tex);
            glUniform1i(self.wallpaper_locs.u_blur_tex, 1);
            glUniform2f(
                self.wallpaper_locs.u_img_size,
                self.wallpaper_w as f32,
                self.wallpaper_h as f32,
            );
            glUniform2f(
                self.wallpaper_locs.u_view_size,
                phys_w.max(1) as f32,
                phys_h.max(1) as f32,
            );
            glUniform1i(
                self.wallpaper_locs.u_fit_mode,
                self.display.fit_mode.as_shader_int(),
            );
            glUniform2f(
                self.wallpaper_locs.u_align,
                self.display.align_x as f32,
                self.display.align_y as f32,
            );
            glUniform1f(self.wallpaper_locs.u_zoom, self.display.zoom as f32);
            glUniform3f(
                self.wallpaper_locs.u_bg_color,
                bg_rgb[0],
                bg_rgb[1],
                bg_rgb[2],
            );
            glUniform1i(
                self.wallpaper_locs.u_blur_backdrop,
                i32::from(self.display.blur_backdrop && self.blur_out.is_some()),
            );
            glUniform1f(self.wallpaper_locs.u_flip_y, 1.0);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
            glActiveTexture(GL_TEXTURE0);
        }
    }

    /// Render the single tight-edge optical Rail surface onto the currently bound rail surface.
    ///
    /// Uploads the exact 256-byte `std140` [`ThemeUniformBlock`] (with mandatory `adaptive_fade`
    /// applied to both Snell refraction and Fresnel strength) and aligns corner radius to match
    /// `layout`'s stepped scanline squircle blur region.
    // Explicit per-frame physical dims, layout, theme, optics, cursor, and 32-band FFT inputs.
    #[allow(clippy::too_many_arguments)]
    pub fn render_rail_surface(
        &mut self,
        phys_w: i32,
        phys_h: i32,
        layout: &StageSurfaceGeometry,
        theme: &ResolvedTheme,
        adaptive_fade: f32,
        smin_k: f32,
        cursor_xy: [f32; 2],
        fft32: &[f32; 32],
    ) -> ThemeUniformBlock {
        let mut block = ThemeUniformBlock::from_resolved_theme(
            theme,
            self.last_edge_luma_p95_ubo,
            adaptive_fade,
        );
        if let Some(first_pill) = layout.pills.first()
            && first_pill.radius_px.is_finite()
        {
            // Keep GLSL SDF corner radius pixel-identical to the squircle `wl_region` blur mask.
            block.geometry_params[2] = first_pill.radius_px.max(0.0);
        }
        let ubo_bytes = block.to_std140_bytes();

        self.last_adaptive_fade = block.adaptive_fade();
        self.last_effective_refraction_px = block.effective_refraction_px();
        self.last_fresnel_strength = block.fresnel_strength();

        let mut pills_packed = [0.0_f32; MAX_PILLS * 4];
        let pill_count = layout.pills.len().min(MAX_PILLS);
        for (i, pill) in layout.pills.iter().take(MAX_PILLS).enumerate() {
            let hx = pill.rect.width as f32 * 0.5;
            let hy = pill.rect.height as f32 * 0.5;
            let cx = pill.rect.x as f32 + hx;
            let cy = pill.rect.y as f32 + hy;
            let base = i * 4;
            pills_packed[base] = cx;
            pills_packed[base + 1] = cy;
            pills_packed[base + 2] = hx;
            pills_packed[base + 3] = hy;
        }

        let safe_smin_k = if smin_k.is_finite() {
            smin_k.max(0.0)
        } else {
            0.0
        };
        let safe_cursor_x = if cursor_xy[0].is_finite() {
            cursor_xy[0]
        } else {
            -10_000.0
        };
        let safe_cursor_y = if cursor_xy[1].is_finite() {
            cursor_xy[1]
        } else {
            -10_000.0
        };
        let safe_fft32: [f32; 32] = std::array::from_fn(|i| {
            let v = fft32[i];
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        });

        let blur_tex = self.blur_out.as_ref().map_or(self.wallpaper_tex, |t| t.tex);
        let Some(rail_locs) = self.rail_locs.as_ref() else {
            return block;
        };

        // SAFETY: Caller made the rail `StageWindowSurface` current; UBO and shader handles valid.
        unsafe {
            glBindBuffer(GL_UNIFORM_BUFFER, self.theme_ubo);
            glBufferSubData(
                GL_UNIFORM_BUFFER,
                0,
                THEME_UBO_BYTES as GLsizeiptr,
                ubo_bytes.as_ptr().cast::<c_void>(),
            );
            glBindBufferBase(GL_UNIFORM_BUFFER, 0, self.theme_ubo);

            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(0, 0, phys_w.max(1), phys_h.max(1));
            glDisable(GL_BLEND);
            glDisable(GL_DEPTH_TEST);
            glDisable(GL_STENCIL_TEST);
            glDisable(GL_SCISSOR_TEST);
            glClearColor(0.0, 0.0, 0.0, 0.0);
            glClear(GL_COLOR_BUFFER_BIT);

            glBindVertexArray(self.vao);
            glUseProgram(self.rail_prog);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, blur_tex);
            glUniform1i(rail_locs.u_blur_tex, 0);
            if rail_locs.u_pills >= 0 {
                glUniform4fv(rail_locs.u_pills, MAX_PILLS as i32, pills_packed.as_ptr());
            }
            if rail_locs.u_pill_count >= 0 {
                glUniform1i(rail_locs.u_pill_count, pill_count as i32);
            }
            if rail_locs.u_smin_k >= 0 {
                glUniform1f(rail_locs.u_smin_k, safe_smin_k);
            }
            if rail_locs.u_cursor >= 0 {
                glUniform2f(rail_locs.u_cursor, safe_cursor_x, safe_cursor_y);
            }
            if rail_locs.u_fft >= 0 {
                glUniform1fv(rail_locs.u_fft, 32, safe_fft32.as_ptr());
            }
            if rail_locs.u_resolution >= 0 {
                glUniform2f(
                    rail_locs.u_resolution,
                    layout.surface_width.max(1) as f32,
                    layout.surface_height.max(1) as f32,
                );
            }
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }

        block
    }

    /// Render the Milestone 3 optical rail UI overlay (rounded fills, axis-aware level gauges,
    /// hash-cached HiDPI tray icons, and Pango/Cairo LRU text atlas) on top of the optical rail.
    pub fn render_rail_ui_overlay(
        &mut self,
        phys_w: i32,
        phys_h: i32,
        scene: &RailSceneLayout,
        text_atlas: &mut TextAtlas,
        tray_icons: &mut TrayIconCache,
    ) {
        if let Some(overlay) = self.rail_ui_overlay.as_mut() {
            // SAFETY: Caller has the rail EGL surface current and `self.vao` is live.
            unsafe {
                overlay.render_overlay(self.vao, phys_w, phys_h, scene, text_atlas, tray_icons);
            }
        }
    }
}
