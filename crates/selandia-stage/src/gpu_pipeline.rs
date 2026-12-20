//! Single-`EGLContext` OpenGL ES 3.2 optical glass rendering pipeline for `selandia-stage`.
//!
//! # Responsibilities
//! - Compiles and links the 4 GLSL ES 3.20 programs from [`crate::shaders`]:
//!   `WALLPAPER_COVER_FS`, `DUAL_KAWASE_DOWN_FS`, `DUAL_KAWASE_UP_FS`, and `RAIL_OPTICAL_STAGE_FS`.
//! - Uploads static wallpapers (`glTexImage2D`, `GL_RGBA8`, linear clamp) and **immediately drops**
//!   the CPU [`DecodedRgbaImage`] (zero retained CPU pixel buffer or `prev_target`!).
//! - Executes the 1/4-resolution Dual-Kawase blur pyramid (`bg/4 -> /8 -> /16 -> /8 -> /4`) into
//!   an offscreen `blur_tex` FBO used for Snell bevel refraction.
//! - Runs a `64×36` linear blit (`glBlitFramebuffer`) + **double-buffered async PBO**
//!   (`GL_PIXEL_PACK_BUFFER` + `glFenceSync` + `glClientWaitSync(timeout=0)`) with **STRICTLY
//!   ZERO `glFinish()`**, feeding [`extract_color_field_from_rgba`] and [`ColorFieldDamper`].
//! - Uploads the exact 256-byte `std140` [`ThemeUniformBlock`] to UBO binding `0`, enforcing
//!   mandatory `adaptive_fade` attenuation on refraction & Fresnel (locked Constraint #3).
//!
//! # Non-Responsibilities
//! - Does NOT create EGL contexts, Wayland surfaces, or run CPU `tiny-skia` rendering.
//! - Never calls `glFinish()`.
//!
//! # Safety & Invariants
//! - Must be created, invoked, and dropped strictly while its parent
//!   [`StageEglContext`](crate::egl_device::StageEglContext) is valid and current on the thread.

use std::ffi::{CStr, CString, c_void};

use selandia_design::color_field::{
    ColorFieldDamper, ColorFieldDampingConfig, SAMPLE_HEIGHT, SAMPLE_WIDTH,
    extract_color_field_from_rgba,
};
use selandia_design::{ResolvedTheme, ThemeUniformBlock};

use crate::ffi::gles::{
    GL_ALREADY_SIGNALED, GL_BLEND, GL_CLAMP_TO_EDGE, GL_COLOR_ATTACHMENT0, GL_COLOR_BUFFER_BIT,
    GL_COMPILE_STATUS, GL_CONDITION_SATISFIED, GL_DEPTH_TEST, GL_DRAW_FRAMEBUFFER, GL_DYNAMIC_DRAW,
    GL_FRAGMENT_SHADER, GL_FRAMEBUFFER, GL_FRAMEBUFFER_COMPLETE, GL_INFO_LOG_LENGTH,
    GL_INVALID_INDEX, GL_LINEAR, GL_LINK_STATUS, GL_MAP_READ_BIT, GL_NO_ERROR,
    GL_PACK_ALIGNMENT, GL_PIXEL_PACK_BUFFER, GL_READ_FRAMEBUFFER, GL_RGBA, GL_RGBA8,
    GL_SCISSOR_TEST, GL_STENCIL_TEST, GL_STREAM_READ, GL_SYNC_FLUSH_COMMANDS_BIT,
    GL_SYNC_GPU_COMMANDS_COMPLETE, GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER,
    GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T, GL_TEXTURE0, GL_TRIANGLE_STRIP, GL_TRUE,
    GL_UNIFORM_BUFFER, GL_UNPACK_ALIGNMENT, GL_UNSIGNED_BYTE, GL_VERTEX_SHADER, GLenum, GLint,
    GLsizeiptr, GLsync, GLuint, glActiveTexture, glAttachShader, glBindBuffer, glBindBufferBase,
    glBindFramebuffer, glBindTexture, glBindVertexArray, glBlitFramebuffer, glBufferData,
    glBufferSubData, glCheckFramebufferStatus, glClear, glClearColor, glClientWaitSync,
    glCompileShader, glCreateProgram, glCreateShader, glDeleteBuffers, glDeleteFramebuffers,
    glDeleteProgram, glDeleteShader, glDeleteSync, glDeleteTextures, glDeleteVertexArrays,
    glDisable, glDrawArrays, glFenceSync, glFramebufferTexture2D, glGenBuffers, glGenFramebuffers,
    glGenTextures, glGenVertexArrays, glGetError, glGetProgramInfoLog, glGetProgramiv,
    glGetShaderInfoLog, glGetShaderiv, glGetUniformBlockIndex, glGetUniformLocation, glLinkProgram,
    glMapBufferRange, glPixelStorei, glReadPixels, glShaderSource, glTexImage2D, glTexParameteri,
    glUniform1f, glUniform1fv, glUniform1i, glUniform2f, glUniform4fv, glUniformBlockBinding,
    glUnmapBuffer, glUseProgram, glViewport,
};
use crate::ffi::image_io::DecodedRgbaImage;
use crate::layout::StageSurfaceGeometry;
use crate::shaders::{
    DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS,
    WALLPAPER_COVER_FS,
};

const COLOR_FIELD_BYTES: usize = SAMPLE_WIDTH * SAMPLE_HEIGHT * 4;
const THEME_UBO_BYTES: usize = 256;
const MAX_PILLS: usize = 6;
const PBO_SLOTS: usize = 2;

struct OffscreenTarget {
    fbo: GLuint,
    tex: GLuint,
    width: i32,
    height: i32,
}

impl OffscreenTarget {
    /// Allocate an `RGBA8` linear-clamped FBO texture pair.
    ///
    /// # Safety
    /// Requires a current GLES 3.0+ context on this thread.
    unsafe fn new(width: i32, height: i32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        let mut tex: GLuint = 0;
        let mut fbo: GLuint = 0;
        // SAFETY: Valid current GLES context; single texture + FBO handle allocated.
        unsafe {
            glGenTextures(1, &mut tex);
            glBindTexture(GL_TEXTURE_2D, tex);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            glGenFramebuffers(1, &mut fbo);
            glBindFramebuffer(GL_FRAMEBUFFER, fbo);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
            let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            if status != GL_FRAMEBUFFER_COMPLETE {
                glDeleteFramebuffers(1, &fbo);
                glDeleteTextures(1, &tex);
                return Err(format!(
                    "offscreen FBO {w}x{h} incomplete: status=0x{status:x}"
                ));
            }
        }
        Ok(Self {
            fbo,
            tex,
            width: w,
            height: h,
        })
    }

    /// Delete the FBO and its backing texture.
    ///
    /// # Safety
    /// Requires the owning GLES context to be current on this thread.
    unsafe fn destroy(&mut self) {
        unsafe {
            if self.fbo != 0 {
                glDeleteFramebuffers(1, &self.fbo);
                self.fbo = 0;
            }
            if self.tex != 0 {
                glDeleteTextures(1, &self.tex);
                self.tex = 0;
            }
        }
    }
}

struct WallpaperLocs {
    u_tex: GLint,
    u_src_size: GLint,
    u_dst_size: GLint,
    u_flip_y: GLint,
}

struct BlurLocs {
    u_tex: GLint,
    u_halfpixel: GLint,
    u_offset: GLint,
}

struct RailLocs {
    u_pills: GLint,
    u_pill_count: GLint,
    u_smin_k: GLint,
    u_cursor: GLint,
    u_fft: GLint,
    u_blur_tex: GLint,
    u_resolution: GLint,
}

/// Snapshot of runtime optical pipeline counters and last applied uniform telemetry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipelineTelemetry {
    pub pbo_readbacks_ok: u64,
    pub gl_finish_stalls: u64,
    pub last_edge_luma_p95_ubo: [f32; 4],
    pub last_mean_luma: f32,
    pub last_adaptive_fade: f32,
    pub last_effective_refraction_px: f32,
    pub last_fresnel_strength: f32,
}

/// Single-context GLES 3.2 pipeline implementing wallpaper cover, Dual-Kawase blur, async PBO
/// color-field sampling, and Squircle Snell bevel rail rendering.
pub struct StageGpuPipeline {
    vao: GLuint,
    theme_ubo: GLuint,

    wallpaper_prog: GLuint,
    wallpaper_locs: WallpaperLocs,
    blur_down_prog: GLuint,
    blur_down_locs: BlurLocs,
    blur_up_prog: GLuint,
    blur_up_locs: BlurLocs,
    rail_prog: GLuint,
    rail_locs: RailLocs,

    wallpaper_tex: GLuint,
    wallpaper_w: i32,
    wallpaper_h: i32,

    quarter_src: Option<OffscreenTarget>,
    lvl8: Option<OffscreenTarget>,
    lvl16: Option<OffscreenTarget>,
    blur_out: Option<OffscreenTarget>,
    color_field_fbo: OffscreenTarget,
    blur_dirty: bool,

    pbos: [GLuint; PBO_SLOTS],
    fences: [GLsync; PBO_SLOTS],
    pbo_in_flight: [bool; PBO_SLOTS],
    pbo_write_slot: usize,
    color_damper: ColorFieldDamper,

    pbo_readbacks_ok: u64,
    /// `[top, right, bottom, left]` matching [`ThemeUniformBlock::edge_luma_p95`].
    last_edge_luma_p95_ubo: [f32; 4],
    last_mean_luma: f32,
    last_adaptive_fade: f32,
    last_effective_refraction_px: f32,
    last_fresnel_strength: f32,
}

impl StageGpuPipeline {
    /// Compile shaders and allocate the VAO, 256-byte UBO, `64×36` color-field target, and
    /// double-buffered async PBOs on the currently bound GLES 3.2/3.0 context.
    ///
    /// # Safety
    /// A valid EGL/GLES 3.0+ context must be current on the calling thread.
    pub unsafe fn new() -> Result<Self, String> {
        let wallpaper_prog =
            unsafe { link_program(FULLSCREEN_QUAD_VS, WALLPAPER_COVER_FS, "wallpaper_cover")? };
        let blur_down_prog =
            unsafe { link_program(FULLSCREEN_QUAD_VS, DUAL_KAWASE_DOWN_FS, "dual_kawase_down")? };
        let blur_up_prog =
            unsafe { link_program(FULLSCREEN_QUAD_VS, DUAL_KAWASE_UP_FS, "dual_kawase_up")? };
        let rail_prog =
            unsafe { link_program(FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS, "rail_optical")? };

        // Bind `ThemeUniformBlock` explicitly to std140 binding point `0`.
        let ubo_idx = unsafe { glGetUniformBlockIndex(rail_prog, c"ThemeUniformBlock".as_ptr()) };
        if ubo_idx == GL_INVALID_INDEX {
            unsafe {
                glDeleteProgram(wallpaper_prog);
                glDeleteProgram(blur_down_prog);
                glDeleteProgram(blur_up_prog);
                glDeleteProgram(rail_prog);
            }
            return Err("ThemeUniformBlock missing in rail_optical shader".to_string());
        }
        unsafe { glUniformBlockBinding(rail_prog, ubo_idx, 0) };

        let wallpaper_locs = unsafe {
            WallpaperLocs {
                u_tex: uniform_loc(wallpaper_prog, c"u_tex"),
                u_src_size: uniform_loc(wallpaper_prog, c"u_src_size"),
                u_dst_size: uniform_loc(wallpaper_prog, c"u_dst_size"),
                u_flip_y: uniform_loc(wallpaper_prog, c"u_flip_y"),
            }
        };
        let blur_down_locs = unsafe {
            BlurLocs {
                u_tex: uniform_loc(blur_down_prog, c"u_tex"),
                u_halfpixel: uniform_loc(blur_down_prog, c"u_halfpixel"),
                u_offset: uniform_loc(blur_down_prog, c"u_offset"),
            }
        };
        let blur_up_locs = unsafe {
            BlurLocs {
                u_tex: uniform_loc(blur_up_prog, c"u_tex"),
                u_halfpixel: uniform_loc(blur_up_prog, c"u_halfpixel"),
                u_offset: uniform_loc(blur_up_prog, c"u_offset"),
            }
        };
        let rail_locs = unsafe {
            let mut u_pills = uniform_loc(rail_prog, c"u_pills");
            if u_pills < 0 {
                u_pills = uniform_loc(rail_prog, c"u_pills[0]");
            }
            let mut u_fft = uniform_loc(rail_prog, c"u_fft");
            if u_fft < 0 {
                u_fft = uniform_loc(rail_prog, c"u_fft[0]");
            }
            RailLocs {
                u_pills,
                u_pill_count: uniform_loc(rail_prog, c"u_pill_count"),
                u_smin_k: uniform_loc(rail_prog, c"u_smin_k"),
                u_cursor: uniform_loc(rail_prog, c"u_cursor"),
                u_fft,
                u_blur_tex: uniform_loc(rail_prog, c"u_blur_tex"),
                u_resolution: uniform_loc(rail_prog, c"u_resolution"),
            }
        };

        let mut vao: GLuint = 0;
        let mut theme_ubo: GLuint = 0;
        let mut wallpaper_tex: GLuint = 0;
        let mut pbos: [GLuint; PBO_SLOTS] = [0; PBO_SLOTS];
        let zero_ubo = [0u8; THEME_UBO_BYTES];

        // SAFETY: Valid current GLES context; allocating core pipeline handles.
        unsafe {
            glGenVertexArrays(1, &mut vao);

            glGenBuffers(1, &mut theme_ubo);
            glBindBuffer(GL_UNIFORM_BUFFER, theme_ubo);
            glBufferData(
                GL_UNIFORM_BUFFER,
                THEME_UBO_BYTES as GLsizeiptr,
                zero_ubo.as_ptr().cast::<c_void>(),
                GL_DYNAMIC_DRAW,
            );
            glBindBufferBase(GL_UNIFORM_BUFFER, 0, theme_ubo);
            glBindBuffer(GL_UNIFORM_BUFFER, 0);

            glGenBuffers(PBO_SLOTS as i32, pbos.as_mut_ptr());
            for &pbo in &pbos {
                glBindBuffer(GL_PIXEL_PACK_BUFFER, pbo);
                glBufferData(
                    GL_PIXEL_PACK_BUFFER,
                    COLOR_FIELD_BYTES as GLsizeiptr,
                    std::ptr::null(),
                    GL_STREAM_READ,
                );
            }
            glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);

            // Seed 1×1 neutral fallback texture so shaders are always safe to sample.
            glGenTextures(1, &mut wallpaper_tex);
            glBindTexture(GL_TEXTURE_2D, wallpaper_tex);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            let px: [u8; 4] = [18, 22, 28, 255];
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                1,
                1,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                px.as_ptr().cast::<c_void>(),
            );
        }

        let color_field_fbo = unsafe { OffscreenTarget::new(SAMPLE_WIDTH as i32, SAMPLE_HEIGHT as i32) }?;

        // Drain any stale init error so subsequent checks reflect live pipeline health.
        let init_err = unsafe { glGetError() };
        if init_err != GL_NO_ERROR {
            tracing::warn!(gl_err = init_err, "unexpected GL error during pipeline init");
        }

        Ok(Self {
            vao,
            theme_ubo,
            wallpaper_prog,
            wallpaper_locs,
            blur_down_prog,
            blur_down_locs,
            blur_up_prog,
            blur_up_locs,
            rail_prog,
            rail_locs,
            wallpaper_tex,
            wallpaper_w: 1,
            wallpaper_h: 1,
            quarter_src: None,
            lvl8: None,
            lvl16: None,
            blur_out: None,
            color_field_fbo,
            blur_dirty: true,
            pbos,
            fences: [std::ptr::null_mut(); PBO_SLOTS],
            pbo_in_flight: [false; PBO_SLOTS],
            pbo_write_slot: 0,
            color_damper: ColorFieldDamper::new(ColorFieldDampingConfig::default()),
            pbo_readbacks_ok: 0,
            last_edge_luma_p95_ubo: [0.12; 4],
            last_mean_luma: 0.12,
            last_adaptive_fade: 1.0,
            last_effective_refraction_px: 0.0,
            last_fresnel_strength: 0.0,
        })
    }

    /// Upload a decoded static wallpaper to the GPU and **immediately drop** the CPU pixel buffer.
    pub fn upload_wallpaper(&mut self, img: DecodedRgbaImage) -> Result<(), String> {
        let w = i32::try_from(img.width).map_err(|_| "wallpaper width overflows i32")?;
        let h = i32::try_from(img.height).map_err(|_| "wallpaper height overflows i32")?;
        let expected = (img.width as usize)
            .checked_mul(img.height as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| "wallpaper byte length overflow".to_string())?;
        if w <= 0 || h <= 0 || img.rgba.len() < expected {
            return Err("invalid wallpaper RGBA buffer dimensions".to_string());
        }

        // SAFETY: Current GLES context; `img.rgba` holds at least `w * h * 4` tightly packed bytes.
        unsafe {
            glBindTexture(GL_TEXTURE_2D, self.wallpaper_tex);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                img.rgba.as_ptr().cast::<c_void>(),
            );
        }

        self.wallpaper_w = w;
        self.wallpaper_h = h;
        self.blur_dirty = true;
        // Explicitly drop CPU pixels right here so zero duplicate CPU buffer lingers in RAM.
        drop(img);
        Ok(())
    }

    /// Ensure the 1/4-res Dual-Kawase blur pyramid (`bg/4 -> /8 -> /16 -> /8 -> /4`) matches
    /// `(bg_w, bg_h)` and blit the top-down `64×36` color-field target.
    pub fn ensure_blur_pyramid(&mut self, bg_w: i32, bg_h: i32) -> Result<(), String> {
        let w4 = (bg_w / 4).max(16);
        let h4 = (bg_h / 4).max(16);
        let w8 = (w4 / 2).max(8);
        let h8 = (h4 / 2).max(8);
        let w16 = (w8 / 2).max(4);
        let h16 = (h8 / 2).max(4);

        let needs_alloc = self
            .quarter_src
            .as_ref()
            .is_none_or(|t| t.width != w4 || t.height != h4);
        if needs_alloc {
            self.release_pyramid_targets();
            self.quarter_src = Some(unsafe { OffscreenTarget::new(w4, h4)? });
            self.lvl8 = Some(unsafe { OffscreenTarget::new(w8, h8)? });
            self.lvl16 = Some(unsafe { OffscreenTarget::new(w16, h16)? });
            self.blur_out = Some(unsafe { OffscreenTarget::new(w4, h4)? });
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
            // screen top at v_uv.y=1 matching Wayland EGL surfaces).
            glBindFramebuffer(GL_FRAMEBUFFER, q_src.fbo);
            glViewport(0, 0, q_src.width, q_src.height);
            glUseProgram(self.wallpaper_prog);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, self.wallpaper_tex);
            glUniform1i(self.wallpaper_locs.u_tex, 0);
            glUniform2f(
                self.wallpaper_locs.u_src_size,
                self.wallpaper_w as f32,
                self.wallpaper_h as f32,
            );
            glUniform2f(
                self.wallpaper_locs.u_dst_size,
                bg_w.max(1) as f32,
                bg_h.max(1) as f32,
            );
            glUniform1f(self.wallpaper_locs.u_flip_y, 1.0);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

            // Step 2: downsample quarter_src -> lvl8 -> lvl16.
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
        Ok(())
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
            if wait_res == GL_ALREADY_SIGNALED || wait_res == GL_CONDITION_SATISFIED {
                unsafe {
                    glDeleteSync(fence);
                }
                self.fences[slot] = std::ptr::null_mut();
                self.pbo_in_flight[slot] = false;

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
                        let _damped = self.color_damper.step(&frame, dt_secs);
                        // Remap `ColorFieldFrame` `[top, bottom, left, right]` to
                        // `ThemeUniformBlock` `[top, right, bottom, left]`.
                        self.last_edge_luma_p95_ubo = [
                            frame.edge_luma_p95[0],
                            frame.edge_luma_p95[3],
                            frame.edge_luma_p95[1],
                            frame.edge_luma_p95[2],
                        ];
                        self.last_mean_luma = frame.mean_luma;
                        self.pbo_readbacks_ok += 1;
                    }
                    let _ = glUnmapBuffer(GL_PIXEL_PACK_BUFFER);
                    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
                }
            }
        }

        // 2. Enqueue a fresh async DMA transfer into the next free PBO slot.
        if enqueue_new && !self.pbo_in_flight[self.pbo_write_slot] {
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
                    self.pbo_write_slot = (slot + 1) % PBO_SLOTS;
                }
            }
        }
    }

    /// Render the opaque aspect-cover static wallpaper onto the currently bound background surface.
    pub fn render_background_surface(&self, phys_w: i32, phys_h: i32, theme: &ResolvedTheme) {
        let bg = theme.roles.background;
        // SAFETY: Caller made the background `StageWindowSurface` current.
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(0, 0, phys_w.max(1), phys_h.max(1));
            glDisable(GL_BLEND);
            glDisable(GL_DEPTH_TEST);
            glDisable(GL_STENCIL_TEST);
            glDisable(GL_SCISSOR_TEST);
            glClearColor(
                f32::from(bg.r) / 255.0,
                f32::from(bg.g) / 255.0,
                f32::from(bg.b) / 255.0,
                1.0,
            );
            glClear(GL_COLOR_BUFFER_BIT);
            glBindVertexArray(self.vao);
            glUseProgram(self.wallpaper_prog);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, self.wallpaper_tex);
            glUniform1i(self.wallpaper_locs.u_tex, 0);
            glUniform2f(
                self.wallpaper_locs.u_src_size,
                self.wallpaper_w as f32,
                self.wallpaper_h as f32,
            );
            glUniform2f(
                self.wallpaper_locs.u_dst_size,
                phys_w.max(1) as f32,
                phys_h.max(1) as f32,
            );
            glUniform1f(self.wallpaper_locs.u_flip_y, 1.0);
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }
    }

    /// Render the single tight-edge optical Rail surface onto the currently bound rail surface.
    ///
    /// Uploads the exact 256-byte `std140` [`ThemeUniformBlock`] (with mandatory `adaptive_fade`
    /// applied to both Snell refraction and Fresnel strength) and aligns corner radius to match
    /// `layout`'s stepped scanline squircle blur region.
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
        let mut block =
            ThemeUniformBlock::from_resolved_theme(theme, self.last_edge_luma_p95_ubo, adaptive_fade);
        if let Some(first_pill) = layout.pills.first() {
            // Keep GLSL SDF corner radius pixel-identical to the squircle `wl_region` blur mask.
            block.geometry_params[2] = first_pill.radius_px;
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

        let blur_tex = self.blur_out.as_ref().map_or(self.wallpaper_tex, |t| t.tex);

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
            glUniform1i(self.rail_locs.u_blur_tex, 0);
            if self.rail_locs.u_pills >= 0 {
                glUniform4fv(self.rail_locs.u_pills, MAX_PILLS as i32, pills_packed.as_ptr());
            }
            if self.rail_locs.u_pill_count >= 0 {
                glUniform1i(self.rail_locs.u_pill_count, pill_count as i32);
            }
            if self.rail_locs.u_smin_k >= 0 {
                glUniform1f(self.rail_locs.u_smin_k, smin_k.max(0.0));
            }
            if self.rail_locs.u_cursor >= 0 {
                glUniform2f(self.rail_locs.u_cursor, cursor_xy[0], cursor_xy[1]);
            }
            if self.rail_locs.u_fft >= 0 {
                glUniform1fv(self.rail_locs.u_fft, 32, fft32.as_ptr());
            }
            if self.rail_locs.u_resolution >= 0 {
                glUniform2f(
                    self.rail_locs.u_resolution,
                    layout.surface_width.max(1) as f32,
                    layout.surface_height.max(1) as f32,
                );
            }
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        }

        block
    }

    pub fn telemetry(&self) -> PipelineTelemetry {
        PipelineTelemetry {
            pbo_readbacks_ok: self.pbo_readbacks_ok,
            gl_finish_stalls: 0,
            last_edge_luma_p95_ubo: self.last_edge_luma_p95_ubo,
            last_mean_luma: self.last_mean_luma,
            last_adaptive_fade: self.last_adaptive_fade,
            last_effective_refraction_px: self.last_effective_refraction_px,
            last_fresnel_strength: self.last_fresnel_strength,
        }
    }

    fn release_pyramid_targets(&mut self) {
        for slot in [
            &mut self.quarter_src,
            &mut self.lvl8,
            &mut self.lvl16,
            &mut self.blur_out,
        ] {
            if let Some(mut tgt) = slot.take() {
                unsafe { tgt.destroy() };
            }
        }
    }
}

impl Drop for StageGpuPipeline {
    fn drop(&mut self) {
        self.release_pyramid_targets();
        // SAFETY: Parent `StageEglContext` outlives `self` and remains valid during teardown.
        unsafe {
            self.color_field_fbo.destroy();
            for fence in &mut self.fences {
                if !fence.is_null() {
                    glDeleteSync(*fence);
                    *fence = std::ptr::null_mut();
                }
            }
            glDeleteBuffers(PBO_SLOTS as i32, self.pbos.as_ptr());
            if self.theme_ubo != 0 {
                glDeleteBuffers(1, &self.theme_ubo);
            }
            if self.wallpaper_tex != 0 {
                glDeleteTextures(1, &self.wallpaper_tex);
            }
            if self.vao != 0 {
                glDeleteVertexArrays(1, &self.vao);
            }
            for prog in [
                self.wallpaper_prog,
                self.blur_down_prog,
                self.blur_up_prog,
                self.rail_prog,
            ] {
                if prog != 0 {
                    glDeleteProgram(prog);
                }
            }
        }
    }
}

unsafe fn uniform_loc(program: GLuint, name: &CStr) -> GLint {
    unsafe { glGetUniformLocation(program, name.as_ptr()) }
}

unsafe fn compile_shader(stage: GLenum, src: &str, label: &str) -> Result<GLuint, String> {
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
    if ok != GLint::from(GL_TRUE) {
        let mut log_len: GLint = 0;
        unsafe { glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &mut log_len) };
        let mut buf = vec![0u8; log_len.max(1) as usize];
        let mut out_len: GLint = 0;
        unsafe {
            glGetShaderInfoLog(
                shader,
                buf.len() as i32,
                &mut out_len,
                buf.as_mut_ptr().cast(),
            );
            glDeleteShader(shader);
        }
        let msg = String::from_utf8_lossy(&buf[..out_len.max(0) as usize]);
        return Err(format!("shader '{label}' compile failed: {msg}"));
    }
    Ok(shader)
}

unsafe fn link_program(vs_src: &str, fs_src: &str, label: &str) -> Result<GLuint, String> {
    let vs = unsafe { compile_shader(GL_VERTEX_SHADER, vs_src, &format!("{label}.vs"))? };
    let fs = match unsafe { compile_shader(GL_FRAGMENT_SHADER, fs_src, &format!("{label}.fs")) } {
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
    if ok != GLint::from(GL_TRUE) {
        let mut log_len: GLint = 0;
        unsafe { glGetProgramiv(prog, GL_INFO_LOG_LENGTH, &mut log_len) };
        let mut buf = vec![0u8; log_len.max(1) as usize];
        let mut out_len: GLint = 0;
        unsafe {
            glGetProgramInfoLog(
                prog,
                buf.len() as i32,
                &mut out_len,
                buf.as_mut_ptr().cast(),
            );
            glDeleteProgram(prog);
        }
        let msg = String::from_utf8_lossy(&buf[..out_len.max(0) as usize]);
        return Err(format!("program '{label}' link failed: {msg}"));
    }
    Ok(prog)
}
