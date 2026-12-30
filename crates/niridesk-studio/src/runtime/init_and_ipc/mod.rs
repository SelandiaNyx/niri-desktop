//! Worker startup, hydration and IPC for Studio. A read-only window
//! may inspect status. Domain-specific editors own publication and undo.
//! Application discovery and file reads stay off the GTK thread.

mod bridge_ipc;
mod clock_seed;
mod fast_init;
mod types;
mod workers;

pub(crate) use workers::StudioWorkers;

#[cfg(test)]
mod tests;

pub use types::{StudioInitialData, StudioRuntime};
