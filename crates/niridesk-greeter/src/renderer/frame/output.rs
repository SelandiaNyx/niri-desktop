//! SHM buffer writer, offscreen PNG preview renderer, and damped shake re-export for
//! `niridesk-greeter::renderer::frame`.
//!
//! - **Owns**: `render_greeter_into_shm_buffer`, `render_greeter_preview_png`, and
//!   `compute_error_shake_px`.
//! - **Does NOT own**: Frame layout/drawing (`header_and_clock.rs`, `controls_and_footer.rs`).
//! - **Safety & degradation boundary**: Zero GTK/Adw dependencies. SHM buffer length and
//!   dimensions are checked without overflow via `check_shm_buffer_len` before creating the raw
//!   Cairo image surface; preview PNGs are written atomically with mode `0o600` and symlink
//!   rejection via `niridesk_sys::fs_safe`.

use std::path::Path;

use cairo::{Context, Format, ImageSurface};
use niridesk_lock::renderer::{RenderError, error_shake_offset_px};

use super::super::types_copy::{GreeterBackdropCache, GreeterFrameParams, GreeterHitMap};
use super::controls_and_footer::paint_greeter_frame;
use super::guards::check_shm_buffer_len;

/// Render a greeter frame directly into a pre-allocated Wayland `ARGB8888` byte slice
/// (`stride = phys_width * 4`) and return exact physical-pixel hit regions.
pub fn render_greeter_into_shm_buffer(
    shm_slice: &mut [u8],
    backdrop: &GreeterBackdropCache,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let (pw, ph) = backdrop.dimensions();
    let stride = check_shm_buffer_len(pw, ph, shm_slice.len())?;

    // SAFETY: `shm_slice` has at least `stride * ph` writable bytes and outlives `surf` + `flush()`.
    let raw_surf = unsafe {
        cairo::ffi::cairo_image_surface_create_for_data(
            shm_slice.as_mut_ptr(),
            Format::ARgb32.into(),
            pw,
            ph,
            stride,
        )
    };
    // SAFETY: `cairo_image_surface_create_for_data` returns an owned `cairo_surface_t*`.
    let surf = unsafe { ImageSurface::from_raw_full(raw_surf) }?;
    let hit_map = {
        let cr = Context::new(&surf)?;
        paint_greeter_frame(&cr, backdrop, params)?
    };
    surf.flush();
    Ok(hit_map)
}

/// Render an offscreen 4K PNG preview (`--preview-png <path>`) without connecting to Wayland or `greetd`.
pub fn render_greeter_preview_png(
    output_path: &Path,
    phys_width: i32,
    phys_height: i32,
    wallpaper_path: Option<&Path>,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let backdrop = GreeterBackdropCache::build(
        phys_width,
        phys_height,
        params.scale_factor,
        params.theme,
        wallpaper_path,
    )?;
    let surface = ImageSurface::create(Format::ARgb32, phys_width, phys_height)?;
    let hit_map = {
        let cr = Context::new(&surface)?;
        paint_greeter_frame(&cr, &backdrop, params)?
    };
    surface.flush();

    let mut png_bytes = Vec::new();
    surface.write_to_png(&mut png_bytes)?;
    niridesk_sys::fs_safe::atomic_write_bytes_strict(output_path, &png_bytes, 0o600, true)?;
    Ok(hit_map)
}

/// Re-export `niridesk-lock`'s damped shake helper for the Wayland animation loop.
pub fn compute_error_shake_px(
    elapsed_secs: f64,
    duration_secs: f64,
    reduced_motion: bool,
) -> f64 {
    error_shake_offset_px(elapsed_secs, duration_secs, reduced_motion)
}
