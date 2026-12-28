//! Wallpaper upload/reload, display preference accessors, PBO readiness polling, and telemetry
//! snapshots for [`StageGpuPipeline`].
//!
//! # Responsibilities
//! - Validates wallpaper RGBA dimensions/buffer length before uploading and immediately drops the
//!   CPU pixel buffer to avoid duplicate RAM retention.
//! - Updates sanitized [`StageDisplayPrefs`], advances wallpaper generation on reload, and clears
//!   stale cached color-field frames.
//! - Exposes PBO pending guards (preventing idle spin while blur is dirty), edge luma permille
//!   conversion, and [`PipelineTelemetry`] snapshots.
//!
//! # Non-Responsibilities
//! - Does NOT run Dual-Kawase blur or PBO fence harvesting (`blur_and_pbo.rs`), compile shaders
//!   (`programs.rs`), or destroy GL handles (`teardown.rs`).
//!
//! # Safety & Invariants
//! - Texture uploads require the owning GLES 3.0+ context to be current on the calling thread.

use std::ffi::c_void;

use niridesk_design::color_field::ColorFieldFrame;
use niridesk_protocol::stage::{StageDisplayPrefs, StageRole};

use crate::ffi::gles::{
    GL_CLAMP_TO_EDGE, GL_LINEAR, GL_RGBA, GL_RGBA8, GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER,
    GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T, GL_UNPACK_ALIGNMENT,
    GL_UNSIGNED_BYTE, GLint, GLuint, glBindTexture, glPixelStorei, glTexImage2D, glTexParameteri,
};
use crate::ffi::image_io::DecodedRgbaImage;

use super::super::{PBO_SLOTS, PipelineTelemetry, StageGpuPipeline};

/// Validate decoded wallpaper dimensions and tightly packed RGBA byte length.
pub(super) fn validate_wallpaper_dims(
    width: u32,
    height: u32,
    byte_len: usize,
) -> Result<(i32, i32), String> {
    if width == 0 || height == 0 {
        return Err("invalid wallpaper RGBA buffer dimensions".to_string());
    }
    let w = i32::try_from(width).map_err(|_| "wallpaper width overflows i32")?;
    let h = i32::try_from(height).map_err(|_| "wallpaper height overflows i32")?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| "wallpaper byte length overflow".to_string())?;
    if byte_len < expected {
        return Err("invalid wallpaper RGBA buffer dimensions".to_string());
    }
    Ok((w, h))
}

/// Convert normalized `[0.0, 1.0]` edge luminance p95 values into clamped `0..=1000` permille.
///
/// Maps `+inf` to `1000` while scrubbing `NaN` and `-inf` to `0`.
pub(super) fn edge_luma_p95_to_permille(luma: [f32; 4]) -> [u16; 4] {
    luma.map(|v| {
        if v.is_nan() {
            0
        } else {
            (v.clamp(0.0, 1.0) * 1000.0).round() as u16
        }
    })
}

/// Determine whether an async PBO color-field readback should continue polling.
///
/// Only treat `pending_enqueue` as active when blur pyramid is already fresh; if `blur_dirty` is
/// still set (e.g. background surface unmapped/occluded), spinning at 4ms would burn 250 Hz idle
/// CPU without ever making progress.
pub(super) fn pbo_readback_is_pending(
    in_flight: &[bool; PBO_SLOTS],
    pending_enqueue: bool,
    blur_dirty: bool,
) -> bool {
    in_flight.iter().any(|&f| f) || (pending_enqueue && !blur_dirty)
}

/// Mutable wallpaper metadata committed atomically only after GPU upload succeeds.
pub(super) struct WallpaperCommitTarget<'a> {
    pub(super) display: &'a mut StageDisplayPrefs,
    pub(super) wallpaper_generation: &'a mut u64,
    pub(super) ready_color_field: &'a mut Option<ColorFieldFrame>,
    pub(super) pending_color_field_enqueue: &'a mut bool,
}

/// Run `upload` strictly before committing `new_display` and generation/color-field state.
///
/// Strong exception-safety invariant: because `upload` does not read `target.display`, returning
/// early on `Err` leaves the previous display preferences, wallpaper generation, cached
/// color-field frame, and enqueue flag untouched (never pairing an old wallpaper with new prefs).
pub(super) fn reload_wallpaper_tx<T, F>(
    target: WallpaperCommitTarget<'_>,
    new_display: &StageDisplayPrefs,
    upload: F,
) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String>,
{
    let uploaded = upload()?;
    *target.display = new_display.sanitized();
    *target.wallpaper_generation = target.wallpaper_generation.wrapping_add(1).max(1);
    // Drop any cached frame belonging to an older wallpaper generation.
    *target.ready_color_field = None;
    *target.pending_color_field_enqueue = true;
    Ok(uploaded)
}

/// Validate and upload a decoded RGBA wallpaper into `wallpaper_tex`, dropping the CPU buffer
/// immediately after upload. Does not read or mutate [`StageDisplayPrefs`].
fn upload_wallpaper_texture(wallpaper_tex: GLuint, img: DecodedRgbaImage) -> Result<(i32, i32), String> {
    let (w, h) = validate_wallpaper_dims(img.width, img.height, img.rgba.len())?;

    // SAFETY: Current GLES context; `img.rgba` holds at least `w * h * 4` tightly packed bytes.
    unsafe {
        glBindTexture(GL_TEXTURE_2D, wallpaper_tex);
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

    // Explicitly drop CPU pixels right here so zero duplicate CPU buffer lingers in RAM.
    drop(img);
    Ok((w, h))
}

impl StageGpuPipeline {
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
    ///
    /// # Commit / Rollback Invariant
    /// [`upload_wallpaper_texture`] does not read `self.display` and runs strictly before
    /// committing `self.display`, `self.wallpaper_w`, `self.wallpaper_h`, `self.blur_dirty`,
    /// `self.wallpaper_generation`, `self.ready_color_field`, or
    /// `self.pending_color_field_enqueue`. If validation/upload fails, all previous wallpaper and
    /// display state remain untouched so an old wallpaper is never paired with new display prefs.
    pub fn reload_wallpaper(
        &mut self,
        img: DecodedRgbaImage,
        display: &StageDisplayPrefs,
    ) -> Result<(), String> {
        let wallpaper_tex = self.wallpaper_tex;
        let (w, h) = reload_wallpaper_tx(
            WallpaperCommitTarget {
                display: &mut self.display,
                wallpaper_generation: &mut self.wallpaper_generation,
                ready_color_field: &mut self.ready_color_field,
                pending_color_field_enqueue: &mut self.pending_color_field_enqueue,
            },
            display,
            || upload_wallpaper_texture(wallpaper_tex, img),
        )?;
        self.wallpaper_w = w;
        self.wallpaper_h = h;
        self.blur_dirty = true;
        Ok(())
    }

    pub fn has_pending_pbo_readback(&self) -> bool {
        // Only treat `pending_color_field_enqueue` as active when blur pyramid is already fresh;
        // if `blur_dirty` is still set (e.g. background surface unmapped/occluded), spinning at
        // 4ms would burn 250 Hz idle CPU without ever making progress.
        pbo_readback_is_pending(
            &self.pbo_in_flight,
            self.pending_color_field_enqueue,
            self.blur_dirty,
        )
    }

    /// Return the latest harvested `[top, right, bottom, left]` edge luminance p95 in `0..=1000`.
    pub fn edge_luma_p95_ubo_permille(&self) -> [u16; 4] {
        edge_luma_p95_to_permille(self.last_edge_luma_p95_ubo)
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
        let (w, h) = upload_wallpaper_texture(self.wallpaper_tex, img)?;
        self.wallpaper_w = w;
        self.wallpaper_h = h;
        self.blur_dirty = true;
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
}
