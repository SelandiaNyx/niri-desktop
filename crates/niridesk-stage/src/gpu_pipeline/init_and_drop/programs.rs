//! Shader program compilation, `ThemeUniformBlock` binding, and uniform location resolution for
//! [`StageGpuPipeline`](super::super::StageGpuPipeline).
//!
//! # Responsibilities
//! - Compiles and links the wallpaper cover, Dual-Kawase blur down/up, and optional optical rail
//!   GLSL ES programs according to [`StageRole`].
//! - Binds `ThemeUniformBlock` explicitly to std140 binding point `0` for `StageRole::Full`.
//! - Cleans up already-linked programs through [`cleanup_partial_init`] on any failure.
//!
//! # Non-Responsibilities
//! - Does NOT allocate VAO, UBO, PBO, textures, or offscreen FBOs (`init.rs`).
//!
//! # Safety & Invariants
//! - [`compile_pipeline_programs`] requires a valid EGL/GLES 3.0+ context current on this thread.

use niridesk_protocol::stage::StageRole;

use crate::ffi::gles::{GL_INVALID_INDEX, GLuint, glGetUniformBlockIndex, glUniformBlockBinding};
use crate::shaders::{
    DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS,
    WALLPAPER_COVER_FS,
};

use super::super::gl_helpers::{cleanup_partial_init, link_program, uniform_loc};
use super::super::{BlurLocs, PBO_SLOTS, RailLocs, WallpaperLocs};

/// Linked shader program handles and resolved uniform locations produced during pipeline init.
pub(super) struct CompiledPrograms {
    pub(super) wallpaper_prog: GLuint,
    pub(super) wallpaper_locs: WallpaperLocs,
    pub(super) blur_down_prog: GLuint,
    pub(super) blur_down_locs: BlurLocs,
    pub(super) blur_up_prog: GLuint,
    pub(super) blur_up_locs: BlurLocs,
    pub(super) rail_prog: GLuint,
    pub(super) rail_locs: Option<RailLocs>,
}

/// Compile and link all shader programs needed for `role` and query their uniform locations.
///
/// Always compiles the wallpaper aspect-fit shader and Dual-Kawase blur pair; compiles
/// `RAIL_OPTICAL_STAGE_FS` and binds `ThemeUniformBlock` to slot `0` only when
/// `role == StageRole::Full`.
///
/// # Safety
/// A valid EGL/GLES 3.0+ context must be current on the calling thread.
pub(super) unsafe fn compile_pipeline_programs(role: StageRole) -> Result<CompiledPrograms, String> {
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
    let blur_up_prog =
        match unsafe { link_program(FULLSCREEN_QUAD_VS, DUAL_KAWASE_UP_FS, "dual_kawase_up") } {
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

    Ok(CompiledPrograms {
        wallpaper_prog,
        wallpaper_locs,
        blur_down_prog,
        blur_down_locs,
        blur_up_prog,
        blur_up_locs,
        rail_prog,
        rail_locs,
    })
}
