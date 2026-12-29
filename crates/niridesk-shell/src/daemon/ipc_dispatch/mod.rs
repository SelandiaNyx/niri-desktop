//! Unix socket IPC `DaemonRequest` -> `DaemonResponse` dispatcher and live GTK4 `MonkeyProbe`
//! executor running deterministically on the GTK4 main thread.
//!
//! ## What This Module Owns
//! - [`MainLoopIpcCall`]: correlated request + `oneshot` reply channel sent from Tokio IPC tasks
//!   onto the GTK4 main loop.
//! - `request_handlers/`: handles every [`DaemonRequest`] variant (split into surfaces/shell,
//!   media/perf/theme, and clock/cast/workspace submodules with shared boundary validators) and
//!   records microsecond dispatch latency into `model.last_dispatch_latency_us`.
//! - `desktop_modes`: compound `DesktopMode` profile switching, undo snapshot retention, and
//!   sub-OSD suppression guard.
//! - `monkey_probe`: handles every [`MonkeyAction`] stress/introspection operation against live
//!   GTK4 windows.
//!
//! ## What This Module Does NOT Own
//! - Unix domain socket bind/framing (`niridesk-ipc`) or Tokio signal handling (`runtime`).
//! - Internal `UiEvent` handling (`ui_events`, `domain_pipelines`) or CSS caching (`theme_engine`).
//!
//! ## Concurrency & Safety Invariants
//! - Runs strictly on the GTK4 main thread under `std::panic::catch_unwind` in `runtime.rs`.
//! - Never holds a `RefCell` borrow across `handle_ui_event`, `set_surface_visibility`, or
//!   `schedule_deferred_theme_housekeeping`.

mod desktop_modes;
mod monkey_probe;
mod request_handlers;

#[cfg(test)]
pub(super) use self::desktop_modes::handle_desktop_mode_with_dispatch;
pub(super) use self::desktop_modes::is_sub_osd_suppressed;
pub(super) use self::request_handlers::{MainLoopIpcCall, handle_ipc_call, handle_ipc_request};
