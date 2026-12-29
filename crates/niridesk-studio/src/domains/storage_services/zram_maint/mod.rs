//! Domain 7 Submodule — Visual ZRAM Compression Configurator & Background Maintenance Guards
//! (`storage-zram-maint` inside `"disks-zram"` sub-tab).
//!
//! ## Submodules
//! - `helpers`: preset tables, `/proc/swaps` dynamic ZRAM discovery, normalizers, and pill builder.
//! - `card`: readout grid, configurator UI, maintenance rows, and reactive status refresh.
//! - `card/maintenance`: separate service state and boot settings with verified receipts.
//! - `tests`: single-language copy audit and dynamic `/proc/swaps` parser unit tests.

mod card;
mod helpers;
#[cfg(test)]
mod tests;

pub(super) use self::card::build_zram_maint_card;
