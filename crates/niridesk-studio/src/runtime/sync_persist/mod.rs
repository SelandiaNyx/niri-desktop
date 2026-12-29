//! User preferences and read-only status. The appearance controller serializes
//! user intent and dispatches only revision-bound daemon reloads.
//!   - `locale_timezone`: `UiLocale` and clock timezone persistence to `language.json`
//!     plus interactive `timedate1` system timezone switching.
//!   - `night_light`: generation-scoped reads, checked edits and undo with a read-only
//!     shell refresh after a confirmed save.
//!   - `atomic_json`: symlink-refusing, crash-safe JSON persistence (`write_json_atomic`).
//! - **Does NOT own**: Runtime initialization or IPC client setup (`init_and_ipc`),
//!   resolved theme calculation (`theme_config`), or async system hydration (`hydrate`).
//! - **Safety & Concurrency**: All mutating persistence flows bail out immediately in
//!   `read_only_mode`. Independent document
//!   editors use their own transactions. IPC waits always have a timeout.

pub(crate) mod appearance;
mod atomic_json;
pub(crate) mod locale_timezone;
pub(crate) mod night_light;
mod shell_prefs;
mod theme_sync;

#[cfg(test)]
mod tests;

pub use atomic_json::write_json_atomic;
