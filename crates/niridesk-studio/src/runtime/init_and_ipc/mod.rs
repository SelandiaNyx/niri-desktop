//! Runtime data snapshots, `<10ms` fast initialization, Tokio-to-GLib bridge,
//! ecosystem theme target probing, and fire-and-forget daemon IPC sender.
//!
//! - **Owns**: Thin facade coordinating:
//!   - `types`: [`StudioInitialData`], [`StudioRuntime`], and [`EcoSyncState`].
//!   - `eco_targets`: `$PATH` executable probing, XDG target path resolution, and
//!     9-app ecosystem sync status evaluation.
//!   - `workers`: application-scoped Tokio executor and write serialization.
//!   - `fast_init`: worker-side baseline for
//!     [`StudioRuntime::initialize_fast`].
//!   - `bridge_ipc`: full hydration entry, `primary_niri_output` selector,
//!     [`StudioRuntime::spawn_on_main`], and [`StudioRuntime::send_daemon_ipc`].
//! - **Does NOT own**: Cross-app theme file persistence (`sync_persist.rs`), async
//!   backend hydration (`hydrate.rs`), or resolved theme state (`theme_config.rs`).
//! - **Safety & Latency**: Zero subprocesses and zero `.unwrap()`/`.expect()` in
//!   production paths; all IPC writes are skipped in `read_only_mode` and bounded
//!   by a `500ms` timeout.

mod bridge_ipc;
mod eco_targets;
mod fast_init;
mod types;
mod workers;

pub(crate) use workers::StudioWorkers;

#[cfg(test)]
mod tests;

pub(super) use eco_targets::{evaluate_eco_targets, resolve_xdg_theme_targets};
pub use types::{EcoSyncState, StudioInitialData, StudioRuntime};
