//! Native Cairo + Pango + GdkPixbuf 4K (`3840x2160` @ `1.25x` fractional-scale aware)
//! Spatial Glass v2 Swiss/Editorial lockscreen renderer with cached atmospheric wallpaper backdrop
//! and strict single-language (`UiLocale::ZhCn` / `UiLocale::EnUs`) typography.
//!
//! - **Owns**:
//!   - `types_copy.rs`: `AuthVisualState`, frame params, PAM error sanitizer, copy & animation math.
//!   - `status_media.rs`: Corner captions, battery badge, input status row & MPRIS now-playing pill.
//!   - `capsule_chrome.rs`: Footer pill, status badges, error feedback pill, capsule & padlock icon.
//!   - `frame.rs`: Frame compositor, SHM buffer writer & offscreen PNG preview renderer.
//!   - `tests.rs`: Unit tests for copy purity, backdrop cache, shake/pulse math & PNG output.
//! - **Does NOT own**: Wayland surface locking (`wayland_locker/`), PAM auth (`security.rs`),
//!   or state JSON loading (`state_loader.rs`).

mod capsule_chrome;
mod frame;
mod status_media;
#[cfg(test)]
mod tests;
mod types_copy;

pub use niridesk_backdrop::{BackdropCache, RenderError, load_wallpaper_pixbuf};
pub use self::frame::{
    paint_lockscreen_frame, paint_lockscreen_frame_full, paint_lockscreen_frame_with_detail,
    render_into_shm_buffer, render_into_shm_buffer_full, render_into_shm_buffer_with_detail,
    render_offscreen_preview_png,
};
pub use self::types_copy::{
    AuthVisualState, LockFrameExtras, LockFrameParams, collect_lockscreen_copy,
    error_shake_offset_px, sanitize_pam_error_message, verifying_pulse_factor,
};
