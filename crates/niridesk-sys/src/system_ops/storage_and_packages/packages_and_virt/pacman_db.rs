//! Local Arch Linux `pacman` database parser and directory scanner.
//!
//! - **What this file owns**: `InstalledPackageInfo`, `ArchPackageReport`,
//!   `parse_pacman_desc_entry`, and `scan_installed_pacman_packages`.
//! - **Explicitly does NOT do**: Does not spawn `pacman` or modify `/var/lib/pacman/local`.
//! - **Safety boundaries**: Pure read-only parsing that ignores malformed entries, skips
//!   non-directory entries in the DB root, and returns an empty list when the DB root is unreadable.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::super::systemd_journal::sanitize_single_line_text;
use super::optional_tools::OptionalToolInfo;

const MAX_PACMAN_DB_ENTRIES: usize = 20_000;

/// Metadata for a single package parsed from `/var/lib/pacman/local/<pkg>/desc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPackageInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed_size_bytes: u64,
    pub explicit: bool,
    pub foreign: bool,
    pub orphan: bool,
}

/// Consolidated read-only snapshot of the Arch Linux package ecosystem on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchPackageReport {
    pub installed_count: usize,
    pub orphan_packages: Vec<String>,
    pub pacman_cache_bytes: u64,
    /// Unchecked and failed probes must not look like a verified zero.
    #[serde(default)]
    pub update_status: super::RepositoryUpdateStatus,
    pub pending_repo_updates: Vec<String>,
    pub aur_helper: Option<String>,
    pub optional_tools: Vec<OptionalToolInfo>,
    #[serde(default)]
    pub installed_packages: Vec<InstalledPackageInfo>,
}

/// Parse a single `/var/lib/pacman/local/<pkg>/desc` file cleanly without spawning `pacman`.
pub fn parse_pacman_desc_entry(
    raw: &str,
    foreign: &HashSet<String>,
    orphans: &HashSet<String>,
) -> Option<InstalledPackageInfo> {
    let mut name = String::new();
    let mut version = String::new();
    let mut description = String::new();
    let mut installed_size_bytes = 0_u64;
    let mut explicit = true;

    let mut current_section: Option<&str> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            current_section = None;
            continue;
        }
        if trimmed.starts_with('%') && trimmed.ends_with('%') {
            current_section = Some(trimmed);
            continue;
        }
        // Keep only the first line for scalar fields so stray lines never overwrite identity data.
        match current_section {
            Some("%NAME%") if name.is_empty() => name = sanitize_single_line_text(trimmed, 128),
            Some("%VERSION%") if version.is_empty() => {
                version = sanitize_single_line_text(trimmed, 128);
            }
            Some("%DESC%") if description.is_empty() => {
                description = sanitize_single_line_text(trimmed, 512);
            }
            Some("%SIZE%") => {
                if let Ok(sz) = trimmed.parse::<u64>() {
                    installed_size_bytes = sz;
                }
            }
            Some("%REASON%") if trimmed == "1" => {
                // In pacman's local desc format, `%REASON%` = 1 marks installed-as-dependency.
                explicit = false;
            }
            _ => {}
        }
    }
    if name.trim().is_empty() {
        return None;
    }
    let is_foreign = foreign.contains(&name);
    let is_orphan = orphans.contains(&name);
    Some(InstalledPackageInfo {
        name,
        version,
        description,
        installed_size_bytes,
        explicit,
        foreign: is_foreign,
        orphan: is_orphan,
    })
}

/// Scan a pacman local DB root directory and sort explicit packages first, then alphabetically.
pub(super) fn scan_installed_pacman_packages(
    local_db_root: &Path,
    foreign: &HashSet<String>,
    orphans: &HashSet<String>,
) -> Vec<InstalledPackageInfo> {
    let Ok(entries) = fs::read_dir(local_db_root) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(1400);
    for item in entries.flatten().take(MAX_PACMAN_DB_ENTRIES) {
        if !item.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let desc_path = item.path().join("desc");
        if let Ok(raw) =
            crate::fs_safe::read_string_bounded_strict(&desc_path, 256 * 1024, true)
            && let Some(pkg) = parse_pacman_desc_entry(&raw, foreign, orphans)
        {
            out.push(pkg);
        }
    }
    out.sort_unstable_by(|a, b| {
        b.explicit
            .cmp(&a.explicit)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}
