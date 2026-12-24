//! Smart magnetic window-edge snapping backed by Niri IPC (`$NIRI_SOCKET` fast-path with
//! bounded `niri msg -j` CLI fallback) and graceful fallback to Wayland output bounds.
//!
//! ## Module Map
//! - `types`: Public geometry/target structs and raw Niri 26.04 JSON schemas.
//! - `ipc_query`: Direct `$NIRI_SOCKET` Unix-socket RPC fast-path and hardened CLI fallback.
//! - `solver`: `SnapSolver`, priority sorting, scrolling-strip reconstruction, and magnetism.

mod ipc_query;
mod solver;
mod types;

#[cfg(test)]
mod tests;

pub use solver::SnapSolver;
pub use types::{
    DEFAULT_SNAP_THRESHOLD_PX, DragSnapResult, RectF, SnapGuides, SnapTarget, SnapTargetKind,
};
