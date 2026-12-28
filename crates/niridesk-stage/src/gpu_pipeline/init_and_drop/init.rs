//! Construction and GPU resource allocation for [`StageGpuPipeline`].
//!
//! # Responsibilities
//! - Implements [`StageGpuPipeline::new`] and [`StageGpuPipeline::new_for_role`].
//! - Allocates VAO, optional `ThemeUniformBlock` UBO, async PBO ring, 1×1 neutral fallback
//!   wallpaper texture, color-field FBO, and optional [`RailUiOverlayPass`].
//! - Releases every partially initialized handle via [`cleanup_partial_init`] on any error path.
//!
//! # Non-Responsibilities
//! - Does NOT compile shader programs (`programs.rs`), upload real wallpapers (`wallpaper_state.rs`),
//!   or destroy completed pipelines (`teardown.rs`).
//!
//! # Safety & Invariants
//! - Constructors require a valid EGL/GLES 3.0+ context current on the calling thread.

use std::ffi::c_void;

use niridesk_design::color_field::{
    ColorFieldDamper, ColorFieldDampingConfig, SAMPLE_HEIGHT, SAMPLE_WIDTH,
};
use niridesk_protocol::stage::{StageDisplayPrefs, StageRole};

use crate::ffi::gles::{
    GL_CLAMP_TO_EDGE, GL_DYNAMIC_DRAW, GL_LINEAR, GL_NO_ERROR, GL_PIXEL_PACK_BUFFER, GL_RGBA,
    GL_RGBA8, GL_STREAM_READ, GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER,
    GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T, GL_UNIFORM_BUFFER, GL_UNPACK_ALIGNMENT,
    GL_UNSIGNED_BYTE, GLint, GLsizeiptr, GLuint, glBindBuffer, glBindBufferBase, glBindTexture,
    glBufferData, glGenBuffers, glGenTextures, glGenVertexArrays, glGetError, glPixelStorei,
    glTexImage2D, glTexParameteri,
};
use crate::rail::RailUiOverlayPass;

use super::super::gl_helpers::{OffscreenTarget, cleanup_partial_init};
use super::super::{COLOR_FIELD_BYTES, PBO_SLOTS, StageGpuPipeline, THEME_UBO_BYTES};
use super::programs::compile_pipeline_programs;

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
        // SAFETY: Caller guarantees a valid current GLES 3.0+ context; `compile_pipeline_programs`
        // releases any linked programs on error.
        let compiled = unsafe { compile_pipeline_programs(role)? };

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
                            &[
                                compiled.wallpaper_prog,
                                compiled.blur_down_prog,
                                compiled.blur_up_prog,
                                compiled.rail_prog,
                            ],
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
                            &[
                                compiled.wallpaper_prog,
                                compiled.blur_down_prog,
                                compiled.blur_up_prog,
                                compiled.rail_prog,
                            ],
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
            wallpaper_prog: compiled.wallpaper_prog,
            wallpaper_locs: compiled.wallpaper_locs,
            blur_down_prog: compiled.blur_down_prog,
            blur_down_locs: compiled.blur_down_locs,
            blur_up_prog: compiled.blur_up_prog,
            blur_up_locs: compiled.blur_up_locs,
            rail_prog: compiled.rail_prog,
            rail_locs: compiled.rail_locs,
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
}
