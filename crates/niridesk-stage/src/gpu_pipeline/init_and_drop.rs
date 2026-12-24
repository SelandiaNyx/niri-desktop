//! Lifecycle, wallpaper texture upload, telemetry accessors, and `Drop` teardown for
//! [`StageGpuPipeline`].
//!
//! # Responsibilities
//! - Compiles shader programs and initializes VAO, `ThemeUniformBlock` UBO, PBO ring, 1×1 neutral
//!   fallback wallpaper texture, color-field FBO, and optional `RailUiOverlayPass` (cleaning up all
//!   allocated handles via [`cleanup_partial_init`] on any error).
//! - Uploads decoded static wallpapers and immediately drops the CPU pixel buffer.
//! - Exposes display preference updates, PBO pending state, telemetry snapshots, and ordered GL
//!   resource teardown in `Drop`.
//!
//! # Non-Responsibilities
//! - Does NOT run Dual-Kawase blur or PBO harvesting (`blur_and_pbo.rs`) or surface draw calls
//!   (`render_passes.rs`).
//!
//! # Safety & Invariants
//! - All constructors and `Drop` require the owning GLES 3.0+ context to be current on the thread.

use std::ffi::c_void;

use niridesk_design::color_field::{
    ColorFieldDamper, ColorFieldDampingConfig, ColorFieldFrame, SAMPLE_HEIGHT, SAMPLE_WIDTH,
};
use niridesk_ipc::stage::{StageDisplayPrefs, StageRole};

use crate::ffi::gles::{
    GL_CLAMP_TO_EDGE, GL_DYNAMIC_DRAW, GL_INVALID_INDEX, GL_LINEAR, GL_NO_ERROR,
    GL_PIXEL_PACK_BUFFER, GL_RGBA, GL_RGBA8, GL_STREAM_READ, GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER,
    GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T, GL_UNIFORM_BUFFER,
    GL_UNPACK_ALIGNMENT, GL_UNSIGNED_BYTE, GLint, GLsizeiptr, GLuint, glBindBuffer,
    glBindBufferBase, glBindTexture, glBufferData, glDeleteBuffers, glDeleteProgram, glDeleteSync,
    glDeleteTextures, glDeleteVertexArrays, glGenBuffers, glGenTextures, glGenVertexArrays,
    glGetError, glGetUniformBlockIndex, glPixelStorei, glTexImage2D, glTexParameteri,
    glUniformBlockBinding,
};
use crate::ffi::image_io::DecodedRgbaImage;
use crate::rail::RailUiOverlayPass;
use crate::shaders::{
    DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS,
    WALLPAPER_COVER_FS,
};

use super::gl_helpers::{OffscreenTarget, cleanup_partial_init, link_program, uniform_loc};
use super::{
    BlurLocs, COLOR_FIELD_BYTES, PBO_SLOTS, PipelineTelemetry, RailLocs, StageGpuPipeline,
    THEME_UBO_BYTES, WallpaperLocs,
};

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

    pub(super) fn release_pyramid_targets(&mut self) {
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
