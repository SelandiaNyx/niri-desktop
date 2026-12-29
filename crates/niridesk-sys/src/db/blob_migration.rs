//! One-way externalization of legacy inline clipboard images and large text.
//! Take an online snapshot of the same WAL generation while holding the
//! writer reservation. Never copy a live database with filesystem I/O.
//! An unavailable backup leaves every inline value usable and unchanged.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
    params,
};

use super::blob_storage::blob_filename_for_payload;
use super::wal_security::{append_path_suffix, tighten_wal_file_modes, verify_connection};
use super::{
    EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES, MAX_CLIPBOARD_PAYLOAD_BYTES, StateStore, StoreError,
    invalid_input,
};

// An oversized installation continues to serve its inline rows. The normal
// write path already stores subsequent large payloads outside SQLite.
const MAX_BACKUP_DB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_MIGRATION_ROWS: usize = 4096;

struct Staging {
    path: PathBuf,
    identity: (u64, u64),
}

impl Drop for Staging {
    fn drop(&mut self) {
        // Only unlink our own failed staging inode. Once the backup has
        // been published, even a late creator at this name is left alone.
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.is_file() && m.nlink() == 1 && (m.dev(), m.ino()) == self.identity)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn pages(conn: &Connection) -> Result<u64, StoreError> {
    let count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    count
        .checked_mul(size)
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| invalid_input("invalid database size"))
}

fn copy_snapshot(source: &Connection, file: &Staging) -> Result<(), StoreError> {
    let mut dest = Connection::open_with_flags(
        &file.path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    verify_connection(&dest, Some(&file.path), Some(file.identity))?;
    dest.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;",
    )?;
    {
        let backup = Backup::new(source, &mut dest)?;
        // The source is held stable by a separate BEGIN IMMEDIATE. No
        // unbounded retry when another database operation is already busy.
        if !matches!(backup.step(-1)?, StepResult::Done) {
            return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
        }
    }
    let ok: String = dest.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if ok != "ok" || pages(source)? != pages(&dest)? {
        return Err(invalid_input("incomplete clipboard migration snapshot"));
    }
    verify_connection(&dest, Some(&file.path), Some(file.identity))?;
    // The destination committed with synchronous=FULL. Do not open its
    // pathname with ordinary file I/O after sqlite3_close. If the name
    // has been replaced with a live DB, even that close can drop locks.
    // The publisher pins the staged identity and syncs the directory.
    dest.close().map_err(|(_, error)| error)?;
    Ok(())
}

impl StateStore {
    fn backup_before_migration(&self, path: &Path) -> Result<bool, StoreError> {
        let final_path = append_path_suffix(path, ".pre-phase0.bak");
        if final_path.try_exists()? || pages(&self.conn)? > MAX_BACKUP_DB_BYTES {
            // An old backup is never proof that today's rows can be restored.
            // Leave both the old backup and the current inline rows intact.
            return Ok(false);
        }
        let dir = crate::fs_safe::transaction::Directory::open(
            path.parent()
                .ok_or_else(|| invalid_input("missing database directory"))?,
            crate::fs_safe::effective_uid(),
        )?;
        let scratch = niridesk_config::proof::new_nonce()?;
        let tmp = path.with_file_name(format!(".clipboard-migration-{scratch}"));
        let name = tmp
            .file_name()
            .ok_or_else(|| invalid_input("invalid staging path"))?;
        dir.create_private(name, &[])?;
        let meta = fs::symlink_metadata(&tmp)?;
        let file = Staging {
            path: tmp.clone(),
            identity: (meta.dev(), meta.ino()),
        };
        // The source of sqlite3_backup must not itself own a write
        // transaction. A separate SQLite reader sees all committed WAL frames.
        let source = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        verify_connection(&source, Some(path), self.db_identity)?;
        source.execute_batch("PRAGMA trusted_schema=OFF;")?;
        copy_snapshot(&source, &file)?;
        self.verify_database()?;
        let target = final_path
            .file_name()
            .ok_or_else(|| invalid_input("invalid backup path"))?;
        dir.publish_private_sibling(name, target, file.identity)?;
        Ok(true)
    }

    fn inline_ids(&self) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM clipboard_entries
             WHERE blob_file IS NULL AND typeof(payload)='blob'
               AND LENGTH(payload) BETWEEN 1 AND ?2
               AND LENGTH(CAST(content_hash AS BLOB)) BETWEEN 1 AND 128
               AND (LENGTH(payload) > ?1 OR mime_type LIKE 'image/%')
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![
                EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES as i64,
                MAX_CLIPBOARD_PAYLOAD_BYTES as i64,
                (MAX_MIGRATION_ROWS + 1) as i64
            ],
            |r| r.get(0),
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub(super) fn migrate_inline_clipboard_blobs(&self) -> Result<(), StoreError> {
        let Some(path) = self.db_path.as_deref() else {
            return Ok(());
        };
        if self.inline_ids()?.is_empty() {
            return Ok(());
        }
        let tx = self.begin_immediate()?;
        let ids = self.inline_ids()?;
        if ids.is_empty()
            || ids.len() > MAX_MIGRATION_ROWS
            || !self.backup_before_migration(path)?
        {
            return Ok(());
        }
        for id in ids {
            let payload: Vec<u8> = self.conn.query_row(
                "SELECT payload FROM clipboard_entries WHERE id=?1 AND blob_file IS NULL",
                params![id],
                |r| r.get(0),
            )?;
            let name = blob_filename_for_payload(&payload);
            self.write_external_blob(&name, &payload)?;
            if self.conn.execute(
                "UPDATE clipboard_entries SET payload = X'', payload_len=?1, blob_file=?2
                 WHERE id=?3 AND blob_file IS NULL",
                params![payload.len() as i64, &name, id],
            )? != 1
            {
                return Err(invalid_input("clipboard row changed during migration"));
            }
        }
        self.verify_database()?;
        tx.commit()?;
        // Compaction is optional. Another reader can prevent a checkpoint.
        let _ = self
            .conn
            .execute_batch("VACUUM; PRAGMA wal_checkpoint(PASSIVE);");
        tighten_wal_file_modes(path)
    }
}
