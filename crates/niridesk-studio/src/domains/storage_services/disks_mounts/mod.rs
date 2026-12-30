//! Domain 7 Submodule Facade — Disk Partition Mounts, Physical SMART/NVMe Health, Read-Only
//! `/etc/fstab` Mount Table Inspector & Reviewed Cache/Trash Cleaner (`"disks-zram"` sub-tab):
//!
//! - `mounts_card`: `"storage-mounts"` passive inventory, per-mount usage and reviewed media actions.
//! - `smart_fstab_card`: `"storage-smart-fstab"` SMART/NVMe health & read-only `/etc/fstab` table.
//! - `cleaner_card`: `"storage-cleaner"` one-shot thumbnail or home trash review and confirmed cleanup.
//! - `tests`: single-language copy audit across storage cache and SMART/fstab labels.
//! - **Does NOT own**: ZRAM & maintenance guards (`zram_maint/`) or bootloader/Snapper (`boot_kernels/`).

mod cleaner_card;
mod system_cleaner;
mod mounts_card;
mod smart_fstab_card;
#[cfg(test)]
mod tests;

pub(super) use cleaner_card::build_cleaner_card;
pub(super) use system_cleaner::build_system_cleaner_card;
pub(super) use mounts_card::{
    MAX_ERROR_DISPLAY_CHARS, build_mounts_card, mount_summary, sanitize_display_text,
};
pub(super) use smart_fstab_card::build_smart_fstab_card;
