//! Arch `.pacnew` / `.pacsave` bounded `/etc` scanner, containment validator, and safe
//! Polkit-authenticated transactional resolver (`arch_maintenance::pac_files`).
//!
//! - **Submodule layout**:
//!   - `sanitize.rs` — Whitespace-first Bidi/control sanitization for display paths and diff text.
//!   - `validate.rs` — Containment checks, protected `/etc` auth/credential guards, and
//!     `O_NOFOLLOW | O_NONBLOCK` bounded UTF-8 file reading.
//!   - `scanner.rs` — Bounded breadth-first `/etc` scanner with symlink-cycle/escape immunity.
//!   - `resolve.rs` — Backup-first preparation and hardened Polkit `pkexec` argv builders/runners.
//!   - `tests.rs` — Focused unit tests for sanitization, bounds, protected paths, and script guards.
//! - **Explicitly does NOT touch**: Kernel modules (`../kernel_modules.rs`) or backup archive
//!   pruning (`../config_backups.rs`); never modifies `pac_path`/`live_path` raw values passed to
//!   Polkit argv.
//! - **Safety boundaries**: Enforces strict depth/entry/byte bounds, `O_NOFOLLOW | O_NONBLOCK`
//!   zero-TOCTOU reads, explicit protection for `/etc/{shadow,passwd,sudoers,polkit-1,crypttab}`
//!   and related auth files, and symlink refusal in both Rust validation and Polkit apply scripts.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

mod resolve;
mod sanitize;
mod scanner;
mod validate;

#[cfg(test)]
mod tests;

pub const ETC_ROOT_PATH: &str = "/etc";
pub const PACNEW_SCAN_MAX_DEPTH: usize = 4;
pub const PACNEW_SCAN_MAX_ENTRIES: usize = 16_384;
pub(super) const MAX_HARD_SCAN_DEPTH: usize = 16;
pub(super) const MAX_HARD_SCAN_ENTRIES: usize = 65_536;
pub(super) const MAX_PAC_FILE_BYTES: usize = 1024 * 1024;
pub(super) const MAX_DISPLAY_PATH_CHARS: usize = 512;

/// Hardened Polkit apply script enforcing non-symlink parent dirs, regular non-symlink source,
/// non-symlink/non-directory target (and regular target when replacing), and `--` option guards.
pub(super) const APPLY_PACNEW_PKEXEC_SCRIPT: &str = concat!(
    "[ -n \"$1\" ] && [ -n \"$2\" ] && [ \"$1\" != \"$2\" ] && ",
    // Append a sentinel before closing `$(...)` so trailing `\n` in a parent directory name
    // is never silently stripped by POSIX command substitution.
    "p1=$(dirname -- \"$1\" && printf .) && p1=${p1%??} && ",
    "p2=$(dirname -- \"$2\" && printf .) && p2=${p2%??} && ",
    "[ -n \"$p1\" ] && [ -n \"$p2\" ] && ",
    "[ -d \"$p1\" ] && [ ! -L \"$p1\" ] && [ -d \"$p2\" ] && [ ! -L \"$p2\" ] && ",
    "[ ! -L \"$1\" ] && [ -f \"$1\" ] && ",
    "[ ! -L \"$2\" ] && [ ! -d \"$2\" ] && ",
    "if [ -e \"$2\" ]; then [ ! -L \"$2\" ] && [ -f \"$2\" ] || exit 1; ",
    "chmod --reference=\"$2\" -- \"$1\" && chown --reference=\"$2\" -- \"$1\"; fi && ",
    "mv -f -- \"$1\" \"$2\""
);

/// Package-upgrade residual config file type under `/etc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacFileKind {
    Pacnew,
    Pacsave,
}

impl PacFileKind {
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Pacnew => ".pacnew",
            Self::Pacsave => ".pacsave",
        }
    }
}

/// Discovered `.pacnew` or `.pacsave` file paired with its live target under `/etc`.
///
/// `pac_path` and `live_path` remain raw filesystem paths for Polkit operations;
/// `relative_pac_path`, `relative_live_path`, and `diff_text` are Bidi/control-sanitized for UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacFileEntry {
    pub kind: PacFileKind,
    pub pac_path: PathBuf,
    pub live_path: PathBuf,
    pub relative_pac_path: String,
    pub relative_live_path: String,
    pub live_exists: bool,
    pub requires_root_read: bool,
    pub is_binary: bool,
    pub is_sensitive_auth: bool,
    pub identical: bool,
    pub diff_text: Option<String>,
}

/// Summary report returned by [`scan_pac_files`] / [`scan_pac_files_in`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacScanReport {
    pub entries: Vec<PacFileEntry>,
    pub skipped_unreadable_dirs: usize,
    pub scanned_entries: usize,
    pub truncated_by_limit: bool,
}

pub use resolve::{
    apply_pacnew_via_polkit, build_apply_pacnew_polkit_args, build_remove_pac_polkit_args,
    prepare_pac_remove_in, prepare_pacnew_apply_in, remove_pac_file_via_polkit,
};
pub use scanner::{scan_pac_files, scan_pac_files_in, scan_pac_files_in_with_limits};
pub use validate::validate_etc_pac_path;

// Shared internally with sibling `arch_maintenance::{config_backups, kernel_modules}`.
pub(super) use sanitize::sanitize_display_path;
pub(super) use validate::{PacReadIssue, has_parent_dir_traversal, read_utf8_file_bounded};
