//! Symlink-safe atomic file writer, managed appearance block merger, bounded helper runner, and
//! string escaping primitives shared across all cross-ecosystem theme writers.
//!
//! - **Submodules**:
//!   - `mod.rs`: `DesignWriteError`, managed markers, strict-absolute `live_user_config_home`,
//!     and 100%-compatible re-exports.
//!   - `commands.rs`: `BoundedCommandOutcome`, `run_command_status_bounded`,
//!     `spawn_single_flight_bounded`.
//!   - `text_blocks.rs`: Escaping/sanitization (control & Unicode Bidi stripped) and managed block
//!     merge helpers.
//!   - `fs_atomic.rs`: Zero-TOCTOU `O_NOFOLLOW | O_NONBLOCK` reader, symlink target rejection, and
//!     atomic `fsync` + `rename` writer.
//!   - `tests.rs`: All 6 original tests plus 2 new hardening tests.
//! - **Safety**: Zero `unsafe`; enforces absolute Freedesktop XDG paths.

mod commands;
mod fs_atomic;
mod text_blocks;

#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

pub(crate) use self::commands::{
    BoundedCommandOutcome, run_command_status_bounded, spawn_single_flight_bounded,
};
pub(crate) use self::fs_atomic::{
    atomic_write_text, read_existing_non_symlink, read_existing_non_symlink_bytes,
    reject_if_symlink_target,
};
pub(crate) use self::text_blocks::{
    MANAGED_BEGIN, MANAGED_END, escape_lua_string, escape_quoted_string, sanitize_comment_token,
    sanitize_ini_unquoted, upsert_managed_block,
};

#[cfg(test)]
pub(crate) use self::fs_atomic::MAX_THEME_FILE_BYTES;

/// Error returned when rendering or atomically writing cross-application theme configurations.
#[derive(Debug, Error)]
pub enum DesignWriteError {
    #[error("I/O error writing theme file '{path}': {source}")]
    Io { path: PathBuf, source: io::Error },

    #[error("refusing to write through symlinked theme path '{0}'")]
    SymlinkRejected(PathBuf),

    #[error("invalid output scale {0} (expected finite 0.5..=4.0)")]
    InvalidScale(f64),
}

/// Resolve `$XDG_CONFIG_HOME` (falling back to `$HOME/.config`), enforcing the Freedesktop XDG
/// requirement that both environment values must be absolute paths.
pub(super) fn resolve_config_home_from(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(p) = xdg_config_home
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| Path::is_absolute(p))
    {
        return Some(p);
    }
    home.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| Path::is_absolute(p))
        .map(|h| h.join(".config"))
}

/// Resolve the active user's `$XDG_CONFIG_HOME` (falling back to `$HOME/.config`).
pub(crate) fn live_user_config_home() -> Option<PathBuf> {
    resolve_config_home_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}
