//! Merged Freedesktop XDG Autostart scanner and transactional per-app toggle submodule.
//!
//! - **Submodule layout**:
//!   - `io_and_paths`: strict XDG/system autostart directory resolution, `validate_desktop_id`,
//!     Bidi/control/NUL sanitization, `O_NONBLOCK` bounded reads (`fs_safe`),
//!     and regular `.desktop` filename enumeration.
//!   - `ini_codec`: `[Desktop Entry]` INI parsing, locale fallback resolution, enabled-state
//!     evaluation, new-entry rendering, and autostart flag upsertion.
//!   - `conditions`: inspect executable and session prerequisites without launching anything.
//!   - `evidence`: bind an observed login rule to its command and first effective system file.
//!   - `transaction`: verify observed sources, persist single-entry undo and guard publication.
//!   - `manager`: merged system/user scanning (`scan_autostart_entries*`) and transactional
//!     enable/disable (`set_app_autostart*`).
//!   - `tests`: focused unit tests covering XDG/ID validation, Bidi/NUL sanitization, bounded
//!     non-blocking reads, INI parsing/rendering, symlink protection, and merge precedence.
//! - **Explicitly does NOT own**: Host firewall, container service Polkit controls, or terminal
//!   maintenance commands (`../system_controls.rs`).

mod conditions;
mod evidence;
mod ini_codec;
mod io_and_paths;
mod manager;
mod transaction;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use io_and_paths::{
    default_system_autostart_dir, default_user_autostart_dir, validate_desktop_id,
};
pub use evidence::AutostartCreation;
pub use manager::{
    scan_autostart_entries, scan_autostart_entries_for_locale,
    scan_autostart_entries_for_locale_in, scan_autostart_entries_in, set_app_autostart,
    set_app_autostart_in, undo_app_autostart, undo_app_autostart_in,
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
    /// Configured intent. A desktop or executable condition may still prevent login launch.
    pub enabled: bool,
    #[serde(default)]
    pub restriction: Option<AutostartRestriction>,
    #[serde(default)]
    pub can_undo: bool,
    pub is_system_provided: bool,
    pub user_override_path: Option<PathBuf>,
    pub source_path: PathBuf,
    /// Process-local proof from the scan. Never reconstruct a writable row from JSON.
    #[serde(skip)]
    pub review: Option<evidence::Review>,
}

/// Known login conditions. The scanner never starts a process to test an executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutostartRestriction {
    OtherDesktop,
    MissingExecutable,
    SkippedByGenerator,
    MissingType,
    LinkedFile,
    /// A desktop-specific condition or an ambiguous prerequisite needs
    /// evaluation by the login service. Configured does not mean running.
    Conditional,
}
