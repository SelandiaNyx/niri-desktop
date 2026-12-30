//! Home Submodule — Editorial Overview Card, Hardware/Procfs Probes & Live Meters (`"home-overview"`).
//!
//! ## Submodules
//! - `facts`: weakly bound overview tiles and one background sample per rebuild.
//! - `probes`: bounded `64 KiB` procfs/os-release readers, `MemAvailable -> MemFree` fallback,
//!   uptime/GPU selectors, and single-language formatters.
//! - `sanitize`: whitespace-first Bidi/control sanitization and bounded display formatters for
//!   raw OS, hostname, kernel, CPU, GPU, and Niri version text.
//! - `tiles`: `OverviewStatKind`, `StatTile`, `build_stat_tile`, `set_raw_text`, `set_meter`,
//!   and `apply_gpu_to_labels`.
//! - `card_build`: `"home-overview"` card assembly using `glib::WeakRef` for async GPU fallback.
//! - `tests`: unit tests covering procfs parsing, sanitization, GPU preference, copy purity,
//!   and deep links.

mod card_build;
mod facts;
mod probes;
mod sanitize;
#[cfg(test)]
mod tests;
mod tiles;

pub(super) use card_build::build_overview_card;
pub use probes::{
    format_uptime, parse_cpuinfo_model, parse_meminfo_total_available,
    parse_os_release_pretty_name, parse_uptime_secs, pick_primary_gpu,
};
pub use tiles::OverviewStatKind;
