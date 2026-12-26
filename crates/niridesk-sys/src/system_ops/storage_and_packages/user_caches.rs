//! Symlink-safe user cache inspection and cleanup (`~/.cache/thumbnails`, Trash).
//!
//! - **What this file owns**: `SafeCacheTarget`, `UserCacheInspection`, `inspect_user_caches`,
//!   `measure_dir_non_symlink`, `clean_user_cache`, and `clean_specific_cache_dir`.
//! - **Safety boundaries**: Strictly resolves XDG paths via `fs_safe::resolve_xdg_dir_strict`
//!   and refuses symlinks when measuring or deleting cache contents.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeCacheTarget {
    Thumbnails,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserCacheInspection {
    pub thumbnails_path: PathBuf,
    pub thumbnails_bytes: u64,
    pub thumbnails_files: usize,
    pub trash_path: PathBuf,
    pub trash_bytes: u64,
    pub trash_files: usize,
}

fn user_thumbnails_dir() -> Result<PathBuf, SystemOpsError> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_CACHE_HOME", ".cache")
        .map(|p| p.join("thumbnails"))
        .map_err(|e| {
            SystemOpsError::PermissionDenied(format!(
                "refusing cache access without trusted HOME/XDG_CACHE_HOME: {e}"
            ))
        })
}

fn user_trash_dir() -> Result<PathBuf, SystemOpsError> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")
        .map(|p| p.join("Trash"))
        .map_err(|e| {
            SystemOpsError::PermissionDenied(format!(
                "refusing trash access without trusted HOME/XDG_DATA_HOME: {e}"
            ))
        })
}

/// Measure byte size and file count of `~/.cache/thumbnails` and `~/.local/share/Trash` (never following symlinks).
pub fn inspect_user_caches() -> UserCacheInspection {
    let thumb_dir = user_thumbnails_dir().unwrap_or_default();
    let trash_dir = user_trash_dir().unwrap_or_default();
    let (thumbnails_bytes, thumbnails_files) = if thumb_dir.as_os_str().is_empty() {
        (0, 0)
    } else {
        measure_dir_non_symlink(&thumb_dir)
    };
    let (trash_bytes, trash_files) = if trash_dir.as_os_str().is_empty() {
        (0, 0)
    } else {
        measure_dir_non_symlink(&trash_dir)
    };
    UserCacheInspection {
        thumbnails_path: thumb_dir,
        thumbnails_bytes,
        thumbnails_files,
        trash_path: trash_dir,
        trash_bytes,
        trash_files,
    }
}

const MAX_CACHE_DEPTH: usize = 32;
const MAX_CACHE_ENTRIES: usize = 100_000;

pub(super) fn measure_dir_non_symlink(dir: &Path) -> (u64, usize) {
    let mut visited = 0_usize;
    measure_dir_non_symlink_inner(dir, 0, &mut visited)
}

fn measure_dir_non_symlink_inner(dir: &Path, depth: usize, visited: &mut usize) -> (u64, usize) {
    if depth > MAX_CACHE_DEPTH || *visited >= MAX_CACHE_ENTRIES {
        return (0, 0);
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (0, 0);
    }
    let mut bytes = 0_u64;
    let mut files = 0_usize;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if *visited >= MAX_CACHE_ENTRIES {
                break;
            }
            *visited = visited.saturating_add(1);
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    bytes = bytes.saturating_add(m.len());
                    files += 1;
                }
            } else if ft.is_dir() {
                let (b, f) = measure_dir_non_symlink_inner(&entry.path(), depth + 1, visited);
                bytes = bytes.saturating_add(b);
                files += f;
            }
        }
    }
    (bytes, files)
}

/// Safely empty `~/.cache/thumbnails` or `~/.local/share/Trash` (`files` + `info`), strictly refusing symlinks.
pub fn clean_user_cache(target: SafeCacheTarget) -> Result<u64, SystemOpsError> {
    let root = match target {
        SafeCacheTarget::Thumbnails => user_thumbnails_dir()?,
        SafeCacheTarget::Trash => user_trash_dir()?,
    };
    clean_specific_cache_dir(&root)
}

pub fn clean_specific_cache_dir(root: &Path) -> Result<u64, SystemOpsError> {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return Ok(0);
    };
    if meta.file_type().is_symlink() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing symlinked cache directory: {}",
            root.display()
        )));
    }
    if !meta.is_dir() {
        return Err(SystemOpsError::Validation(format!(
            "cache target is not a directory: {}",
            root.display()
        )));
    }
    let (freed_bytes, _) = measure_dir_non_symlink(root);
    clear_children_preserve_root(root, 0)?;
    Ok(freed_bytes)
}

fn clear_children_preserve_root(dir: &Path, depth: usize) -> std::io::Result<()> {
    if depth > MAX_CACHE_DEPTH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "cache directory nesting exceeded safety limit",
        ));
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten().take(MAX_CACHE_ENTRIES) {
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_symlink() || ft.is_file() {
            fs::remove_file(&path)?;
        } else if ft.is_dir() {
            clear_children_preserve_root(&path, depth + 1)?;
            fs::remove_dir(&path)?;
        }
    }
    Ok(())
}
