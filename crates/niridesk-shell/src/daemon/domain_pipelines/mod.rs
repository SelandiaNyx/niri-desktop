//! Shell domain pipelines executed on the GTK4 main loop: clipboard SQLite WAL ingestion &
//! desktop app launching, SwayNC notification rule evaluation & drawer/toast sync, mixed-media
//! wallpaper handoff, screen recording/OCR capture feedback, and AI Assistant session streaming.
//!
//! Decomposed into cohesive submodules:
//! - `ingestion`: `ShellCoordinator::{ingest_clipboard_bytes, ingest_notification}`.
//! - `wallpaper_color`: adaptive scrim CSS math, temporal OKLCH damper, pixbuf color extraction,
//!   and `sync_adaptive_scrim_provider`.
//! - `wallpaper_events`: `handle_wallpaper_ui_event` (cycling, apply, 650ms external handoff) and
//!   `cancel_wallpaper_hide_timer`.
//! - `media_capture_clip`: `handle_media_or_capture_event` & `handle_app_or_clipboard_event`.
//! - `notifications`, `assistant`: drawer actions and session-scoped streaming.
//! - `clipboard`, `launcher`: storage completions and verified app launches.
//!
//! - **Explicitly does NOT own**: Layer-Shell window presentation/unmaps (`surfaces_lifecycle`),
//!   CSS provider compilation (`theme_engine`), IPC framing (`ipc_dispatch`), or Tokio loops.

mod clipboard;
mod ingestion;
mod launcher;
mod media_capture_clip;
mod notifications;
mod assistant;
mod wallpaper_color;
mod wallpaper_events;

pub(super) use media_capture_clip::{handle_app_or_clipboard_event, handle_media_or_capture_event};
pub(super) use assistant::handle_ai_ui_event;
pub(super) use notifications::handle_notification_ui_event;
#[cfg(test)]
pub(crate) use wallpaper_color::{
    MAX_ADAPTIVE_SCRIM_BOOST, adaptive_scrim_opacity_boost, generate_adaptive_scrim_css,
    is_stale_wallpaper_color_result, permille_to_unit_f32, should_apply_damped_seed,
    should_persist_dynamic_seeds, step_wallpaper_color_damper, unit_f32_to_permille,
};
pub(in crate::daemon) use wallpaper_events::cancel_wallpaper_hide_timer;
pub(super) use wallpaper_events::handle_wallpaper_ui_event;
