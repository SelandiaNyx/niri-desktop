//! Modular GLES 3.2 UI overlay pass for `niridesk-stage --role full`'s optical rail.
//!
//! # Responsibilities
//! - Compiles [`UI_QUAD_VS`] + [`UI_ROUNDED_FILL_FS`] and [`UI_QUAD_VS`] + [`UI_SPRITE_FS`]
//!   (zero VBOs, zero `dFdx`/`dFdy`, premultiplied RGBA8 alpha blending).
//! - Maintains the single `512×512` `GL_RGBA8` `TextAtlas` GPU texture (incremental `glTexSubImage2D`
//!   uploads strictly on glyph cache misses) and a bounded `MAX_ICON_CACHE_SLOTS` (`16`) map of
//!   HiDPI SNI tray icon textures (premultiplied once on upload to eliminate dark fringes).
//! - Renders [`RailSceneLayout`]'s rounded fills, axis-aware level gauges, HiDPI tray icons, and
//!   Pango/Cairo LRU text labels onto the currently bound rail EGL surface.
//!
//! # Non-Responsibilities
//! - Does NOT own wallpaper blits, Dual-Kawase blur, PBO readbacks, or Wayland surfaces.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};

use crate::ffi::gles::*;
use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH, TextAtlas};
use crate::rail::{
    MAX_ICON_CACHE_SLOTS, RailMeterAxis, RailSceneLayout, RailTextAlign, TrayIconCache,
};
use crate::shaders::{UI_QUAD_VS, UI_ROUNDED_FILL_FS, UI_SPRITE_FS};

struct FillLocs {
    u_rect: GLint,
    u_uv_rect: GLint,
    u_resolution: GLint,
    u_size: GLint,
    u_radius: GLint,
    u_color: GLint,
}

struct SpriteLocs {
    u_rect: GLint,
    u_uv_rect: GLint,
    u_resolution: GLint,
    u_tex: GLint,
    u_alpha: GLint,
}

struct IconGpuSlot {
    tex: GLuint,
    last_used: u64,
}

/// Self-contained GLES 3.2 UI overlay renderer for the Stage optical rail.
pub struct RailUiOverlayPass {
    fill_prog: GLuint,
    fill_locs: FillLocs,
    sprite_prog: GLuint,
    sprite_locs: SpriteLocs,
    text_atlas_tex: GLuint,
    icon_textures: HashMap<u64, IconGpuSlot>,
    icon_clock: u64,
}

impl RailUiOverlayPass {
    /// Compile UI overlay shaders and allocate the `512×512` RGBA8 text atlas texture.
    ///
    /// # Safety
    /// A valid EGL/GLES 3.0+ context must be current on the calling thread.
    pub unsafe fn new() -> Result<Self, String> {
        let fill_prog = unsafe { link_ui_program(UI_QUAD_VS, UI_ROUNDED_FILL_FS, "ui_fill")? };
        let sprite_prog = match unsafe { link_ui_program(UI_QUAD_VS, UI_SPRITE_FS, "ui_sprite") } {
            Ok(p) => p,
            Err(err) => {
                unsafe { glDeleteProgram(fill_prog) };
                return Err(err);
            }
        };

        let fill_locs = unsafe {
            FillLocs {
                u_rect: loc(fill_prog, c"u_rect"),
                u_uv_rect: loc(fill_prog, c"u_uv_rect"),
                u_resolution: loc(fill_prog, c"u_resolution"),
                u_size: loc(fill_prog, c"u_size"),
                u_radius: loc(fill_prog, c"u_radius"),
                u_color: loc(fill_prog, c"u_color"),
            }
        };
        let sprite_locs = unsafe {
            SpriteLocs {
                u_rect: loc(sprite_prog, c"u_rect"),
                u_uv_rect: loc(sprite_prog, c"u_uv_rect"),
                u_resolution: loc(sprite_prog, c"u_resolution"),
                u_tex: loc(sprite_prog, c"u_tex"),
                u_alpha: loc(sprite_prog, c"u_alpha"),
            }
        };

        let mut text_atlas_tex: GLuint = 0;
        let zeros = vec![0_u8; (ATLAS_WIDTH * ATLAS_HEIGHT * 4) as usize];
        // SAFETY: Valid current GLES context; allocating 1.0 MiB RGBA8 text atlas texture.
        unsafe {
            glGenTextures(1, &mut text_atlas_tex);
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
                ATLAS_WIDTH as GLsizei,
                ATLAS_HEIGHT as GLsizei,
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
        let log_w = scene.geometry.surface_width.max(1) as f32;
        let log_h = scene.geometry.surface_height.max(1) as f32;
        let scale = f32::from(text_atlas.scale_120().max(60) as u16) / 120.0;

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
        if clear_atlas || !uploads.is_empty() {
            unsafe {
                glBindTexture(GL_TEXTURE_2D, self.text_atlas_tex);
                glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
                if clear_atlas {
                    let zeros = vec![0_u8; (ATLAS_WIDTH * ATLAS_HEIGHT * 4) as usize];
                    glTexSubImage2D(
                        GL_TEXTURE_2D,
                        0,
                        0,
                        0,
                        ATLAS_WIDTH as GLsizei,
                        ATLAS_HEIGHT as GLsizei,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        zeros.as_ptr().cast::<c_void>(),
                    );
                }
                for rect in &uploads {
                    if rect.x + rect.width <= ATLAS_WIDTH && rect.y + rect.height <= ATLAS_HEIGHT {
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
            // Premultiply straight RGBA8 once at upload time for clean halo-free alpha blending.
            for px in rgba.as_chunks_mut::<4>().0 {
                let a = u16::from(px[3]);
                px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
                px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
                px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
            }
            unsafe {
                self.upload_icon_texture(icon_hash, w, h, &rgba);
            }
        }

        // 4. Draw rounded fills, axis-aware level gauges, HiDPI tray icons, and crisp text labels.
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(0, 0, phys_w.max(1), phys_h.max(1));
            glEnable(GL_BLEND);
            // Premultiplied-alpha Porter-Duff OVER compositing over Wayland ARGB surface.
            glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
            glBindVertexArray(vao);

            // 4a. Solid/translucent rounded UI rects + axis-aware level gauges.
            glUseProgram(self.fill_prog);
            glUniform2f(self.fill_locs.u_resolution, log_w, log_h);
            glUniform4f(self.fill_locs.u_uv_rect, 0.0, 0.0, 1.0, 1.0);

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
                let f = meter.fill_fraction.clamp(0.0, 1.0);
                if f > 0.0 {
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
            glUniform2f(self.sprite_locs.u_resolution, log_w, log_h);
            glUniform1i(self.sprite_locs.u_tex, 0);
            glUniform1f(self.sprite_locs.u_alpha, 1.0);
            glActiveTexture(GL_TEXTURE0);

            let mut missing_icon_rects = Vec::new();
            for icon in &scene.icons {
                if let Some(slot) = self.icon_textures.get_mut(&icon.icon_hash) {
                    self.icon_clock = self.icon_clock.saturating_add(1);
                    slot.last_used = self.icon_clock;
                    glBindTexture(GL_TEXTURE_2D, slot.tex);
                    glUniform4f(
                        self.sprite_locs.u_rect,
                        icon.rect.x as f32,
                        icon.rect.y as f32,
                        icon.rect.width as f32,
                        icon.rect.height as f32,
                    );
                    glUniform4f(self.sprite_locs.u_uv_rect, 0.0, 0.0, 1.0, 1.0);
                    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
                } else {
                    missing_icon_rects.push(icon.rect);
                }
            }

            // 4c. Aligned Pango/Cairo LRU text sprites from single `512×512` atlas bind.
            glBindTexture(GL_TEXTURE_2D, self.text_atlas_tex);
            for (slot_rect, align, entry) in resolved_texts {
                let draw_w = (entry.width as f32 / scale).min(slot_rect.width as f32);
                let draw_h = (entry.height as f32 / scale).min(slot_rect.height as f32);
                let dx = match align {
                    RailTextAlign::Left => slot_rect.x as f32,
                    RailTextAlign::Center => {
                        slot_rect.x as f32 + (slot_rect.width as f32 - draw_w) * 0.5
                    }
                    RailTextAlign::Right => slot_rect.x as f32 + (slot_rect.width as f32 - draw_w),
                };
                let dy = slot_rect.y as f32 + (slot_rect.height as f32 - draw_h) * 0.5;
                glUniform4f(self.sprite_locs.u_rect, dx, dy, draw_w, draw_h);
                glUniform4f(
                    self.sprite_locs.u_uv_rect,
                    entry.u0,
                    entry.v0,
                    entry.u1,
                    entry.v1,
                );
                glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
            }

            // Draw subtle placeholder dot for any icon whose HiDPI upload is briefly in-flight.
            if !missing_icon_rects.is_empty() {
                glUseProgram(self.fill_prog);
                glUniform2f(self.fill_locs.u_resolution, log_w, log_h);
                for r in missing_icon_rects {
                    let d = 5.0_f32;
                    let dx = r.x as f32 + (r.width as f32 - d) * 0.5;
                    let dy = r.y as f32 + (r.height as f32 - d) * 0.5;
                    self.draw_fill_rect(dx, dy, d, d, 2.5, [0.65, 0.72, 0.76, 0.32]);
                }
            }

            glBindTexture(GL_TEXTURE_2D, 0);
            glDisable(GL_BLEND);
        }
    }

    unsafe fn draw_fill_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, rgba: [f32; 4]) {
        if w <= 0.0 || h <= 0.0 || rgba[3] <= 0.001 {
            return;
        }
        unsafe {
            glUniform4f(self.fill_locs.u_rect, x, y, w, h);
            glUniform2f(self.fill_locs.u_size, w, h);
            glUniform1f(self.fill_locs.u_radius, radius);
            glUniform4f(self.fill_locs.u_color, rgba[0], rgba[1], rgba[2], rgba[3]);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }
    }

    unsafe fn upload_icon_texture(&mut self, icon_hash: u64, w: u16, h: u16, premul_rgba: &[u8]) {
        self.icon_clock = self.icon_clock.saturating_add(1);
        let tex = if let Some(slot) = self.icon_textures.get_mut(&icon_hash) {
            slot.last_used = self.icon_clock;
            slot.tex
        } else {
            if self.icon_textures.len() >= MAX_ICON_CACHE_SLOTS
                && let Some((&oldest_hash, _)) = self
                    .icon_textures
                    .iter()
                    .min_by_key(|(_, slot)| slot.last_used)
                && let Some(evicted) = self.icon_textures.remove(&oldest_hash)
            {
                unsafe { glDeleteTextures(1, &evicted.tex) };
            }
            let mut new_tex: GLuint = 0;
            unsafe {
                glGenTextures(1, &mut new_tex);
                glBindTexture(GL_TEXTURE_2D, new_tex);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
            self.icon_textures.insert(
                icon_hash,
                IconGpuSlot {
                    tex: new_tex,
                    last_used: self.icon_clock,
                },
            );
            new_tex
        };

        unsafe {
            glBindTexture(GL_TEXTURE_2D, tex);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                GLsizei::from(w),
                GLsizei::from(h),
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                premul_rgba.as_ptr().cast::<c_void>(),
            );
            glBindTexture(GL_TEXTURE_2D, 0);
        }
    }
}

impl Drop for RailUiOverlayPass {
    fn drop(&mut self) {
        // SAFETY: Parent `StageEglContext` outlives `StageGpuPipeline` and this overlay pass.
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

unsafe fn loc(program: GLuint, name: &CStr) -> GLint {
    unsafe { glGetUniformLocation(program, name.as_ptr()) }
}

unsafe fn compile_ui_shader(stage: GLenum, src: &str, label: &str) -> Result<GLuint, String> {
    let c_src = CString::new(src).map_err(|_| format!("NUL byte in shader '{label}'"))?;
    let shader = unsafe { glCreateShader(stage) };
    if shader == 0 {
        return Err(format!("glCreateShader failed for '{label}'"));
    }
    let ptr = c_src.as_ptr();
    unsafe {
        glShaderSource(shader, 1, &ptr, std::ptr::null());
        glCompileShader(shader);
    }
    let mut ok: GLint = 0;
    unsafe { glGetShaderiv(shader, GL_COMPILE_STATUS, &mut ok) };
    if ok == 0 {
        let mut len: GLint = 0;
        unsafe { glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &mut len) };
        let mut buf = vec![0u8; len.max(1) as usize];
        let mut written: GLsizei = 0;
        unsafe {
            glGetShaderInfoLog(
                shader,
                buf.len() as GLsizei,
                &mut written,
                buf.as_mut_ptr().cast(),
            );
            glDeleteShader(shader);
        }
        let msg = String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned();
        return Err(format!("UI shader '{label}' compile failed: {msg}"));
    }
    Ok(shader)
}

unsafe fn link_ui_program(vs_src: &str, fs_src: &str, label: &str) -> Result<GLuint, String> {
    let vs = unsafe { compile_ui_shader(GL_VERTEX_SHADER, vs_src, &format!("{label}_vs"))? };
    let fs = match unsafe { compile_ui_shader(GL_FRAGMENT_SHADER, fs_src, &format!("{label}_fs")) }
    {
        Ok(s) => s,
        Err(err) => {
            unsafe { glDeleteShader(vs) };
            return Err(err);
        }
    };
    let prog = unsafe { glCreateProgram() };
    if prog == 0 {
        unsafe {
            glDeleteShader(vs);
            glDeleteShader(fs);
        }
        return Err(format!("glCreateProgram failed for '{label}'"));
    }
    unsafe {
        glAttachShader(prog, vs);
        glAttachShader(prog, fs);
        glLinkProgram(prog);
        glDeleteShader(vs);
        glDeleteShader(fs);
    }
    let mut ok: GLint = 0;
    unsafe { glGetProgramiv(prog, GL_LINK_STATUS, &mut ok) };
    if ok == 0 {
        let mut len: GLint = 0;
        unsafe { glGetProgramiv(prog, GL_INFO_LOG_LENGTH, &mut len) };
        let mut buf = vec![0u8; len.max(1) as usize];
        let mut written: GLsizei = 0;
        unsafe {
            glGetProgramInfoLog(
                prog,
                buf.len() as GLsizei,
                &mut written,
                buf.as_mut_ptr().cast(),
            );
            glDeleteProgram(prog);
        }
        let msg = String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned();
        return Err(format!("UI program '{label}' link failed: {msg}"));
    }
    Ok(prog)
}
