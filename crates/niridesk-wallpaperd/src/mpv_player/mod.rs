//! Direct `libmpv` playback & OpenGL render-context wrapper with VA-API -> auto -> software
//! fallback and native `MPV_EVENT_END_FILE` (`MPV_END_FILE_REASON_EOF`) signaling.
//!
//! - **What this module owns**: Thin facade coordinating [`types`], [`lifecycle`],
//!   [`controls_render`], and [`events`].
//! - **Does NOT own**: Low-level `dlopen`/FFI declarations (`crate::ffi::mpv`), EGL/GL shader
//!   composition (`crate::renderer`), or daemon orchestration (`crate::daemon`).
//! - **Safety & resource boundaries**: Bounds `pending_load_paths` and `entry_paths` caches to
//!   prevent unbounded growth across long sessions, guards non-finite double properties, and keeps
//!   every `// SAFETY:` and `/// # Safety` invariant explicitly documented.

mod controls_render;
mod events;
mod lifecycle;
mod types;

#[cfg(test)]
mod tests;

pub use lifecycle::{MpvPlayer, init_mpv_numeric_locale, verify_headless_mpv_lifecycle};
pub use types::{MpvError, MpvEvent, MpvInitConfig};
