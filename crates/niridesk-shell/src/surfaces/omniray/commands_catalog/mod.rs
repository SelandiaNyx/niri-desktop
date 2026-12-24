//! Unified OS Command & All-in-One Studio Settings Catalog for Omni-Ray (`Super+Space`).
//!
//! - [`actions`]: Instant OS-level desktop actions (`OS_ACTIONS`) with live state badges.
//! - [`studio_core`]: `StudioSettingEntry` schema and `Home` + Domains 1..=5 settings entries.
//! - [`studio_system`]: Domains 6..=10 + Wave E/T2/T3 settings entries and copy purity auditor.
//! - `tests`: single-language purity, uniqueness, and 100% Studio parity verification.
//!
//! Exposes a single compile-time concatenated `STUDIO_SETTINGS` slice with zero heap allocation
//! so `query_engine.rs` and `omniray/mod.rs` remain unchanged.

mod actions;
mod studio_core;
mod studio_system;

#[cfg(test)]
mod tests;

pub(crate) use actions::{OS_ACTIONS, OsActionEntry};
#[cfg(test)]
pub(crate) use actions::{OsActionKind, desktop_mode_live_badge_for_active};
pub(crate) use studio_core::StudioSettingEntry;
pub use studio_system::audit_command_catalog_copy;

use studio_core::STUDIO_SETTINGS_CORE;
use studio_system::STUDIO_SETTINGS_SYSTEM;

const STUDIO_SETTINGS_LEN: usize = STUDIO_SETTINGS_CORE.len() + STUDIO_SETTINGS_SYSTEM.len();

const fn build_studio_settings() -> [StudioSettingEntry; STUDIO_SETTINGS_LEN] {
    let mut out = [STUDIO_SETTINGS_CORE[0]; STUDIO_SETTINGS_LEN];
    let mut i = 0;
    while i < STUDIO_SETTINGS_CORE.len() {
        out[i] = STUDIO_SETTINGS_CORE[i];
        i += 1;
    }
    let mut j = 0;
    while j < STUDIO_SETTINGS_SYSTEM.len() {
        out[STUDIO_SETTINGS_CORE.len() + j] = STUDIO_SETTINGS_SYSTEM[j];
        j += 1;
    }
    out
}

const STUDIO_SETTINGS_ARRAY: [StudioSettingEntry; STUDIO_SETTINGS_LEN] = build_studio_settings();

/// Complete catalog of unique deep Studio settings entries (`Home` + all 10 domains).
pub(crate) const STUDIO_SETTINGS: &[StudioSettingEntry] = &STUDIO_SETTINGS_ARRAY;
