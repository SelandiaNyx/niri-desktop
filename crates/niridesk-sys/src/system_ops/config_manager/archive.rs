//! Read-only legacy .bak browser. Derive the directory and timestamped name
//! again from the current document, never from a path in UI metadata. These
//! records have no trustworthy post-write revision and cannot authorize undo.

use super::{
    ConfigBackupMeta, ConfigDocument, ConfigFilesManager, MAX_CONFIG_BACKUPS_PER_SPEC,
    MAX_CONFIG_FILE_BYTES, SystemOpsError,
    backups::{MAX_BACKUP_DIR_SCAN_ITEMS, sanitize_backup_dir_name},
    path_guard::denied,
};
use crate::fs_safe::{effective_uid, transaction::Directory};
use std::os::unix::fs::MetadataExt;
use std::{fs, io, path::PathBuf};

impl ConfigFilesManager {
    fn archive_dir(&self, spec_id: &str) -> PathBuf {
        self.backups_root.join(sanitize_backup_dir_name(spec_id))
    }

    pub fn list_backups(&self, spec_id: &str) -> Vec<ConfigBackupMeta> {
        let path = self.archive_dir(spec_id);
        let Ok(dir) = Directory::open(&path, effective_uid()) else {
            return vec![];
        };
        if dir.require_private().is_err() {
            return vec![];
        }
        let Ok(entries) = fs::read_dir(&path) else {
            return vec![];
        };
        let mut rows = Vec::new();
        for item in entries.take(MAX_BACKUP_DIR_SCAN_ITEMS).flatten() {
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            let Some(ts) = name
                .strip_suffix(".bak")
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            if format!("{ts}.bak") != name {
                continue;
            }
            let Ok(m) = fs::symlink_metadata(item.path()) else {
                continue;
            };
            if !m.is_file()
                || m.nlink() != 1
                || m.uid() != effective_uid()
                || m.mode() & 0o7777 != 0o600
                || m.len() > MAX_CONFIG_FILE_BYTES as u64
            {
                continue;
            }
            rows.push(ConfigBackupMeta {
                backup_id: name,
                spec_id: spec_id.into(),
                created_at_ms: ts,
                backup_path: item.path(),
                byte_len: m.len(),
            });
        }
        if dir.verify().is_err() {
            return vec![];
        }
        rows.sort_by_key(|item| std::cmp::Reverse(item.created_at_ms));
        rows.truncate(MAX_CONFIG_BACKUPS_PER_SPEC);
        rows
    }

    pub fn read_backup_preview(
        &self,
        doc: &ConfigDocument,
        meta: &ConfigBackupMeta,
    ) -> Result<String, SystemOpsError> {
        let id = &doc.entry().id;
        if doc.0.backups_root != self.backups_root
            || meta.spec_id != *id
            || !self.list_backups(id).contains(meta)
        {
            return Err(denied());
        }
        let dir = Directory::open(&self.archive_dir(id), effective_uid())?;
        dir.require_private()?;
        let name = format!("{}.bak", meta.created_at_ms);
        let image = dir
            .read(name.as_ref(), MAX_CONFIG_FILE_BYTES)?
            .ok_or_else(denied)?;
        if image.stamp.mode != 0o600
            || image.data.len() as u64 != meta.byte_len
            || image.data.contains(&0)
        {
            return Err(denied());
        }
        dir.verify()?;
        let text = String::from_utf8(image.data)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        // Legacy archives may predate the typed package policies. A local
        // backup with credentials is not safe just because it is mode 0600.
        if doc.0.location.target.is_some_and(|t| t.is_package())
            && niridesk_config::pacman::has_private_fields(&text)
        {
            return Err(denied());
        }
        Ok(text)
    }
}
