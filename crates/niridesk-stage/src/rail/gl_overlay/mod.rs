//! Modular GLES 3.2 UI overlay pass for `niridesk-stage --role full`'s optical rail.
//!
//! # Responsibilities
//! - Compiles [`UI_QUAD_VS`] + [`UI_ROUNDED_FILL_FS`] and [`UI_QUAD_VS`] + [`UI_SPRITE_FS`]
//!   (zero VBOs, zero `dFdx`/`dFdy`, premultiplied RGBA8 alpha blending).
//! - Maintains the single `512×512` `GL_RGBA8` `TextAtlas` GPU texture (incremental `glTexSubImage2D`
//!   uploads strictly on glyph cache misses) and a bounded `MAX_ICON_CACHE_SLOTS` map of
//!   HiDPI SNI tray icon textures (premultiplied once on upload to eliminate dark fringes).
//! - Renders [`RailSceneLayout`](crate::rail::RailSceneLayout)'s rounded fills, axis-aware level
//!   gauges, HiDPI tray icons, and Pango/Cairo LRU text labels onto the currently bound rail EGL
//!   surface.
//!
//! # Submodules
//! - [`shader`]: GLSL ES shader compilation, program linking, and uniform location lookup.
//! - [`textures`]: Bounded LRU HiDPI tray icon GPU texture cache and `glTexImage2D` uploads.
//! - [`render`]: Frame-level delta upload and rounded-rect / meter / icon / text draw passes.
//! - [`validate`]: Pure safe bounds, overflow, finite-float, premultiply, and LRU helpers.
//! - `tests`: Unit tests covering validation, sanitization, and cache-bound invariants.
//!
//! # Non-Responsibilities
//! - Does NOT own wallpaper blits, Dual-Kawase blur, PBO readbacks, or Wayland surfaces.
//! - Zero GTK/GDK/Pixbuf/Cairo/Pango/MPV/tokio static dependencies; preserves Idle 0 FPS.

mod render;
mod shader;
mod text_pages;
mod textures;
mod validate;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ffi::c_void;

use crate::ffi::gles::*;
use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH};
use crate::rail::MAX_ICON_CACHE_SLOTS;
use crate::shaders::{UI_QUAD_VS, UI_ROUNDED_FILL_FS, UI_SPRITE_FS};

use self::shader::{link_ui_program, loc};
use self::validate::{checked_atlas_alloc_bytes, sanitize_fill_rect};

pub(super) struct FillLocs {
    pub(super) u_rect: GLint,
    pub(super) u_uv_rect: GLint,
    pub(super) u_resolution: GLint,
    pub(super) u_size: GLint,
    pub(super) u_radius: GLint,
    pub(super) u_color: GLint,
}

pub(super) struct SpriteLocs {
    pub(super) u_rect: GLint,
    pub(super) u_uv_rect: GLint,
    pub(super) u_resolution: GLint,
    pub(super) u_tex: GLint,
    pub(super) u_alpha: GLint,
}

pub(super) struct IconGpuSlot {
    pub(super) tex: GLuint,
    pub(super) last_used: u64,
}

/// Self-contained GLES 3.2 UI overlay renderer for the Stage optical rail.
pub struct RailUiOverlayPass {
    pub(super) fill_prog: GLuint,
    pub(super) fill_locs: FillLocs,
    pub(super) sprite_prog: GLuint,
    pub(super) sprite_locs: SpriteLocs,
    pub(super) text_atlas_tex: GLuint,
    pub(super) icon_textures: HashMap<u64, IconGpuSlot>,
    pub(super) icon_clock: u64,
}

impl RailUiOverlayPass {
    /// Compile UI overlay shaders and allocate the `512×512` RGBA8 text atlas texture.
    ///
    /// # Safety
    /// A valid EGL/GLES 3.0+ context must be current on the calling thread.
    pub unsafe fn new() -> Result<Self, String> {
        let atlas_bytes = checked_atlas_alloc_bytes()
            .ok_or_else(|| "text atlas byte size overflow".to_string())?;
        let atlas_w = GLsizei::try_from(ATLAS_WIDTH)
            .map_err(|_| "text atlas width exceeds GLsizei".to_string())?;
        let atlas_h = GLsizei::try_from(ATLAS_HEIGHT)
            .map_err(|_| "text atlas height exceeds GLsizei".to_string())?;

        // SAFETY: Caller guarantees a valid current GLES 3.0+ context.
        let fill_prog = unsafe { link_ui_program(UI_QUAD_VS, UI_ROUNDED_FILL_FS, "ui_fill")? };
        // SAFETY: Valid current GLES context.
        let sprite_prog = match unsafe { link_ui_program(UI_QUAD_VS, UI_SPRITE_FS, "ui_sprite") } {
            Ok(p) => p,
            Err(err) => {
                // SAFETY: Releasing `fill_prog` created above on link failure.
                unsafe { glDeleteProgram(fill_prog) };
                return Err(err);
            }
        };

        // SAFETY: Both programs are linked and valid; static NUL-terminated uniform names.
        let (fill_locs, sprite_locs) = unsafe {
            (
                FillLocs {
                    u_rect: loc(fill_prog, c"u_rect"),
                    u_uv_rect: loc(fill_prog, c"u_uv_rect"),
                    u_resolution: loc(fill_prog, c"u_resolution"),
                    u_size: loc(fill_prog, c"u_size"),
                    u_radius: loc(fill_prog, c"u_radius"),
                    u_color: loc(fill_prog, c"u_color"),
                },
                SpriteLocs {
                    u_rect: loc(sprite_prog, c"u_rect"),
                    u_uv_rect: loc(sprite_prog, c"u_uv_rect"),
                    u_resolution: loc(sprite_prog, c"u_resolution"),
                    u_tex: loc(sprite_prog, c"u_tex"),
                    u_alpha: loc(sprite_prog, c"u_alpha"),
                },
            )
        };

        let mut text_atlas_tex: GLuint = 0;
        let zeros = vec![0_u8; atlas_bytes];
        // SAFETY: Valid current GLES context; allocating checked RGBA8 text atlas texture.
        // Guards against `text_atlas_tex == 0` and frees both linked programs on allocation failure.
        unsafe {
            glGenTextures(1, &mut text_atlas_tex);
            if text_atlas_tex == 0 {
                glDeleteProgram(fill_prog);
                glDeleteProgram(sprite_prog);
                return Err("glGenTextures failed for text atlas".to_string());
            }
            glBindTexture(GL_TEXTURE_2D, text_atlas_tex);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                atlas_w,
                atlas_h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                zeros.as_ptr().cast::<c_void>(),
            );
            glBindTexture(GL_TEXTURE_2D, 0);
        }

        Ok(Self {
            fill_prog,
            fill_locs,
            sprite_prog,
            sprite_locs,
            text_atlas_tex,
            icon_textures: HashMap::with_capacity(MAX_ICON_CACHE_SLOTS),
            icon_clock: 0,
        })
    }

    /// Draw one rounded rectangle primitive using the currently bound fill shader and VAO.
    ///
    /// Rejects non-finite geometry, radius, or color values and skips degenerate/transparent rects.
    ///
    /// # Safety
    /// Caller must have `self.fill_prog` active, a valid VAO bound, and the target GLES context current.
    pub(super) unsafe fn draw_fill_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        rgba: [f32; 4],
    ) {
        let Some((rect, safe_radius, safe_rgba)) = sanitize_fill_rect(x, y, w, h, radius, rgba)
        else {
            return;
        };
        // SAFETY: Caller ensures `self.fill_prog` and a valid VAO are bound on the current context.
        // Only writes uniform locations reported valid (`>= 0`).
        unsafe {
            if self.fill_locs.u_rect >= 0 {
                glUniform4f(self.fill_locs.u_rect, rect[0], rect[1], rect[2], rect[3]);
            }
            if self.fill_locs.u_size >= 0 {
                glUniform2f(self.fill_locs.u_size, rect[2], rect[3]);
            }
            if self.fill_locs.u_radius >= 0 {
                glUniform1f(self.fill_locs.u_radius, safe_radius);
            }
            if self.fill_locs.u_color >= 0 {
                glUniform4f(
                    self.fill_locs.u_color,
                    safe_rgba[0],
                    safe_rgba[1],
                    safe_rgba[2],
                    safe_rgba[3],
                );
            }
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }
    }
}

impl Drop for RailUiOverlayPass {
    fn drop(&mut self) {
        // SAFETY: Parent `StageEglContext` outlives `StageGpuPipeline` and this overlay pass.
        // Every texture and program handle is checked non-zero before deletion.
        unsafe {
            for slot in self.icon_textures.values() {
                if slot.tex != 0 {
                    glDeleteTextures(1, &slot.tex);
                }
            }
            self.icon_textures.clear();
            if self.text_atlas_tex != 0 {
                glDeleteTextures(1, &self.text_atlas_tex);
            }
            if self.fill_prog != 0 {
                glDeleteProgram(self.fill_prog);
            }
            if self.sprite_prog != 0 {
                glDeleteProgram(self.sprite_prog);
            }
        }
    }
}
