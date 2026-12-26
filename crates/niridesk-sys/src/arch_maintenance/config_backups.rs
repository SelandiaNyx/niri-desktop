//! Containment-checked inspector and deleter for local `.bak` archives under
//! `$XDG_STATE_HOME/niridesk/config-backups/`.
//!
//! - **What this file owns**: Listing, reading, and deleting `.bak` files strictly contained
//!   inside a per-spec subdirectory under `config-backups/`.
//! - **Explicitly does NOT touch**: `/etc` scanning (`pac_files.rs`) or kernel module drop-ins
//!   (`kernel_modules.rs`).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::pac_files::{
    PacReadIssue, has_parent_dir_traversal, read_utf8_file_bounded, sanitize_display_path,
};
use crate::db::state_root_dir;
use crate::system_ops::SystemOpsError;

const MAX_BACKUP_SPEC_DIRS: usize = 512;
const MAX_BACKUP_FILES_PER_SPEC: usize = 256;
const MAX_TOTAL_BACKUP_ITEMS: usize = 4_096;
const MAX_BACKUP_LABEL_CHARS: usize = 128;

/// Metadata record for an individual `.bak` file stored under `config-backups/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredConfigBackupItem {
    pub spec_id: String,
    pub backup_id: String,
    pub created_at_ms: u64,
    pub byte_len: u64,
    pub backup_path: PathBuf,
}

/// List up to `limit` newest `.bak` files across all specs under
/// `$XDG_STATE_HOME/niridesk/config-backups/`.
pub fn list_all_config_backups(limit: usize) -> Vec<StoredConfigBackupItem> {
    let root = state_root_dir().join("config-backups");
    list_all_config_backups_in(&root, limit)
}

/// Testable backup archive scanner under `backups_root`.
pub fn list_all_config_backups_in(backups_root: &Path, limit: usize) -> Vec<StoredConfigBackupItem> {
    let Ok(spec_dirs) = fs::read_dir(backups_root) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for dir_entry in spec_dirs.flatten().take(MAX_BACKUP_SPEC_DIRS) {
        if items.len() >= MAX_TOTAL_BACKUP_ITEMS {
            break;
        }
        let dir_path = dir_entry.path();
        let Ok(dir_meta) = fs::symlink_metadata(&dir_path) else {
            continue;
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            continue;
        }
        let raw_spec_id = dir_entry.file_name().to_string_lossy().into_owned();
        let spec_id = sanitize_display_path(&raw_spec_id, MAX_BACKUP_LABEL_CHARS);
        let Ok(files) = fs::read_dir(&dir_path) else {
            continue;
        };
        for file_entry in files.flatten().take(MAX_BACKUP_FILES_PER_SPEC) {
            if items.len() >= MAX_TOTAL_BACKUP_ITEMS {
                break;
            }
            let fpath = file_entry.path();
            if fpath.extension().and_then(|e| e.to_str()) != Some("bak") {
                continue;
            }
            let Ok(fmeta) = fs::symlink_metadata(&fpath) else {
                continue;
            };
            if fmeta.file_type().is_symlink() || !fmeta.is_file() {
                continue;
            }
            let raw_backup_id = file_entry.file_name().to_string_lossy().into_owned();
            let created_at_ms = raw_backup_id
                .trim_end_matches(".bak")
                .parse::<u64>()
                .unwrap_or(0);
            let backup_id = sanitize_display_path(&raw_backup_id, MAX_BACKUP_LABEL_CHARS);
            items.push(StoredConfigBackupItem {
                spec_id: spec_id.clone(),
                backup_id,
                created_at_ms,
                byte_len: fmeta.len(),
                backup_path: fpath,
            });
        }
    }

    items.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.spec_id.cmp(&b.spec_id))
            .then_with(|| b.backup_id.cmp(&a.backup_id))
    });
    items.truncate(limit);
    items
}

fn validate_backup_item_path(backups_root: &Path, path: &Path) -> Result<PathBuf, SystemOpsError> {
    if !path.is_absolute()
        || has_parent_dir_traversal(path)
        || path.as_os_str().as_encoded_bytes().contains(&0)
        || backups_root.as_os_str().as_encoded_bytes().contains(&0)
        || path.as_os_str().as_encoded_bytes().ends_with(b"/")
        || path.extension().and_then(|e| e.to_str()) != Some("bak")
    {
        return Err(SystemOpsError::PermissionDenied(
            "invalid config backup path".into(),
        ));
    }
    let canon_root = fs::canonicalize(backups_root)
        .map_err(|_| SystemOpsError::PermissionDenied("config-backups root unavailable".into()))?;
    let parent = path
        .parent()
        .ok_or_else(|| SystemOpsError::PermissionDenied("missing backup spec folder".into()))?;
    let parent_meta = fs::symlink_metadata(parent)
        .map_err(|_| SystemOpsError::PermissionDenied("invalid backup spec folder".into()))?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err(SystemOpsError::PermissionDenied(
            "backup spec folder must be a real non-symlink directory".into(),
        ));
    }
    let canon_parent = fs::canonicalize(parent)
        .map_err(|_| SystemOpsError::PermissionDenied("invalid backup spec folder".into()))?;
    // Match `list_all_config_backups_in`: backups live strictly at depth 1 (`<root>/<spec>/<ts>.bak`).
    if canon_parent.parent() != Some(canon_root.as_path()) {
        return Err(SystemOpsError::PermissionDenied(
            "backup path escapes config-backups root".into(),
        ));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(
            "backup target must be a regular non-symlink .bak file".into(),
        ));
    }
    Ok(path.to_path_buf())
}

/// Read the UTF-8 contents of a stored `.bak` file under `$XDG_STATE_HOME/niridesk/config-backups/`.
pub fn read_stored_config_backup(path: &Path) -> Result<String, SystemOpsError> {
    let root = state_root_dir().join("config-backups");
    read_stored_config_backup_in(&root, path)
}

/// Testable containment-checked backup reader.
pub fn read_stored_config_backup_in(
    backups_root: &Path,
    path: &Path,
) -> Result<String, SystemOpsError> {
    let valid = validate_backup_item_path(backups_root, path)?;
    match read_utf8_file_bounded(&valid, true) {
        Ok(text) => Ok(text),
        Err(PacReadIssue::BinaryOrOversized) => Err(SystemOpsError::Validation(
            "backup payload is binary or exceeds preview size limit".into(),
        )),
        Err(PacReadIssue::PermissionDenied) => Err(SystemOpsError::PermissionDenied(
            "permission denied reading backup file".into(),
        )),
        Err(PacReadIssue::Unreadable) => Err(SystemOpsError::Io(std::io::Error::other(
            "failed reading backup file",
        ))),
    }
}

/// Delete a stored `.bak` file strictly contained under `$XDG_STATE_HOME/niridesk/config-backups/`.
pub fn delete_stored_config_backup(path: &Path) -> Result<(), SystemOpsError> {
    let root = state_root_dir().join("config-backups");
    delete_stored_config_backup_in(&root, path)
}

/// Testable containment-checked backup deleter.
pub fn delete_stored_config_backup_in(
    backups_root: &Path,
    path: &Path,
) -> Result<(), SystemOpsError> {
    let valid = validate_backup_item_path(backups_root, path)?;
    fs::remove_file(valid)?;
    Ok(())
}
