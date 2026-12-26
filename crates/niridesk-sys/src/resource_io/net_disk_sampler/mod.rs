//! Zero-subprocess `/proc/net/dev`, `/sys/class/net`, `/proc/diskstats`, and `/sys/block` sampler.
//!
//! - **What this module owns**: Thin facade re-exporting [`ResourceIoSampler`],
//!   [`compute_resource_io_snapshot`], [`parse_proc_net_dev`], [`classify_net_interface_in`],
//!   [`parse_proc_diskstats`], and [`discover_physical_whole_disks_in`].
//! - **Submodules**:
//!   - `sanitize`: bounds constants, bounded `O_NONBLOCK` `/proc` and sysfs readers, whitespace-first
//!     Bidi/control sanitizer, path-entry guard, and saturating finite delta math.
//!   - `proc_parse`: bounded `/proc/net/dev` and `/proc/diskstats` line parsers.
//!   - `sysfs_probe`: symlink-safe `/sys/class/net` classifier and `/sys/block` whole-disk probe.
//!   - `sampler`: stateful [`ResourceIoSampler`] and [`compute_resource_io_snapshot`].
//!   - `tests`: focused hardening unit tests for counter math, Bidi sanitization, caps, and symlinks.
//! - **Explicitly does NOT own**: Per-process FD or socket inspection (`process_sockets.rs`,
//!   `process_inspect.rs`), privileged mutations, or subprocess invocations.
//! - **Hardware-zero-hardcoding boundary**: Discovers NICs and physical whole disks dynamically;
//!   counter resets, wraps, non-finite inputs, or sub-20ms delta intervals saturate cleanly to `0.0`.

mod proc_parse;
mod sampler;
mod sanitize;
mod sysfs_probe;

#[cfg(test)]
mod tests;

pub use proc_parse::{parse_proc_diskstats, parse_proc_net_dev};
pub use sampler::{ResourceIoSampler, compute_resource_io_snapshot};
pub(super) use sanitize::sanitize_single_line;
pub use sysfs_probe::{classify_net_interface_in, discover_physical_whole_disks_in};
