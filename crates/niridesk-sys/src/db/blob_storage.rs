//! External clipboard payloads, checked lazy reads and transaction-aware
//! orphan cleanup. Database snapshots and migration live in blob_migration.
//!
//! Safety invariants:
//! - Enforces `0o700` owned non-symlink blob directory and `0o600` regular blob files.
//! - Validates strict 64-lowercase-hex `.blob` filenames to block path traversal.
//! - Caps individual blob payloads at `MAX_CLIPBOARD_PAYLOAD_BYTES` (`32 MiB`) on both write and read.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::hash_and_media::sha256_hex;
use super::wal_security::{append_path_suffix, ensure_blob_dir_private_if_exists};
use super::{
    EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES, MAX_CLIPBOARD_PAYLOAD_BYTES, StateStore, StoreError,
    invalid_input,
};

const MAX_GC_ROWS: usize = 16_384;

pub(super) fn clipboard_blob_dir_for_db(db_path: &Path) -> PathBuf {
    let parent = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // Lossy conversion can assign two databases the same blob directory,
    // allowing one store's cleanup to erase another store's clipboard.
    if db_path.file_name() == Some(std::ffi::OsStr::new("shell.db")) {
        parent.join("clipboard_blobs")
    } else {
        append_path_suffix(db_path, ".blobs")
    }
}

fn is_valid_blob_filename(name: &str) -> bool {
    let Some(hex) = name.strip_suffix(".blob") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn blob_filename_for_payload(payload: &[u8]) -> String {
    // The public upsert API permits an arbitrary logical key. The blob
    // name must identify its bytes even if that key resembles a digest.
    format!("{}.blob", sha256_hex(payload))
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
        // The caller has the database writer lock until its row commits.
        // Never reuse content based only on its length. A failed insert
        // leaves at most a recoverable orphan, never a changed older file.
        let directory =
            crate::fs_safe::transaction::Directory::open(dir, crate::fs_safe::effective_uid())?;
        match directory.create_private(std::ffi::OsStr::new(file_name), payload) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if self.read_external_blob(file_name)?.as_deref() == Some(payload) {
                    Ok(())
                } else {
                    Err(invalid_input("conflicting external clipboard payload"))
                }
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn read_external_blob(
        &self,
        file_name: &str,
    ) -> Result<Option<Vec<u8>>, StoreError> {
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
        // Refuse aliases before opening a data descriptor, including a
        // hard link to an unrelated database holding process-wide locks.
        let meta = match fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file()
            || meta.uid() != crate::fs_safe::effective_uid()
            || meta.nlink() != 1
            || meta.mode() & 0o077 != 0
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        let (opened, bytes) = crate::fs_safe::read_bytes_with_metadata_bounded_strict(
            &target,
            MAX_CLIPBOARD_PAYLOAD_BYTES,
            true,
        )?;
        if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino())
            || opened.nlink() != 1
            || blob_filename_for_payload(&bytes) != file_name
        {
            return Err(invalid_input("clipboard payload mismatch"));
        }
        Ok(Some(bytes))
    }

    pub(super) fn remove_unreferenced_blobs(&self, candidates: &[String]) {
        if candidates.is_empty() {
            return;
        }
        self.cleanup(Some(candidates));
    }

    pub(super) fn gc_orphan_blobs(&self) {
        self.cleanup(None);
    }

    fn cleanup(&self, candidates: Option<&[String]>) {
        let Some(dir) = self.blob_dir.as_deref() else {
            return;
        };
        if !matches!(ensure_blob_dir_private_if_exists(dir), Ok(true)) {
            return;
        }
        // Reserve the writer before checking references. Inserts and
        // migrations take the same lock before exposing any filename.
        // Never delete anything on a partial query, busy store or bad row.
        let Ok(tx) = self.begin_immediate() else {
            return;
        };
        let Ok(live) = self.live_blobs() else { return };
        let remove = |name: &str| {
            if !is_valid_blob_filename(name) || live.contains(name) {
                return;
            }
            let path = dir.join(name);
            if fs::symlink_metadata(&path).is_ok_and(|m| {
                m.is_file() && m.uid() == crate::fs_safe::effective_uid() && m.nlink() == 1
            }) {
                let _ = fs::remove_file(path);
            }
        };
        if let Some(files) = candidates {
            for name in files {
                remove(name)
            }
        } else if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.take(MAX_GC_ROWS).flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    remove(name)
                }
            }
        }
        let _ = tx.commit();
    }

    fn live_blobs(&self) -> Result<HashSet<String>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT CASE WHEN length(CAST(blob_file AS BLOB))=69 THEN blob_file ELSE NULL END
             FROM clipboard_entries WHERE blob_file IS NOT NULL LIMIT ?1",
        )?;
        let rows = stmt.query_map([(MAX_GC_ROWS + 1) as i64], |r| r.get::<_, String>(0))?;
        let mut live = HashSet::new();
        for (i, name) in rows.enumerate() {
            let name = name?;
            if i == MAX_GC_ROWS || !is_valid_blob_filename(&name) {
                return Err(invalid_input("ambiguous clipboard references"));
            }
            live.insert(name);
        }
        Ok(live)
    }
}
