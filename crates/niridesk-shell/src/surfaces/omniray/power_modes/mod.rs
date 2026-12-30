//! Bounded non-blocking `$HOME` file quick-jump (`.`), UID-filtered `/proc` user process
//! quick-manager (`!`), and CJK-fair fuzzy/acronym window matching for Omni-Ray Power Modes 2.0.
//!
//! ## Submodules
//! - `file_jump`: iterative bounded `$HOME` BFS (`depth <= 4`, `1500` entries, `250ms`), symlink
//!   skipping, and detached `gio open --` / `xdg-open` fallback launcher (leading-dash `./` guard).
//! - `proc_list`: bounded stat/status snapshots, owner checks and PID/name filtering.
//!   Arguments are never loaded into launcher search or preview data.
//! - `fuzzy_score`: character-count-fair CJK/ASCII fuzzy & acronym window/text scoring.
//! - `tests`: unit tests covering bounds, Bidi sanitization, CJK scoring, and PID guards.
//!
//! - **Explicitly does NOT own**: Daemon background indexing (0 idle daemons!), `state.rs` events,
//!   or GTK4 widget rendering (`list_rendering.rs`).

mod file_jump;
mod fuzzy_score;
mod proc_list;
#[cfg(test)]
mod tests;

pub(crate) use file_jump::{
    FileSearchResult, open_path_detached, resolve_safe_home_dir, search_home_files_bounded,
};
pub(crate) use fuzzy_score::score_window_fuzzy;
pub(crate) use proc_list::{
    MAX_PROC_SNAPSHOT_ITEMS, ProcessChoice, UserProcessEntry, filter_cached_user_processes,
    format_rss_human, list_user_processes,
};
