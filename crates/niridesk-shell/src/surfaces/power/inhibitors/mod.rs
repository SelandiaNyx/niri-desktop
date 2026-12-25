//! Pure system-probe, countdown state machine, and bounded subprocess helpers for
//! [`super::PowerOverlaySurface`].
//!
//! Responsibilities:
//! - Thin facade re-exporting cohesive, GLib-free helper submodules:
//!   - [`countdown`]: pure [`CountdownState`] / [`CountdownTick`] state machine.
//!   - [`probes`]: `/proc/uptime` parsing/formatting and `/sys/firmware/efi` presence check.
//!   - [`parse`]: `systemd-inhibit --list` JSON/plain parser and banner formatting.
//!   - [`proc_exec`]: absolute binary resolution and bounded `env_clear()` subprocess execution.
//!
//! Explicit non-responsibilities / safety boundaries:
//! - Zero GTK/GLib dependencies; safe to unit-test completely offscreen and in parallel.
//! - Never mutates process-global environment variables and never invokes `sudo`.
//! - Never touches user/system configuration files or spawns a shell.

mod countdown;
mod parse;
mod probes;
mod proc_exec;
#[cfg(test)]
mod tests;

pub(crate) use countdown::{CountdownState, CountdownTick};
pub(crate) use parse::{PowerInhibitor, format_inhibitor_banner};
#[cfg(test)]
pub(crate) use parse::parse_inhibitors_output;
pub(crate) use probes::{
    EFI_FIRMWARE_PATH, PROC_UPTIME_PATH, format_uptime_localized, has_efi_firmware_at,
    parse_proc_uptime_secs,
};
pub(crate) use proc_exec::{fetch_inhibitors_bounded, trigger_uefi_firmware_reboot};
#[cfg(test)]
pub(crate) use proc_exec::{
    INHIBITOR_MAX_BYTES, INHIBITOR_TIMEOUT, SYSTEM_BIN_DIRS, UEFI_REBOOT_TIMEOUT,
    fetch_inhibitors_bounded_from, resolve_system_bin, run_bounded_command,
    trigger_uefi_firmware_reboot_from,
};
