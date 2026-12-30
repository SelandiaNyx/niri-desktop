//! Wayland protocol `Dispatch` implementations and compositor state tracking for `niridesk-stage`.
//!
//! Decomposed into cohesive submodules:
//! - `state`: Surface/scale/feedback enums, `StageWaylandState`, safe clamping and bounded input queues.
//! - `registry_output`: `wl_registry`, `wl_output`, background-effect capabilities, presentation, and dmabuf feedback.
//! - `surfaces_and_input`: `wl_seat`, `wl_pointer`, `zwlr_layer_surface_v1`, fractional scale, and frame callbacks.
//! - `tests`: Clamping, overflow, non-finite pointer coordinate, and queue-bound regression tests.
//!
//! - **Explicitly does NOT touch**: EGL setup, IPC server polling, or `/proc/self` smoke metrics.
//! - **Isolation**: Zero-GTK / Zero-`tokio`.

mod logical_outputs;
mod rail_views;
mod registry_output;
mod state;
mod surfaces_and_input;

#[cfg(test)]
mod tests;

pub(super) use state::{FeedbackSource, ScaleTarget, StageWaylandState, SurfaceKind};
