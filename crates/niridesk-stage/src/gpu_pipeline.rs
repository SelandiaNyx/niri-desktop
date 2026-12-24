//! Single-`EGLContext` OpenGL ES 3.2 optical glass rendering pipeline for `niridesk-stage`.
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

use niridesk_design::color_field::{
    ColorFieldDamper, ColorFieldDampingConfig, ColorFieldFrame, SAMPLE_HEIGHT, SAMPLE_WIDTH,
    extract_color_field_from_rgba,
};
use niridesk_design::{ResolvedTheme, ThemeUniformBlock};
use niridesk_ipc::stage::{StageDisplayPrefs, StageRole, StageWallpaperFitMode};

use crate::ffi::gles::{
    GL_ALREADY_SIGNALED, GL_BLEND, GL_CLAMP_TO_EDGE, GL_COLOR_ATTACHMENT0, GL_COLOR_BUFFER_BIT,
    GL_COMPILE_STATUS, GL_CONDITION_SATISFIED, GL_DEPTH_TEST, GL_DRAW_FRAMEBUFFER, GL_DYNAMIC_DRAW,
    GL_FRAGMENT_SHADER, GL_FRAMEBUFFER, GL_FRAMEBUFFER_COMPLETE, GL_INFO_LOG_LENGTH,
    GL_INVALID_INDEX, GL_LINEAR, GL_LINK_STATUS, GL_MAP_READ_BIT, GL_NO_ERROR, GL_PACK_ALIGNMENT,
    GL_PIXEL_PACK_BUFFER, GL_READ_FRAMEBUFFER, GL_RGBA, GL_RGBA8, GL_SCISSOR_TEST, GL_STENCIL_TEST,
    GL_STREAM_READ, GL_SYNC_FLUSH_COMMANDS_BIT, GL_SYNC_GPU_COMMANDS_COMPLETE, GL_TEXTURE_2D,
    GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T,
    GL_TEXTURE0, GL_TEXTURE1, GL_TRIANGLE_STRIP, GL_TRUE, GL_UNIFORM_BUFFER, GL_UNPACK_ALIGNMENT,
    GL_UNSIGNED_BYTE, GL_VERTEX_SHADER, GLenum, GLint, GLsizeiptr, GLsync, GLuint, glActiveTexture,
    glAttachShader, glBindBuffer, glBindBufferBase, glBindFramebuffer, glBindTexture,
    glBindVertexArray, glBlitFramebuffer, glBufferData, glBufferSubData, glCheckFramebufferStatus,
    glClear, glClearColor, glClientWaitSync, glCompileShader, glCreateProgram, glCreateShader,
    glDeleteBuffers, glDeleteFramebuffers, glDeleteProgram, glDeleteShader, glDeleteSync,
    glDeleteTextures, glDeleteVertexArrays, glDisable, glDrawArrays, glFenceSync,
    glFramebufferTexture2D, glGenBuffers, glGenFramebuffers, glGenTextures, glGenVertexArrays,
    glGetError, glGetProgramInfoLog, glGetProgramiv, glGetShaderInfoLog, glGetShaderiv,
    glGetUniformBlockIndex, glGetUniformLocation, glLinkProgram, glMapBufferRange, glPixelStorei,
    glReadPixels, glShaderSource, glTexImage2D, glTexParameteri, glUniform1f, glUniform1fv,
    glUniform1i, glUniform2f, glUniform3f, glUniform4fv, glUniformBlockBinding, glUnmapBuffer,
    glUseProgram, glViewport,
};
use crate::ffi::image_io::DecodedRgbaImage;
use crate::ffi::text_atlas::TextAtlas;
use crate::layout::StageSurfaceGeometry;
use crate::rail::{RailSceneLayout, RailUiOverlayPass, TrayIconCache};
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
        // SAFETY: Caller guarantees the owning GLES context is current on this thread.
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
    u_blur_tex: GLint,
    u_img_size: GLint,
    u_view_size: GLint,
    u_fit_mode: GLint,
    u_align: GLint,
    u_zoom: GLint,
    u_bg_color: GLint,
    u_blur_backdrop: GLint,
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
    role: StageRole,
    vao: GLuint,
    theme_ubo: GLuint,

    wallpaper_prog: GLuint,
    wallpaper_locs: WallpaperLocs,
    blur_down_prog: GLuint,
    blur_down_locs: BlurLocs,
    blur_up_prog: GLuint,
    blur_up_locs: BlurLocs,
    rail_prog: GLuint,
    rail_locs: Option<RailLocs>,
    rail_ui_overlay: Option<RailUiOverlayPass>,

    wallpaper_tex: GLuint,
    wallpaper_w: i32,
    wallpaper_h: i32,
    wallpaper_generation: u64,
    display: StageDisplayPrefs,

    quarter_src: Option<OffscreenTarget>,
    lvl8: Option<OffscreenTarget>,
    lvl16: Option<OffscreenTarget>,
    blur_out: Option<OffscreenTarget>,
    color_field_fbo: OffscreenTarget,
    blur_dirty: bool,
    pending_color_field_enqueue: bool,

    pbos: [GLuint; PBO_SLOTS],
    fences: [GLsync; PBO_SLOTS],
    pbo_in_flight: [bool; PBO_SLOTS],
    pbo_generation: [u64; PBO_SLOTS],
    pbo_write_slot: usize,
    color_damper: ColorFieldDamper,
    ready_color_field: Option<ColorFieldFrame>,
    last_scene_cut: bool,

    pbo_readbacks_ok: u64,
    /// `[top, right, bottom, left]` matching [`ThemeUniformBlock::edge_luma_p95`].
    last_edge_luma_p95_ubo: [f32; 4],
    last_mean_luma: f32,
    last_adaptive_fade: f32,
    last_effective_refraction_px: f32,
    last_fresnel_strength: f32,
}

impl StageGpuPipeline {
    /// Compile the full Stage pipeline (wallpaper + Dual-Kawase + PBO color-field + optical rail).
    ///
    /// # Safety
    /// A valid EGL/GLES 3.0+ context must be current on the calling thread.
    pub unsafe fn new() -> Result<Self, String> {
        // SAFETY: Caller guarantees a valid EGL/GLES 3.0+ context is current on this thread.
        unsafe { Self::new_for_role(StageRole::Full) }
    }

    /// Compile shaders and allocate GPU resources tailored to `role`.
    ///
    /// Always compiles the wallpaper aspect-fit shader, Dual-Kawase blur pyramid, and `64×36`
    /// async PBO color-field pipeline; compiles `RAIL_OPTICAL_STAGE_FS` only when
    /// `role == StageRole::Full`.
    ///
    /// # Safety
    /// A valid EGL/GLES 3.0+ context must be current on the calling thread.
    pub unsafe fn new_for_role(role: StageRole) -> Result<Self, String> {
        // SAFETY: Caller guarantees a valid current GLES 3.0+ context; partial allocations are
        // released through `cleanup_partial_init` on every error path.
        let wallpaper_prog =
            unsafe { link_program(FULLSCREEN_QUAD_VS, WALLPAPER_COVER_FS, "wallpaper_cover")? };
        // SAFETY: Valid current GLES context.
        let blur_down_prog = match unsafe {
            link_program(FULLSCREEN_QUAD_VS, DUAL_KAWASE_DOWN_FS, "dual_kawase_down")
        } {
            Ok(p) => p,
            Err(err) => {
                // SAFETY: Releasing shader program created earlier in this function.
                unsafe { cleanup_partial_init(&[wallpaper_prog], 0, 0, 0, &[0; PBO_SLOTS], None) };
                return Err(err);
            }
        };
        // SAFETY: Valid current GLES context.
        let blur_up_prog = match unsafe {
            link_program(FULLSCREEN_QUAD_VS, DUAL_KAWASE_UP_FS, "dual_kawase_up")
        } {
            Ok(p) => p,
            Err(err) => {
                // SAFETY: Releasing shader programs created earlier in this function.
                unsafe {
                    cleanup_partial_init(
                        &[wallpaper_prog, blur_down_prog],
                        0,
                        0,
                        0,
                        &[0; PBO_SLOTS],
                        None,
                    );
                }
                return Err(err);
            }
        };

        let (rail_prog, rail_locs) = if role == StageRole::Full {
            // SAFETY: Valid current GLES context.
            let prog = match unsafe {
                link_program(FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS, "rail_optical")
            } {
                Ok(p) => p,
                Err(err) => {
                    // SAFETY: Releasing shader programs created earlier in this function.
                    unsafe {
                        cleanup_partial_init(
                            &[wallpaper_prog, blur_down_prog, blur_up_prog],
                            0,
                            0,
                            0,
                            &[0; PBO_SLOTS],
                            None,
                        );
                    }
                    return Err(err);
                }
            };
            // Bind `ThemeUniformBlock` explicitly to std140 binding point `0`.
            // SAFETY: `prog` is a valid linked program in the current GLES context.
            let ubo_idx = unsafe { glGetUniformBlockIndex(prog, c"ThemeUniformBlock".as_ptr()) };
            if ubo_idx == GL_INVALID_INDEX {
                // SAFETY: Releasing shader programs created earlier in this function.
                unsafe {
                    cleanup_partial_init(
                        &[wallpaper_prog, blur_down_prog, blur_up_prog, prog],
                        0,
                        0,
                        0,
                        &[0; PBO_SLOTS],
                        None,
                    );
                }
                return Err("ThemeUniformBlock missing in rail_optical shader".to_string());
            }
            // SAFETY: `prog` and `ubo_idx` are valid; binding slot `0` matches `std140` layout.
            unsafe { glUniformBlockBinding(prog, ubo_idx, 0) };
            // SAFETY: `prog` is linked and valid; static NUL-terminated uniform names.
            let locs = unsafe {
                let mut u_pills = uniform_loc(prog, c"u_pills");
                if u_pills < 0 {
                    u_pills = uniform_loc(prog, c"u_pills[0]");
                }
                let mut u_fft = uniform_loc(prog, c"u_fft");
                if u_fft < 0 {
                    u_fft = uniform_loc(prog, c"u_fft[0]");
                }
                RailLocs {
                    u_pills,
                    u_pill_count: uniform_loc(prog, c"u_pill_count"),
                    u_smin_k: uniform_loc(prog, c"u_smin_k"),
                    u_cursor: uniform_loc(prog, c"u_cursor"),
                    u_fft,
                    u_blur_tex: uniform_loc(prog, c"u_blur_tex"),
                    u_resolution: uniform_loc(prog, c"u_resolution"),
                }
            };
            (prog, Some(locs))
        } else {
            (0, None)
        };

        // SAFETY: Programs are linked and valid in the current GLES context; static NUL-terminated names.
        let (wallpaper_locs, blur_down_locs, blur_up_locs) = unsafe {
            (
                WallpaperLocs {
                    u_tex: uniform_loc(wallpaper_prog, c"u_tex"),
                    u_blur_tex: uniform_loc(wallpaper_prog, c"u_blur_tex"),
                    u_img_size: uniform_loc(wallpaper_prog, c"u_img_size"),
                    u_view_size: uniform_loc(wallpaper_prog, c"u_view_size"),
                    u_fit_mode: uniform_loc(wallpaper_prog, c"u_fit_mode"),
                    u_align: uniform_loc(wallpaper_prog, c"u_align"),
                    u_zoom: uniform_loc(wallpaper_prog, c"u_zoom"),
                    u_bg_color: uniform_loc(wallpaper_prog, c"u_bg_color"),
                    u_blur_backdrop: uniform_loc(wallpaper_prog, c"u_blur_backdrop"),
                    u_flip_y: uniform_loc(wallpaper_prog, c"u_flip_y"),
                },
                BlurLocs {
                    u_tex: uniform_loc(blur_down_prog, c"u_tex"),
                    u_halfpixel: uniform_loc(blur_down_prog, c"u_halfpixel"),
                    u_offset: uniform_loc(blur_down_prog, c"u_offset"),
                },
                BlurLocs {
                    u_tex: uniform_loc(blur_up_prog, c"u_tex"),
                    u_halfpixel: uniform_loc(blur_up_prog, c"u_halfpixel"),
                    u_offset: uniform_loc(blur_up_prog, c"u_offset"),
                },
            )
        };

        let mut vao: GLuint = 0;
        let mut theme_ubo: GLuint = 0;
        let mut wallpaper_tex: GLuint = 0;
        let mut pbos: [GLuint; PBO_SLOTS] = [0; PBO_SLOTS];
        let zero_ubo = [0u8; THEME_UBO_BYTES];

        // SAFETY: Valid current GLES context; allocating core pipeline handles.
        unsafe {
            glGenVertexArrays(1, &mut vao);

            if role == StageRole::Full {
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
            }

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

        // SAFETY: Valid current GLES context; release all prior handles if FBO creation fails.
        let mut color_field_fbo =
            match unsafe { OffscreenTarget::new(SAMPLE_WIDTH as i32, SAMPLE_HEIGHT as i32) } {
                Ok(fbo) => fbo,
                Err(err) => {
                    // SAFETY: Releasing every partially initialized handle in this current context.
                    unsafe {
                        cleanup_partial_init(
                            &[wallpaper_prog, blur_down_prog, blur_up_prog, rail_prog],
                            vao,
                            theme_ubo,
                            wallpaper_tex,
                            &pbos,
                            None,
                        );
                    }
                    return Err(err);
                }
            };

        let rail_ui_overlay = if role == StageRole::Full {
            // SAFETY: Valid current GLES context; release all prior handles if overlay init fails.
            match unsafe { RailUiOverlayPass::new() } {
                Ok(pass) => Some(pass),
                Err(err) => {
                    // SAFETY: Releasing every partially initialized handle in this current context.
                    unsafe {
                        cleanup_partial_init(
                            &[wallpaper_prog, blur_down_prog, blur_up_prog, rail_prog],
                            vao,
                            theme_ubo,
                            wallpaper_tex,
                            &pbos,
                            Some(&mut color_field_fbo),
                        );
                    }
                    return Err(err);
                }
            }
        } else {
            None
        };

        // Drain any stale init error so subsequent checks reflect live pipeline health.
        // SAFETY: Valid current GLES context.
        let init_err = unsafe { glGetError() };
        if init_err != GL_NO_ERROR {
            tracing::warn!(
                gl_err = init_err,
                "unexpected GL error during pipeline init"
            );
        }

        Ok(Self {
            role,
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
            rail_ui_overlay,
            wallpaper_tex,
            wallpaper_w: 1,
            wallpaper_h: 1,
            wallpaper_generation: 0,
            display: StageDisplayPrefs::default(),
            quarter_src: None,
            lvl8: None,
            lvl16: None,
            blur_out: None,
            color_field_fbo,
            blur_dirty: true,
            pending_color_field_enqueue: false,
            pbos,
            fences: [std::ptr::null_mut(); PBO_SLOTS],
            pbo_in_flight: [false; PBO_SLOTS],
            pbo_generation: [0; PBO_SLOTS],
            pbo_write_slot: 0,
            color_damper: ColorFieldDamper::new(ColorFieldDampingConfig::default()),
            ready_color_field: None,
            last_scene_cut: false,
            pbo_readbacks_ok: 0,
            last_edge_luma_p95_ubo: [0.12; 4],
            last_mean_luma: 0.12,
            last_adaptive_fade: 1.0,
            last_effective_refraction_px: 0.0,
            last_fresnel_strength: 0.0,
        })
    }

    pub fn role(&self) -> StageRole {
        self.role
    }

    /// Update wallpaper display uniforms without re-decoding or re-uploading the texture (`< 1 ms`).
    pub fn set_display_prefs(&mut self, display: &StageDisplayPrefs) {
        self.display = display.sanitized();
    }

    pub fn display_prefs(&self) -> &StageDisplayPrefs {
        &self.display
    }

    /// Upload a new static wallpaper, update display preferences, drop CPU pixels immediately, and
    /// schedule Dual-Kawase + async `64×36` PBO color-field refresh (zero `glFinish()`).
    pub fn reload_wallpaper(
        &mut self,
        img: DecodedRgbaImage,
        display: &StageDisplayPrefs,
    ) -> Result<(), String> {
        self.display = display.sanitized();
        self.upload_wallpaper(img)?;
        self.wallpaper_generation = self.wallpaper_generation.wrapping_add(1).max(1);
        // Drop any cached frame belonging to an older wallpaper generation.
        self.ready_color_field = None;
        self.pending_color_field_enqueue = true;
        Ok(())
    }

    pub fn has_pending_pbo_readback(&self) -> bool {
        // Only treat `pending_color_field_enqueue` as active when blur pyramid is already fresh;
        // if `blur_dirty` is still set (e.g. background surface unmapped/occluded), spinning at
        // 4ms would burn 250 Hz idle CPU without ever making progress.
        self.pbo_in_flight.iter().any(|&f| f)
            || (self.pending_color_field_enqueue && !self.blur_dirty)
    }

    /// Return the latest harvested `[top, right, bottom, left]` edge luminance p95 in `0..=1000`.
    pub fn edge_luma_p95_ubo_permille(&self) -> [u16; 4] {
        self.last_edge_luma_p95_ubo
            .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16)
    }

    pub fn last_color_field_scene_cut(&self) -> bool {
        self.last_scene_cut
    }

    /// Poll non-blocking `glClientWaitSync(0)` PBO fences and return the extracted
    /// [`ColorFieldFrame`] once ready (also updating `last_edge_luma_p95_ubo` remapped to
    /// `[top, right, bottom, left]`). Strictly zero `glFinish()`.
    pub fn poll_color_field_ready(&mut self) -> Option<ColorFieldFrame> {
        self.step_async_color_field(0.016, false);
        self.ready_color_field.take()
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
            // SAFETY: Caller invokes `ensure_blur_pyramid` while the owning GLES context is current.
            unsafe {
                self.quarter_src = Some(OffscreenTarget::new(w4, h4)?);
                self.lvl8 = Some(OffscreenTarget::new(w8, h8)?);
                self.lvl16 = Some(OffscreenTarget::new(w16, h16)?);
                self.blur_out = Some(OffscreenTarget::new(w4, h4)?);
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
                glUniform1f(rail_locs.u_smin_k, smin_k.max(0.0));
            }
            if rail_locs.u_cursor >= 0 {
                glUniform2f(rail_locs.u_cursor, cursor_xy[0], cursor_xy[1]);
            }
            if rail_locs.u_fft >= 0 {
                glUniform1fv(rail_locs.u_fft, 32, fft32.as_ptr());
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
                // SAFETY: Owning GLES context is current during resize and pipeline drop.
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

/// Release any non-zero GL resources allocated during a partially failed [`StageGpuPipeline::new_for_role`].
///
/// # Safety
/// The owning GLES context must be current on the calling thread, and every non-zero handle must
/// belong to that context and not be deleted again elsewhere.
unsafe fn cleanup_partial_init(
    progs: &[GLuint],
    vao: GLuint,
    theme_ubo: GLuint,
    wallpaper_tex: GLuint,
    pbos: &[GLuint; PBO_SLOTS],
    color_field_fbo: Option<&mut OffscreenTarget>,
) {
    // SAFETY: Caller guarantees current GLES context and unique ownership of each non-zero handle.
    unsafe {
        if let Some(fbo) = color_field_fbo {
            fbo.destroy();
        }
        for &pbo in pbos {
            if pbo != 0 {
                glDeleteBuffers(1, &pbo);
            }
        }
        if theme_ubo != 0 {
            glDeleteBuffers(1, &theme_ubo);
        }
        if wallpaper_tex != 0 {
            glDeleteTextures(1, &wallpaper_tex);
        }
        if vao != 0 {
            glDeleteVertexArrays(1, &vao);
        }
        for &prog in progs {
            if prog != 0 {
                glDeleteProgram(prog);
            }
        }
    }
}

/// Look up a uniform location inside a linked GLES program.
///
/// # Safety
/// `program` must be a valid program handle in the current GLES context.
unsafe fn uniform_loc(program: GLuint, name: &CStr) -> GLint {
    // SAFETY: Valid program in current GLES context; `name` is NUL-terminated.
    unsafe { glGetUniformLocation(program, name.as_ptr()) }
}

/// Compile a single GLSL ES shader stage, returning its handle or the driver error log.
///
/// # Safety
/// A valid GLES 3.0+ context must be current on the calling thread.
unsafe fn compile_shader(stage: GLenum, src: &str, label: &str) -> Result<GLuint, String> {
    let c_src = CString::new(src).map_err(|_| format!("NUL byte in shader '{label}'"))?;
    // SAFETY: Current GLES context; `c_src` is NUL-terminated and stays live across compile.
    unsafe {
        let shader = glCreateShader(stage);
        if shader == 0 {
            return Err(format!("glCreateShader failed for '{label}'"));
        }
        let ptr = c_src.as_ptr();
        glShaderSource(shader, 1, &ptr, std::ptr::null());
        glCompileShader(shader);
        let mut ok: GLint = 0;
        glGetShaderiv(shader, GL_COMPILE_STATUS, &mut ok);
        if ok != GLint::from(GL_TRUE) {
            let mut log_len: GLint = 0;
            glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0u8; log_len.max(1) as usize];
            let mut out_len: GLint = 0;
            glGetShaderInfoLog(
                shader,
                buf.len() as i32,
                &mut out_len,
                buf.as_mut_ptr().cast(),
            );
            glDeleteShader(shader);
            let msg = String::from_utf8_lossy(&buf[..out_len.max(0) as usize]);
            return Err(format!("shader '{label}' compile failed: {msg}"));
        }
        Ok(shader)
    }
}

/// Compile and link a vertex+fragment GLES program, cleaning up intermediate shader objects.
///
/// # Safety
/// A valid GLES 3.0+ context must be current on the calling thread.
unsafe fn link_program(vs_src: &str, fs_src: &str, label: &str) -> Result<GLuint, String> {
    // SAFETY: Caller guarantees current GLES context; intermediate shaders are deleted on every path.
    unsafe {
        let vs = compile_shader(GL_VERTEX_SHADER, vs_src, &format!("{label}.vs"))?;
        let fs = match compile_shader(GL_FRAGMENT_SHADER, fs_src, &format!("{label}.fs")) {
            Ok(s) => s,
            Err(err) => {
                glDeleteShader(vs);
                return Err(err);
            }
        };

        let prog = glCreateProgram();
        if prog == 0 {
            glDeleteShader(vs);
            glDeleteShader(fs);
            return Err(format!("glCreateProgram failed for '{label}'"));
        }
        glAttachShader(prog, vs);
        glAttachShader(prog, fs);
        glLinkProgram(prog);
        glDeleteShader(vs);
        glDeleteShader(fs);

        let mut ok: GLint = 0;
        glGetProgramiv(prog, GL_LINK_STATUS, &mut ok);
        if ok != GLint::from(GL_TRUE) {
            let mut log_len: GLint = 0;
            glGetProgramiv(prog, GL_INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0u8; log_len.max(1) as usize];
            let mut out_len: GLint = 0;
            glGetProgramInfoLog(
                prog,
                buf.len() as i32,
                &mut out_len,
                buf.as_mut_ptr().cast(),
            );
            glDeleteProgram(prog);
            let msg = String::from_utf8_lossy(&buf[..out_len.max(0) as usize]);
            return Err(format!("program '{label}' link failed: {msg}"));
        }
        Ok(prog)
    }
}
