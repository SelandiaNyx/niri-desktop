//! Single-`EGLContext` OpenGL ES 3.2 optical glass rendering pipeline for `niridesk-stage`.
//!
//! - [`gl_helpers`]: offscreen FBO allocation, shader compilation/linking, and partial-init cleanup.
//! - [`init_and_drop`]: construction, wallpaper upload, telemetry, and ordered `Drop` teardown.
//! - [`blur_and_pbo`]: 1/4-res Dual-Kawase blur pyramid and zero-`glFinish()` async PBO readbacks.
//! - [`render_passes`]: background cover pass, Squircle Snell optical rail pass, and UI overlay pass.
//! - Must be created, invoked, and dropped while [`StageEglContext`](crate::egl_device::StageEglContext) is current.

mod blur_and_pbo;
mod gl_helpers;
mod init_and_drop;
mod render_passes;

use niridesk_design::color_field::{ColorFieldDamper, ColorFieldFrame, SAMPLE_HEIGHT, SAMPLE_WIDTH};
use niridesk_protocol::stage::{StageDisplayPrefs, StageRole};

use crate::ffi::gles::{GLint, GLsync, GLuint};
use crate::rail::RailUiOverlayPass;

use self::gl_helpers::OffscreenTarget;

pub(super) const COLOR_FIELD_BYTES: usize = SAMPLE_WIDTH * SAMPLE_HEIGHT * 4;
pub(super) const THEME_UBO_BYTES: usize = 256;
pub(super) const MAX_PILLS: usize = 6;
pub(super) const PBO_SLOTS: usize = 2;

pub(super) struct WallpaperLocs {
    pub(super) u_tex: GLint,
    pub(super) u_blur_tex: GLint,
    pub(super) u_img_size: GLint,
    pub(super) u_view_size: GLint,
    pub(super) u_fit_mode: GLint,
    pub(super) u_align: GLint,
    pub(super) u_zoom: GLint,
    pub(super) u_bg_color: GLint,
    pub(super) u_blur_backdrop: GLint,
    pub(super) u_flip_y: GLint,
}

pub(super) struct BlurLocs {
    pub(super) u_tex: GLint,
    pub(super) u_halfpixel: GLint,
    pub(super) u_offset: GLint,
}

pub(super) struct RailLocs {
    pub(super) u_pills: GLint,
    pub(super) u_pill_count: GLint,
    pub(super) u_smin_k: GLint,
    pub(super) u_cursor: GLint,
    pub(super) u_fft: GLint,
    pub(super) u_blur_tex: GLint,
    pub(super) u_resolution: GLint,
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
    /// `[top, right, bottom, left]` matching [`ThemeUniformBlock::edge_luma_p95`](niridesk_design::ThemeUniformBlock::edge_luma_p95).
    last_edge_luma_p95_ubo: [f32; 4],
    last_mean_luma: f32,
    last_adaptive_fade: f32,
    last_effective_refraction_px: f32,
    last_fresnel_strength: f32,
}
