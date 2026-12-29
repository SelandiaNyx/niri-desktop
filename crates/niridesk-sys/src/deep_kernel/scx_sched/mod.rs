//! Bounded, read-only Linux sched_ext sysfs observations. Default policy
//! edits belong to system_ops::config_manager::scx_policy. A BPF ops name
//! cannot establish a service owner or authorize detaching a scheduler.

mod probe;
pub use probe::{ScxRuntimeStatus, probe_scx_runtime, probe_scx_runtime_in};

#[cfg(test)]
mod tests;
