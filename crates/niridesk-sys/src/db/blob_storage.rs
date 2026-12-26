//! Content-addressed external clipboard BLOB storage (`clipboard_blobs/`), orphan GC, and
//! legacy inline-blob migration backup/vacuum for file-backed `StateStore` WAL databases.
//!
//! Safety invariants:
//! - Enforces `0o700` owned non-symlink blob directory and `0o600` regular blob files.
//! - Validates strict 64-lowercase-hex `.blob` filenames to block path traversal.
//! - Caps individual blob payloads at `MAX_CLIPBOARD_PAYLOAD_BYTES` (`32 MiB`) on both write and read.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};

use super::hash_and_media::sha256_hex;
use super::wal_security::{
    append_path_suffix, ensure_blob_dir_private_if_exists, is_owned_private_blob,
    tighten_wal_file_modes,
};
use super::{
    EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES, MAX_CLIPBOARD_PAYLOAD_BYTES, StateStore, StoreError,
    invalid_input,
};

const MAX_BACKUP_DB_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn clipboard_blob_dir_for_db(db_path: &Path) -> PathBuf {
    let parent = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = db_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("shell.db");
    if file_name == "shell.db" {
        parent.join("clipboard_blobs")
    } else {
        parent.join(format!("{file_name}.blobs"))
    }
}

fn is_valid_blob_filename(name: &str) -> bool {
    let Some(hex) = name.strip_suffix(".blob") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn blob_filename_for_payload(content_hash: &str, payload: &[u8]) -> String {
    if content_hash.len() == 64
        && content_hash
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        format!("{content_hash}.blob")
    } else {
        format!("{}.blob", sha256_hex(payload))
    }
}

pub(super) fn should_externalize_clipboard(mime_type: &str, payload: &[u8]) -> bool {
    !payload.is_empty()
        && (payload.len() > EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES
            || mime_type.starts_with("image/"))
}

impl StateStore {
    pub(super) fn write_external_blob(
        &self,
        file_name: &str,
        payload: &[u8],
    ) -> Result<(), StoreError> {
        let Some(dir) = self.blob_dir.as_deref() else {
            return Ok(());
        };
        if payload.len() > MAX_CLIPBOARD_PAYLOAD_BYTES {
            return Err(invalid_input("clipboard payload exceeds 32 MiB limit"));
        }
        if !is_valid_blob_filename(file_name) {
            return Err(invalid_input("invalid clipboard blob filename"));
        }
        crate::fs_safe::ensure_owned_private_dir(dir)?;
        let target = dir.join(file_name);
        if is_owned_private_blob(&target, payload.len() as u64) {
            return Ok(());
        }
        crate::fs_safe::atomic_write_bytes_strict(&target, payload, 0o600, true)?;
        Ok(())
    }

    pub(super) fn read_external_blob(&self, file_name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(dir) = self.blob_dir.as_deref() else {
            return Ok(None);
        };
        if !is_valid_blob_filename(file_name) {
            return Ok(None);
        }
        if !ensure_blob_dir_private_if_exists(dir)? {
            return Ok(None);
        }
        let target = dir.join(file_name);
        match crate::fs_safe::read_bytes_bounded_strict(&target, MAX_CLIPBOARD_PAYLOAD_BYTES, true)
        {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidInput) => {
                Ok(None)
            }
            Err(e) => Err(StoreError::Io(e)),
        }
    }

    pub(super) fn remove_unreferenced_blobs(&self, candidates: &[String]) {
        let Some(dir) = self.blob_dir.as_deref() else {
            return;
        };
        if !matches!(ensure_blob_dir_private_if_exists(dir), Ok(true)) {
            return;
        }
        for file_name in candidates {
            if !is_valid_blob_filename(file_name) {
                continue;
            }
            let still_used: bool = self
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM clipboard_entries WHERE blob_file = ?1)",
                    params![file_name],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .unwrap_or(true);
            if still_used {
                continue;
            }
            let target = dir.join(file_name);
            if let Ok(meta) = std::fs::symlink_metadata(&target)
                && !meta.file_type().is_symlink()
                && meta.is_file()
            {
                let _ = std::fs::remove_file(&target);
            }
        }
    }

    pub(super) fn gc_orphan_blobs(&self) {
        let Some(dir) = self.blob_dir.as_deref() else {
            return;
        };
        if !matches!(ensure_blob_dir_private_if_exists(dir), Ok(true)) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut live: HashSet<String> = HashSet::new();
        if let Ok(mut stmt) = self
            .conn
            .prepare("SELECT blob_file FROM clipboard_entries WHERE blob_file IS NOT NULL")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for name in rows.flatten() {
                live.insert(name);
            }
        } else {
            return;
        }
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_valid_blob_filename(name) || live.contains(name) {
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && !meta.file_type().is_symlink()
                && meta.is_file()
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    fn backup_db_before_blob_migration(&self) -> Result<(), StoreError> {
        let Some(db_path) = self.db_path.as_deref() else {
            return Ok(());
        };
        let bak_path = append_path_suffix(db_path, ".pre-phase0.bak");
        if std::fs::symlink_metadata(&bak_path).is_ok() {
            return Ok(());
        }
        // Flush any pending WAL frames into the main DB file before snapshotting.
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        match crate::fs_safe::read_bytes_bounded_strict(db_path, MAX_BACKUP_DB_BYTES, true) {
            Ok(bytes) => {
                crate::fs_safe::atomic_write_bytes_strict(&bak_path, &bytes, 0o600, true)?;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData) => {}
            Err(e) => return Err(StoreError::Io(e)),
        }
        Ok(())
    }

    pub(super) fn migrate_inline_clipboard_blobs(&self) -> Result<(), StoreError> {
        if self.blob_dir.is_none() {
            return Ok(());
        }
        let threshold = EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES as i64;
        let max_bytes = MAX_CLIPBOARD_PAYLOAD_BYTES as i64;
        let pending_ids: Vec<i64> = {
            let mut stmt = self.conn.prepare(
                "SELECT id FROM clipboard_entries
                 WHERE blob_file IS NULL
                   AND LENGTH(payload) > 0
                   AND LENGTH(payload) <= ?2
                   AND LENGTH(content_hash) <= 128
                   AND (LENGTH(payload) > ?1 OR mime_type LIKE 'image/%')",
            )?;
            let rows = stmt.query_map(params![threshold, max_bytes], |r| r.get::<_, i64>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if pending_ids.is_empty() {
            return Ok(());
        }

        self.backup_db_before_blob_migration()?;

        let mut migrated = 0usize;
        for id in pending_ids {
            let row_data: Option<(String, Vec<u8>)> = self
                .conn
                .query_row(
                    "SELECT content_hash, payload FROM clipboard_entries
                     WHERE id = ?1 AND blob_file IS NULL",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((content_hash, payload)) = row_data else {
                continue;
            };
            if payload.is_empty() || payload.len() > MAX_CLIPBOARD_PAYLOAD_BYTES {
                continue;
            }
            let file_name = blob_filename_for_payload(&content_hash, &payload);
            self.write_external_blob(&file_name, &payload)?;
            let tx = self.begin_immediate()?;
            // Preserve `payload BLOB NOT NULL` by storing an empty BLOB `X''` alongside `payload_len`
            // and `blob_file` rather than `NULL`.
            self.conn.execute(
                "UPDATE clipboard_entries
                 SET payload = X'', payload_len = ?1, blob_file = ?2
                 WHERE id = ?3 AND blob_file IS NULL",
                params![i64::try_from(payload.len()).unwrap_or(i64::MAX), &file_name, id],
            )?;
            tx.commit()?;
            migrated = migrated.saturating_add(1);
        }

        if migrated > 0 {
            let _ = self
                .conn
                .execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
            if let Some(db_path) = self.db_path.as_deref() {
                tighten_wal_file_modes(db_path)?;
            }
        }
        Ok(())
    }
}
