//! Mutating `StateStore` operations for `clipboard_entries` and external blob lifecycle.
//!
//! Safety and WAL invariants:
//! - Every multi-step write runs inside `BEGIN IMMEDIATE` to serialize concurrent WAL writers
//!   without `SQLITE_BUSY` upgrades mid-transaction.
//! - External `0o600` blobs (`> 16 KiB` or `image/*`) are staged on disk *before* committing the
//!   SQLite row so committed DB state never points at a missing blob file.
//! - Unreferenced blob files (replaced, pruned, deleted, cleared, or wiped) are unlinked *after*
//!   `COMMIT` so a rolled-back transaction cannot drop still-referenced payloads.
//! - Ring pruning deletes only `pinned = 0` rows in oldest-first order `(updated_at_ms, id)`,
//!   optionally protecting the row currently being upserted so `pinned_count >= max_entries` never
//!   evicts the just-inserted entry.
//!
//! Does NOT own schema DDL or orphan GC on open (`schema_migrations.rs`).

use rusqlite::{OptionalExtension, params};

use crate::db::hash_and_media::{extract_text_preview, sha256_hex, sniff_image_dimensions};
use crate::db::schema_migrations::{blob_filename_for_payload, should_externalize_clipboard};
use crate::db::{
    MAX_CLIPBOARD_PAYLOAD_BYTES, StateStore, StoreError, has_control_or_bidi, invalid_input,
};

const MAX_MIME_TYPE_BYTES: usize = 128;
const MAX_CONTENT_HASH_BYTES: usize = 128;

impl StateStore {
    /// Compute SHA-256 hash, sniff PNG/WebP/JPEG dimensions, upsert into `clipboard_entries`,
    /// and enforce the max-500 ring prune on unpinned items.
    pub fn record_clipboard(
        &self,
        mime_type: &str,
        payload: &[u8],
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let hash = sha256_hex(payload);
        self.upsert_clipboard(mime_type, &hash, payload, now_ms)
    }

    /// Upsert a clipboard entry by `content_hash`, bumping `updated_at_ms` on duplicates,
    /// preserving any existing `pinned` flag, and pruning unpinned rows beyond
    /// `max_clipboard_entries`.
    pub fn upsert_clipboard(
        &self,
        mime_type: &str,
        content_hash: &str,
        payload: &[u8],
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        if payload.len() > MAX_CLIPBOARD_PAYLOAD_BYTES {
            return Err(invalid_input("clipboard payload exceeds 32 MiB limit"));
        }
        if mime_type.is_empty()
            || mime_type.len() > MAX_MIME_TYPE_BYTES
            || has_control_or_bidi(mime_type)
        {
            return Err(invalid_input("invalid clipboard MIME type"));
        }
        if content_hash.is_empty()
            || content_hash.len() > MAX_CONTENT_HASH_BYTES
            || has_control_or_bidi(content_hash)
        {
            return Err(invalid_input("invalid clipboard content hash"));
        }
        let preview = extract_text_preview(mime_type, payload);
        let dims = sniff_image_dimensions(mime_type, payload);
        let width = dims.map(|(w, _)| i64::from(w));
        let height = dims.map(|(_, h)| i64::from(h));
        let payload_len = i64::try_from(payload.len())
            .map_err(|_| invalid_input("clipboard payload length overflow"))?;

        // Stage the 0o600 external blob before starting the SQLite transaction so a write
        // failure aborts cleanly without ever leaving a dangling DB reference.
        let (inline_payload, blob_file): (&[u8], Option<String>) =
            if self.blob_dir.is_some() && should_externalize_clipboard(mime_type, payload) {
                let file_name = blob_filename_for_payload(content_hash, payload);
                self.write_external_blob(&file_name, payload)?;
                (&[][..], Some(file_name))
            } else {
                (payload, None)
            };

        let tx = self.begin_immediate()?;
        let prev_blob: Option<String> = self
            .conn
            .query_row(
                "SELECT blob_file FROM clipboard_entries WHERE content_hash = ?1",
                params![content_hash],
                |r| r.get(0),
            )
            .optional()?
            .flatten();

        // Keep existing `pinned` state untouched on CONFLICT so re-copying a pinned item
        // only refreshes metadata and timestamp.
        self.conn.execute(
            "INSERT INTO clipboard_entries
                 (mime_type, content_hash, payload, payload_len, blob_file, text_preview, width, height, pinned, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9)
             ON CONFLICT(content_hash) DO UPDATE SET
                 mime_type = excluded.mime_type,
                 payload = excluded.payload,
                 payload_len = excluded.payload_len,
                 blob_file = excluded.blob_file,
                 text_preview = excluded.text_preview,
                 width = excluded.width,
                 height = excluded.height,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                mime_type,
                content_hash,
                inline_payload,
                payload_len,
                blob_file.as_deref(),
                preview,
                width,
                height,
                now_ms
            ],
        )?;

        let id: i64 = self.conn.query_row(
            "SELECT id FROM clipboard_entries WHERE content_hash = ?1",
            params![content_hash],
            |r| r.get(0),
        )?;

        // Protect the just-upserted row so `pinned_count >= max_clipboard_entries` cannot
        // immediately delete it before returning `id` (subsequent upserts evict it instead).
        let (_, pruned_blobs) =
            self.prune_clipboard_ring_in_tx(self.max_clipboard_entries, Some(id))?;
        tx.commit()?;

        let mut cleanup = pruned_blobs;
        if let Some(old_blob) = prev_blob
            && blob_file.as_deref() != Some(old_blob.as_str())
        {
            cleanup.push(old_blob);
        }
        self.remove_unreferenced_blobs(&cleanup);
        Ok(id)
    }

    fn prune_clipboard_ring_in_tx(
        &self,
        max_entries: usize,
        protected_id: Option<i64>,
    ) -> Result<(usize, Vec<String>), StoreError> {
        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM clipboard_entries", [], |r| r.get(0))?;
        let cap = i64::try_from(max_entries).unwrap_or(i64::MAX);
        let excess = total.saturating_sub(cap);
        if excess <= 0 {
            return Ok((0, Vec::new()));
        }
        let victims: Vec<(i64, Option<String>)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, blob_file FROM clipboard_entries
                 WHERE pinned = 0 AND (?2 IS NULL OR id != ?2)
                 ORDER BY updated_at_ms ASC, id ASC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![excess, protected_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if victims.is_empty() {
            return Ok((0, Vec::new()));
        }
        let mut deleted = 0usize;
        let mut blobs = Vec::new();
        for (id, blob) in victims {
            deleted += self
                .conn
                .execute("DELETE FROM clipboard_entries WHERE id = ?1", params![id])?;
            if let Some(b) = blob {
                blobs.push(b);
            }
        }
        Ok((deleted, blobs))
    }

    /// Prune oldest unpinned clipboard entries so total row count stays `<= max_entries`
    /// (unless more than `max_entries` rows are explicitly pinned).
    pub fn prune_clipboard_ring(&self, max_entries: usize) -> Result<usize, StoreError> {
        let tx = self.begin_immediate()?;
        let (deleted, blobs) = self.prune_clipboard_ring_in_tx(max_entries, None)?;
        tx.commit()?;
        self.remove_unreferenced_blobs(&blobs);
        Ok(deleted)
    }

    /// Pin or unpin a clipboard item by `id`.
    pub fn set_clipboard_pinned(&self, id: i64, pinned: bool) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE clipboard_entries SET pinned = ?1 WHERE id = ?2",
            params![i64::from(pinned), id],
        )?;
        Ok(changed > 0)
    }

    /// Delete a single clipboard entry by `id`.
    pub fn delete_clipboard_entry(&self, id: i64) -> Result<bool, StoreError> {
        let tx = self.begin_immediate()?;
        let blob: Option<String> = self
            .conn
            .query_row(
                "SELECT blob_file FROM clipboard_entries WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let changed = self
            .conn
            .execute("DELETE FROM clipboard_entries WHERE id = ?1", params![id])?;
        tx.commit()?;
        if let Some(b) = blob {
            self.remove_unreferenced_blobs(&[b]);
        }
        Ok(changed > 0)
    }

    /// Clear all unpinned clipboard items (preserving pinned entries).
    pub fn clear_unpinned_clipboard(&self) -> Result<usize, StoreError> {
        let tx = self.begin_immediate()?;
        let blobs: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT blob_file FROM clipboard_entries WHERE pinned = 0 AND blob_file IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let deleted = self
            .conn
            .execute("DELETE FROM clipboard_entries WHERE pinned = 0", [])?;
        tx.commit()?;
        self.remove_unreferenced_blobs(&blobs);
        Ok(deleted)
    }

    /// Wipe all clipboard entries (including pinned) when lock-wipe privacy policy requires full
    /// purge.
    pub fn wipe_all_clipboard(&self) -> Result<usize, StoreError> {
        let tx = self.begin_immediate()?;
        let blobs: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT blob_file FROM clipboard_entries WHERE blob_file IS NOT NULL")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let deleted = self.conn.execute("DELETE FROM clipboard_entries", [])?;
        tx.commit()?;
        self.remove_unreferenced_blobs(&blobs);
        Ok(deleted)
    }
}
