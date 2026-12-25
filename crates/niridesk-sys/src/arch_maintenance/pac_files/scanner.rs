//! Bounded recursive `/etc` scanner for `*.pacnew` and `*.pacsave` files.
//!
//! - **What this file owns**: Breadth-first directory enumeration under `etc_root` with strict
//!   depth, entry-count, and per-directory memory bounds, pairing each discovered file with its
//!   live counterpart and generating Bidi-sanitized unified diffs.
//! - **Explicitly does NOT touch**: File mutation, backups, or Polkit invocation (`resolve.rs`).
//! - **Safety boundaries**: Never follows directory symlinks or leaf symlinks escaping `etc_root`;
//!   opens every file with `O_NOFOLLOW | O_NONBLOCK` (resolving in-tree symlinked live targets via
//!   contained `canonicalize` first); preserves raw `pac_path`/`live_path` while sanitizing display
//!   paths and `diff_text`; computes `identical` on raw UTF-8 strings.

use std::collections::VecDeque;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::system_ops::generate_unified_diff;

use super::sanitize::{sanitize_diff_text, sanitize_display_path};
use super::validate::{
    PacReadIssue, detect_pac_kind_and_live_name, has_parent_dir_traversal, is_protected_pac_path,
    read_utf8_file_bounded,
};
use super::{
    ETC_ROOT_PATH, MAX_DISPLAY_PATH_CHARS, MAX_HARD_SCAN_DEPTH, MAX_HARD_SCAN_ENTRIES,
    PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES, PacFileEntry, PacScanReport,
};

/// Scan host `/etc` (bounded depth `4`, bounded entries `16_384`) for `*.pacnew` and `*.pacsave`.
pub fn scan_pac_files() -> PacScanReport {
    scan_pac_files_in(Path::new(ETC_ROOT_PATH))
}

/// Scan `etc_root` using the default depth (`4`) and entry-count (`16_384`) bounds.
pub fn scan_pac_files_in(etc_root: &Path) -> PacScanReport {
    scan_pac_files_in_with_limits(etc_root, PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES)
}

/// Testable bounded recursive scanner for `*.pacnew` and `*.pacsave` files under `etc_root`.
///
/// Silently skips permission-denied root-only subdirectories and never follows directory symlinks
/// or symlinks escaping `etc_root`. Limits are clamped to hard safety ceilings.
pub fn scan_pac_files_in_with_limits(
    etc_root: &Path,
    max_depth: usize,
    max_entries: usize,
) -> PacScanReport {
    let mut report = PacScanReport::default();
    let max_depth = max_depth.min(MAX_HARD_SCAN_DEPTH);
    let max_entries = max_entries.min(MAX_HARD_SCAN_ENTRIES);

    let Ok(canon_etc) = fs::canonicalize(etc_root) else {
        return report;
    };
    if !canon_etc.is_dir() || max_entries == 0 {
        return report;
    }

    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((etc_root.to_path_buf(), 0));

    while let Some((dir, depth)) = queue.pop_front() {
        let remaining = max_entries.saturating_sub(report.scanned_entries);
        if remaining == 0 {
            report.truncated_by_limit = true;
            break;
        }
        // Re-verify non-root queued subdirectories are still real non-symlink directories.
        if depth > 0 {
            let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
                continue;
            };
            if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
                continue;
            }
        }
        let Ok(canon_dir) = fs::canonicalize(&dir) else {
            continue;
        };
        if !canon_dir.starts_with(&canon_etc) {
            continue;
        }

        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                if err.kind() == ErrorKind::PermissionDenied {
                    report.skipped_unreadable_dirs += 1;
                }
                continue;
            }
        };

        // Bound per-directory collection to `remaining` entries to prevent unbounded RAM usage
        // on hostile or runaway directories while keeping normal directories sorted.
        let mut children: Vec<PathBuf> = Vec::with_capacity(remaining.min(256));
        let mut dir_truncated = false;
        for entry in read_dir.flatten() {
            if children.len() >= remaining {
                dir_truncated = true;
                break;
            }
            children.push(entry.path());
        }
        children.sort();

        for path in children {
            if report.scanned_entries >= max_entries {
                report.truncated_by_limit = true;
                break;
            }
            report.scanned_entries += 1;

            if has_parent_dir_traversal(&path) || !path.starts_with(etc_root) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            // Never follow symlinks during `/etc` scan to prevent cycles or out-of-tree escapes.
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth < max_depth {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }

            if let Some(item) = inspect_pac_entry(etc_root, &canon_etc, &path) {
                report.entries.push(item);
            }
        }

        if dir_truncated {
            report.truncated_by_limit = true;
        }
    }

    report
        .entries
        .sort_by(|a, b| a.relative_pac_path.cmp(&b.relative_pac_path));
    report
}

/// Pair one discovered regular `.pacnew`/`.pacsave` file with its live target and build a
/// sanitized [`PacFileEntry`] while keeping raw `pac_path`/`live_path` intact.
fn inspect_pac_entry(etc_root: &Path, canon_etc: &Path, path: &Path) -> Option<PacFileEntry> {
    let fname = path.file_name().and_then(|s| s.to_str())?;
    let (kind, live_name) = detect_pac_kind_and_live_name(fname)?;

    let live_path = path.with_file_name(&live_name);
    if has_parent_dir_traversal(&live_path) || !live_path.starts_with(etc_root) {
        return None;
    }

    let raw_rel_pac = path
        .strip_prefix(etc_root)
        .unwrap_or(path)
        .to_string_lossy();
    let raw_rel_live = live_path
        .strip_prefix(etc_root)
        .unwrap_or(&live_path)
        .to_string_lossy();
    let rel_pac = sanitize_display_path(&raw_rel_pac, MAX_DISPLAY_PATH_CHARS);
    let rel_live = sanitize_display_path(&raw_rel_live, MAX_DISPLAY_PATH_CHARS);

    let is_sensitive_auth =
        is_protected_pac_path(etc_root, path) || is_protected_pac_path(etc_root, &live_path);

    let live_meta = fs::symlink_metadata(&live_path).ok();
    let live_exists = live_meta.is_some();
    // Resolve symlinked live targets inside `etc_root` once so the leaf read can always pass
    // `reject_symlink = true` (`O_NOFOLLOW | O_NONBLOCK`) with zero leaf-swap TOCTOU window.
    let live_read_path = if live_meta
        .as_ref()
        .is_some_and(|m| m.file_type().is_symlink())
    {
        let canon_live = fs::canonicalize(&live_path).ok()?;
        if !canon_live.starts_with(canon_etc) {
            return None;
        }
        canon_live
    } else {
        live_path.clone()
    };

    let mut requires_root_read = false;
    let mut is_binary = false;
    let mut identical = false;
    let mut diff_text = None;

    match read_utf8_file_bounded(path, true) {
        Ok(pac_txt) => {
            if live_exists {
                match read_utf8_file_bounded(&live_read_path, true) {
                    Ok(live_txt) => {
                        // Compare raw text so Bidi/control differences never masquerade as identical.
                        identical = live_txt == pac_txt;
                        let raw_diff = generate_unified_diff(&live_txt, &pac_txt, &rel_live);
                        diff_text = Some(sanitize_diff_text(&raw_diff));
                    }
                    Err(PacReadIssue::PermissionDenied) => requires_root_read = true,
                    Err(PacReadIssue::BinaryOrOversized) => is_binary = true,
                    Err(PacReadIssue::Unreadable) => {}
                }
            } else {
                let raw_diff = generate_unified_diff("", &pac_txt, &rel_live);
                diff_text = Some(sanitize_diff_text(&raw_diff));
            }
        }
        Err(PacReadIssue::PermissionDenied) => requires_root_read = true,
        Err(PacReadIssue::BinaryOrOversized) => is_binary = true,
        Err(PacReadIssue::Unreadable) => {}
    }

    Some(PacFileEntry {
        kind,
        pac_path: path.to_path_buf(),
        live_path,
        relative_pac_path: rel_pac,
        relative_live_path: rel_live,
        live_exists,
        requires_root_read,
        is_binary,
        is_sensitive_auth,
        identical,
        diff_text,
    })
}
