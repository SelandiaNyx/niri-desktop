//! Supervised child-process launchers, capture tools and AI stream starter.
//!
//! Decomposed into cohesive submodules under `crates/niridesk-shell/src/backend/launchers/`:
//! - `studio_supervisor`: `niridesk-studio` lifecycle (`systemd-run --user --scope --slice=app.slice`
//!   isolation, `--tab`/`--card`/`--welcome` launch specs, and executable-bit PATH discovery).
//! - `screen_recorder`: session-bound controls and verified completion receipts.
//! - `session_and_capture`: detached `niridesk-lock` launcher, OCR, color
//!   picker, and AI chat completion stream starter.
//! - `tests`: isolated tests covering detach survival and executable-bit checks.
//!
//! Explicitly does NOT own D-Bus protocols (`dbus_bridge/`), PipeWire/brightness
//! (`audio_brightness.rs`), Niri/telemetry workers (`telemetry_workers/`), or wallpaper rendering
//! (`wallpaper/`).

mod screen_recorder;
mod session_and_capture;
mod studio_supervisor;

#[cfg(test)]
mod tests;

pub(super) use screen_recorder::ScreenRecorderState;
pub(super) use session_and_capture::{
    SessionLockerHandle, spawn_color_pick, spawn_screen_ocr, start_ai_stream,
};
pub(super) use studio_supervisor::StudioSupervisor;
#[cfg(test)]
pub(super) use studio_supervisor::{
    build_studio_launch_spec, build_studio_launch_spec_for_activation,
    build_studio_welcome_launch_spec, executable_in_path, should_spawn_cold_studio,
};
