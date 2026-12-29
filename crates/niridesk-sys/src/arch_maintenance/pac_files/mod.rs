//! Residual package files under /etc. Automatic scans return names and metadata only.
//! Content is read on request without elevation. Only an immutable, reviewed
//! pair for an existing static SystemTarget can enter the config transaction.
//! No package file can be deleted, renamed, backed up separately or passed to root.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

mod pair;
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

// Keep the entire review renderable and below the diff generator's clipping limit.
const MAX_REVIEW_BYTES: usize = 128 * 1024;
const MAX_REVIEW_LINES: usize = 2_000;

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

/// A display hint, never authority. A fresh check binds both names before any read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacFileAccess {
    Compare,
    CandidateOnly,
    Protected,
    Unavailable,
}

/// No file content or guessed equality is included in a report, even for public files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacFileEntry {
    pub kind: PacFileKind,
    pub pac_path: PathBuf,
    pub live_path: PathBuf,
    pub relative_pac_path: String,
    pub relative_live_path: String,
    pub access: PacFileAccess,
}

/// Summary report returned by [`scan_pac_files`] / [`scan_pac_files_in`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacScanReport {
    pub entries: Vec<PacFileEntry>,
    pub skipped_unreadable_dirs: usize,
    pub scanned_entries: usize,
    pub truncated_by_limit: bool,
}

pub use resolve::{PacFileReview, PacReviewError, PacUndo};
pub use scanner::{scan_pac_files, scan_pac_files_in, scan_pac_files_in_with_limits};
pub use validate::validate_etc_pac_path;

// Shared internally with sibling `arch_maintenance::{config_backups, kernel_modules}`.
pub(super) use sanitize::sanitize_display_path;
pub(super) use validate::{PacReadIssue, has_parent_dir_traversal, read_utf8_file_bounded};
