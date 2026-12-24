//! Domain 6 Submodule — Live Network & Physical Disk I/O Waveforms Card (`"perf-net-disk-io"`).
//!
//! - **What this file owns**:
//!   - Thin facade exposing the card builder and pure metric formatters for `"perf-net-disk-io"`
//!     in Domain 6 sub-tab `"sensors"`:
//!     - `formatters`: pure SI throughput, IOPS, interface kind, and localized stat badge formatters.
//!     - `card`: `build_net_disk_io_card` with visibility-gated 1.5s sampling (`0` idle CPU when hidden).
//!     - `badges_and_waveform`: dual-series legend, per-NIC/per-disk badges & Cairo throughput plots.
//!     - `tests`: strict single-language copy & formatter unit tests.
//! - **Explicitly does NOT touch**: Never spawns `iftop`, `iotop`, `ss`, `iostat`, or `lsblk`, never
//!   hardcodes `nvme0n1`/`sda`/`eth0`, never starts periodic timers in `read_only_mode`, and never
//!   modifies `HardwareMonitor` or sibling Domain 6 cards.
//! - **Fault-isolation & safety boundaries**: All `/proc` & `/sys` reads execute off the GTK main
//!   thread via `coord.spawn_scoped` + `tokio::task::spawn_blocking`; dynamic interface names and
//!   drive models carry `"nd-user-content"` so strict single-language copy auditing remains 100%
//!   pure in both `zh_CN` and `en_US`.

mod badges_and_waveform;
mod card;
mod formatters;
#[cfg(test)]
mod tests;

pub use self::card::build_net_disk_io_card;
pub use self::formatters::{
    format_disk_metrics, format_disk_summary, format_iops_compact, format_net_summary,
    format_nic_kind_label, format_nic_metrics, format_rate_compact,
};
