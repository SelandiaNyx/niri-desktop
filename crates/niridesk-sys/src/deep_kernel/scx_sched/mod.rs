//! Live `sched_ext` (`scx`) BPF scheduler probing and Polkit hot-switching
//! (`DefaultEevdf`, `ScxLavd`, `ScxBpfland`, `ScxRusty`, `ScxFlash`).
//!
//! # Responsibilities
//! - `model`: scheduler choice enum, slug/i18n metadata, and runtime status struct.
//! - `probe`: read-only `/sys/kernel/sched_ext`, binary, and systemd unit discovery.
//! - `render`: lossless `/etc/default/scx` and `/etc/scx_loader/config.toml` updaters.
//! - `switch`: validated Polkit hot-switch scripts with rollback and sysfs transition polling.
//!
//! # Non-Responsibilities
//! - Does NOT manage CPU cpufreq (`cpu_power.rs`), GPU PCIe/ReBAR (`pcie_rebar.rs`), or
//!   bootloader/Snapper operations (`bootloader_snapper/`).
//!
//! # Safety & Invariants
//! - Bounded `fs_safe::read_string_bounded_strict` reads protect `/etc` config mutations.
//! - Privileged transitions validate staged Polkit files and service units against a strict
//!   allowlist, backing up `/etc` configs and rolling back on `systemctl` failure.

mod model;
mod probe;
mod render;
mod switch;

#[cfg(test)]
mod tests;

pub use model::{ScxRuntimeStatus, ScxSchedulerChoice};
pub use probe::{parse_scx_active_choice, probe_scx_runtime, probe_scx_runtime_in};
pub(super) use render::{is_active_env_key, is_commented_env_key};
pub use render::{render_etc_default_scx, render_scx_loader_toml};
pub use switch::{
    build_scx_switch_polkit_args, switch_scx_scheduler_via_polkit, wait_for_scx_transition_in,
};
