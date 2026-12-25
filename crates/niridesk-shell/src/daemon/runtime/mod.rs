//! Daemon process lifecycle entrypoints (`run_shell_daemon`, `run_self_test`,
//! `run_render_showcase`) and startup Mesa EGL / GSK shader & texture prewarm pipeline.
//!
//! ## Submodules
//! - [`prewarm`]: Startup EGL `/dmabuf:` buffer allocation & GSK shader prewarming with
//!   weak `FrameClock` references and drop-safe timeout/signal cleanup.
//! - [`sanitize`]: Panic-payload extraction with whitespace-first Unicode Bidi/control
//!   sanitization and UTF-8-safe byte caps.
//! - [`showcase`]: Headless/offscreen [`run_self_test`] and [`run_render_showcase`] modes
//!   with bounded CSS error collection and clamped render dimensions.
//! - [`pumps`]: `SIGTERM`/`SIGINT` watcher and panic-isolated `UiEvent`/`MainLoopIpcCall` pumps.
//! - [`daemon_loop`]: Production [`run_shell_daemon`] Tokio runtime, Unix IPC server,
//!   GTK4 `Application` activation loop, background timers, and graceful shutdown.
//!
//! ## What This Module Does NOT Own
//! - CLI flag parsing (`cli.rs`), surface widget layouts (`surfaces/`), or individual RPC/UI
//!   handlers (`ipc_dispatch`, `ui_events`, `domain_pipelines`).
//!
//! ## Concurrency & Shutdown Invariants
//! - Tokio async workers never mutate GTK widgets directly; all IPC requests and backend events
//!   cross onto the GTK4 main loop via unbounded `mpsc` channels consumed by `spawn_local`.
//! - Both `handle_ui_event` and `handle_ipc_request` run inside `std::panic::catch_unwind` so a
//!   single malformed payload cannot bring down the desktop shell daemon.
//! - On `SIGTERM` / `SIGINT`, [`run_shell_daemon`] cancels periodic timers, performs a passive
//!   SQLite WAL checkpoint, releases the `ApplicationHoldGuard`, shuts down the IPC server, and
//!   awaits backend shutdown up to 1200ms before exiting.

mod daemon_loop;
mod prewarm;
mod pumps;
mod sanitize;
mod showcase;

#[cfg(test)]
mod tests;

pub use daemon_loop::run_shell_daemon;
pub use showcase::{run_render_showcase, run_self_test};
