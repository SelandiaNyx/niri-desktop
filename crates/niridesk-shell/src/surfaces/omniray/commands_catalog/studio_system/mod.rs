//! Domains 6..=10 + Wave E/T2/T3 Omni-Ray deep-jump entries and catalog copy/safety auditor.
//!
//! # Responsibilities
//! - Owns static Studio deep-jump descriptors for Domains 6..=10 and Wave E/T2/T3 extensions,
//!   broken down into focused submodules (`perf_and_storage`, `packages_notif_configs`,
//!   `wave_extensions`).
//! - Concatenates all submodule slices at compile time into [`STUDIO_SETTINGS_SYSTEM`] with zero
//!   heap allocation so `commands_catalog/mod.rs` keeps its exact `const` interface.
//! - Re-exports [`audit_command_catalog_copy`] from [`audit`] for startup and test verification.
//!
//! # Boundaries & Fallbacks
//! - Does not define `Home` + Domains 1..=5 entries (owned by `studio_core`).
//! - Does not perform runtime I/O, IPC, or unsafe operations.
//! - Preserves 100% existing `card_id`, `StudioTab`, icon, keyword, and pure single-language copy.

mod audit;
mod packages_notif_configs;
mod perf_and_storage;
mod wave_extensions;

#[cfg(test)]
mod tests;

use super::studio_core::StudioSettingEntry;

pub use audit::audit_command_catalog_copy;

use packages_notif_configs::ENTRIES_PACKAGES_NOTIF_CONFIGS;
use perf_and_storage::ENTRIES_PERF_AND_STORAGE;
use wave_extensions::ENTRIES_WAVE_EXTENSIONS;

const SYSTEM_SETTINGS_LEN: usize = ENTRIES_PERF_AND_STORAGE.len()
    + ENTRIES_PACKAGES_NOTIF_CONFIGS.len()
    + ENTRIES_WAVE_EXTENSIONS.len();

const fn build_studio_settings_system() -> [StudioSettingEntry; SYSTEM_SETTINGS_LEN] {
    let mut out = [ENTRIES_PERF_AND_STORAGE[0]; SYSTEM_SETTINGS_LEN];
    let mut cursor = 0;

    let mut i = 0;
    while i < ENTRIES_PERF_AND_STORAGE.len() {
        out[cursor] = ENTRIES_PERF_AND_STORAGE[i];
        cursor += 1;
        i += 1;
    }

    let mut j = 0;
    while j < ENTRIES_PACKAGES_NOTIF_CONFIGS.len() {
        out[cursor] = ENTRIES_PACKAGES_NOTIF_CONFIGS[j];
        cursor += 1;
        j += 1;
    }

    let mut k = 0;
    while k < ENTRIES_WAVE_EXTENSIONS.len() {
        out[cursor] = ENTRIES_WAVE_EXTENSIONS[k];
        cursor += 1;
        k += 1;
    }

    out
}

const STUDIO_SETTINGS_SYSTEM_ARRAY: [StudioSettingEntry; SYSTEM_SETTINGS_LEN] =
    build_studio_settings_system();

/// Domains 6..=10 + Wave E/T2/T3 Studio setting entries (concatenated at compile time in `mod.rs`).
pub(super) const STUDIO_SETTINGS_SYSTEM: &[StudioSettingEntry] = &STUDIO_SETTINGS_SYSTEM_ARRAY;
