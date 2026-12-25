//! Merged Freedesktop XDG Autostart scanner and transactional per-app toggle submodule.
//!
//! - **Submodule layout**:
//!   - `io_and_paths`: strict XDG/system autostart directory resolution, `validate_desktop_id`,
//!     Bidi/control/NUL sanitization, `O_NONBLOCK` bounded reads (`fs_safe`), symlink-safe atomic
//!     writes (`fs_safe`), and regular `.desktop` filename enumeration.
//!   - `ini_codec`: `[Desktop Entry]` INI parsing, locale fallback resolution, enabled-state
//!     evaluation, new-entry rendering, and autostart flag upsertion.
//!   - `manager`: merged system/user scanning (`scan_autostart_entries*`) and transactional
//!     enable/disable (`set_app_autostart*`).
//!   - `tests`: focused unit tests covering XDG/ID validation, Bidi/NUL sanitization, bounded
//!     non-blocking reads, INI parsing/rendering, symlink protection, and merge precedence.
//! - **Explicitly does NOT own**: Host firewall, container service Polkit controls, or terminal
//!   maintenance commands (`../system_controls.rs`).

mod ini_codec;
mod io_and_paths;
mod manager;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use io_and_paths::{
    default_system_autostart_dir, default_user_autostart_dir, validate_desktop_id,
};
pub use manager::{
    scan_autostart_entries, scan_autostart_entries_for_locale,
    scan_autostart_entries_for_locale_in, scan_autostart_entries_in, set_app_autostart,
    set_app_autostart_in,
};

/// Upper byte bound enforced when reading any system or user `.desktop` autostart file.
pub(super) const MAX_AUTOSTART_FILE_BYTES: usize = 256 * 1024;

/// Merged Freedesktop XDG Autostart entry across system (`/etc/xdg/autostart`) and user
/// (`$XDG_CONFIG_HOME/autostart`) directories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutostartEntry {
    pub desktop_id: String,
    pub name: String,
    pub comment: String,
    pub icon: Option<String>,
    pub exec: String,
    pub enabled: bool,
    pub is_system_provided: bool,
    pub user_override_path: Option<PathBuf>,
    pub source_path: PathBuf,
}
