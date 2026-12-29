//! Cross-app theme persistence, ecosystem target probing, dock/rail/stage/locale/timezone
//! persistence + IPC broadcast, and symlink-safe atomic JSON writer (`write_json_atomic`).
//!
//! - **Owns**: Thin facade coordinating:
//!   - `theme_sync`: 9-app theme pair persistence, `appearance.json` snapshot updates,
//!     `ReloadTheme` + `niri LoadConfigFile` dispatch, and read-only eco target probing.
//!   - `shell_prefs`: `DockEdge`, `RailStyle`, and stage residence/renderer policy
//!     persistence + shell IPC broadcast.
//!   - `locale_timezone`: `UiLocale` and clock timezone persistence to `language.json`
//!     plus interactive `timedate1` system timezone switching.
//!   - `atomic_json`: symlink-refusing, crash-safe JSON persistence (`write_json_atomic`).
//! - **Does NOT own**: Runtime initialization or IPC client setup (`init_and_ipc`),
//!   resolved theme calculation (`theme_config`), or async system hydration (`hydrate`).
//! - **Safety & Concurrency**: All mutating persistence flows bail out immediately in
//!   `read_only_mode`, serialize writes under `theme_write_lock`, bound daemon IPC calls
//!   with explicit timeouts, and contain zero `.unwrap()`/`.expect()` in production paths.

mod atomic_json;
pub(crate) mod locale_timezone;
mod shell_prefs;
mod theme_sync;

#[cfg(test)]
mod tests;

pub use atomic_json::write_json_atomic;
