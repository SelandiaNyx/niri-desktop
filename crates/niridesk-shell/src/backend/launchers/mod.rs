//! Supervised child-process launchers, capture tools, AI stream starter, and theme sync worker.
//!
//! Decomposed into cohesive submodules under `crates/niridesk-shell/src/backend/launchers/`:
//! - `studio_supervisor`: `niridesk-studio` lifecycle (`systemd-run --user --scope --slice=app.slice`
//!   isolation, `--tab`/`--card`/`--welcome` launch specs, and executable-bit PATH discovery).
//! - `session_and_capture`: detached `niridesk-lock` launcher, `ScreenRecorderState`, OCR, color
//!   picker, and AI chat completion stream starter.
//! - `theme_writer`: persistent `niridesk-theme-sync` worker coalescing burst theme swaps using
//!   strict `niridesk_sys::fs_safe` XDG resolution.
//! - `tests`: isolated tests covering detach survival, executable-bit checks, and theme targets.
//!
//! Explicitly does NOT own D-Bus protocols (`dbus_bridge.rs`), PipeWire/brightness
//! (`audio_brightness.rs`), Niri/telemetry workers (`telemetry_workers/`), or wallpaper rendering
//! (`wallpaper/`).

mod session_and_capture;
mod studio_supervisor;
mod theme_writer;

#[cfg(test)]
mod tests;

pub(super) use session_and_capture::{
    ScreenRecorderState, SessionLockerHandle, spawn_color_pick, spawn_screen_ocr, start_ai_stream,
};
pub(super) use studio_supervisor::StudioSupervisor;
#[cfg(test)]
pub(super) use studio_supervisor::{
    build_studio_launch_spec, build_studio_launch_spec_for_activation,
    build_studio_welcome_launch_spec, executable_in_path, should_spawn_cold_studio,
};
pub(super) use theme_writer::{ThemePairJob, spawn_persistent_theme_writer_worker};
