//! Read-only `$XDG_STATE_HOME/niridesk/*.json` state hydration and idempotent one-shot
//! SQLite `notification_history.json` migrator.
//!
//! Decomposed into cohesive submodules under `crates/niridesk-sys/src/apps_and_store/state_store/`:
//! - `mod.rs`: `UserDesktopState` aggregate struct and 100% backward-compatible `pub use` facade.
//! - `appearance.rs`: `MigratedLanguageState` and `MigratedAppearanceState` schemas & defaults.
//! - `wallpaper.rs`: `MigratedWallpaperState`, selection/audio/playlist types, and static fallback
//!   resolution (`resolved_static_backdrop`).
//! - `runtime_prefs.rs`: `MigratedPerformanceState`, `MigratedPowerState`, and
//!   `MigratedNightLightState` schemas, defaults, and `PerfMode` slug resolution.
//! - `loader.rs`: Strict bounded read-only JSON hydration (`read_json_or_default`) and idempotent
//!   SQLite notification history migration gated by `LEGACY_NOTIF_MIGRATION_KEY`.
//! - `tests.rs`: Focused unit tests covering defaults, partial/corrupt JSON degradation, fallback
//!   resolution, `PerfMode`/`GpuLaunchMode` mapping, and idempotent migration.
//!
//! - **Explicitly does NOT own**: Mutating user JSON state files (`system_ops`,
//!   `wallpaper_engine`) or SQLite schema/WAL lifecycle (`db.rs`).
//! - **Safety & degradation invariants**: Missing or corrupt JSON files degrade cleanly to typed
//!   defaults without creating, truncating, or deleting host files.

mod appearance;
mod loader;
mod runtime_prefs;
mod wallpaper;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::GpuLaunchMode;

pub use self::appearance::{MigratedAppearanceState, MigratedLanguageState};
pub use self::loader::{
    load_and_migrate_legacy_state, load_user_desktop_state, load_user_desktop_state_from,
};
pub use self::runtime_prefs::{
    MigratedNightLightState, MigratedPerformanceState, MigratedPowerState,
};
pub use self::wallpaper::{
    MigratedWallpaperState, WallpaperAudioPrefs, WallpaperPlaylist, WallpaperPlaylistItem,
    WallpaperSelection,
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UserDesktopState {
    pub language: MigratedLanguageState,
    pub appearance: MigratedAppearanceState,
    pub wallpaper: MigratedWallpaperState,
    pub performance: MigratedPerformanceState,
    pub power: MigratedPowerState,
    pub night_light: MigratedNightLightState,
    pub gpu_app_prefs: HashMap<String, GpuLaunchMode>,
}
