//! Clipboard ring-buffer repository (`clipboard_entries`) with content-addressed external blobs,
//! pinned item protection, category filtering, FTS/LIKE search, and lazy payload hydration.
//!
//! Does NOT own schema creation (`schema_migrations.rs`) or Wayland clipboard capture (`niridesk-wayland`).

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::hash_and_media::{
    extract_text_preview, is_safe_http_url, sha256_hex, sniff_image_dimensions,
};
use super::schema_migrations::{blob_filename_for_payload, should_externalize_clipboard};
use super::{MAX_CLIPBOARD_ENTRIES, StateStore, StoreError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardRow {
    pub id: i64,
    pub mime_type: String,
    pub content_hash: String,
    pub payload: Vec<u8>,
    pub text_preview: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pinned: bool,
    pub updated_at_ms: i64,
}

impl ClipboardRow {
    /// Return `(width, height)` when the clipboard entry is an image with parsed dimensions.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.width.zip(self.height)
    }
}

/// Lightweight clipboard row summary excluding the binary `payload` BLOB for fast UI lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardSummary {
    pub id: i64,
    pub mime_type: String,
    pub content_hash: String,
    pub payload_len: usize,
    pub text_preview: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pinned: bool,
    pub updated_at_ms: i64,
}

impl ClipboardSummary {
    /// Return `(width, height)` when the clipboard entry is an image with parsed dimensions.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.width.zip(self.height)
    }

    /// Return `true` when this summary represents an `image/*` clipboard entry.
    pub fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }

    /// Return `true` when this summary represents a single-line `http://` or `https://` URL.
    pub fn is_link(&self) -> bool {
        !self.is_image()
            && self
                .text_preview
                .as_deref()
                .is_some_and(is_safe_http_url)
    }

    /// Return `true` when this summary matches `category`.
    pub fn matches_category(&self, category: ClipboardCategory) -> bool {
        category.matches_summary(self)
    }
}

/// Fast category filter for Omni-Ray Clipboard 2.0 history views.
///
/// Categorization uses metadata only (`mime_type`, `pinned`, `text_preview`) so filtering
/// never hydrates binary `payload` BLOBs from SQLite or disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClipboardCategory {
    #[default]
    All,
    Pinned,
    Text,
    Links,
    Images,
}

impl ClipboardCategory {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Pinned,
        Self::Text,
        Self::Links,
        Self::Images,
    ];

    /// Return `true` when `summary` belongs in this category filter.
    pub fn matches_summary(self, summary: &ClipboardSummary) -> bool {
        match self {
            Self::All => true,
            Self::Pinned => summary.pinned,
            Self::Images => summary.is_image(),
            Self::Links => summary.is_link(),
            Self::Text => {
                !summary.is_image()
                    && !summary.is_link()
                    && (summary.mime_type.starts_with("text/") || summary.text_preview.is_some())
            }
        }
    }
}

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
    /// preserving any existing `pinned` flag, and pruning unpinned rows beyond `max_clipboard_entries`.
    pub fn upsert_clipboard(
        &self,
        mime_type: &str,
        content_hash: &str,
        payload: &[u8],
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let preview = extract_text_preview(mime_type, payload);
        let dims = sniff_image_dimensions(mime_type, payload);
        let width = dims.map(|(w, _)| i64::from(w));
        let height = dims.map(|(_, h)| i64::from(h));
        let payload_len = payload.len() as i64;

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

        let (_, pruned_blobs) = self.prune_clipboard_ring_in_tx(self.max_clipboard_entries)?;

        let id = self.conn.query_row(
            "SELECT id FROM clipboard_entries WHERE content_hash = ?1",
            params![content_hash],
            |r| r.get(0),
        )?;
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
    ) -> Result<(usize, Vec<String>), StoreError> {
        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM clipboard_entries", [], |r| r.get(0))?;
        let excess = total - (max_entries as i64);
        if excess <= 0 {
            return Ok((0, Vec::new()));
        }
        let victims: Vec<(i64, Option<String>)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, blob_file FROM clipboard_entries
                 WHERE pinned = 0
                 ORDER BY updated_at_ms ASC, id ASC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![excess], |r| Ok((r.get(0)?, r.get(1)?)))?;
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
        let (deleted, blobs) = self.prune_clipboard_ring_in_tx(max_entries)?;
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

    /// Wipe all clipboard entries (including pinned) when lock-wipe privacy policy requires full purge.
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

    /// Fetch most recent clipboard items (pinned first, then newest).
    pub fn recent_clipboard(&self, limit: usize) -> Result<Vec<ClipboardRow>, StoreError> {
        let raw_rows: Vec<(ClipboardRow, Option<String>)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms, blob_file
                 FROM clipboard_entries
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], Self::map_clipboard_row_with_blob)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        self.hydrate_clipboard_rows(raw_rows)
    }

    fn clipboard_like_pattern(trimmed_query: &str) -> String {
        format!(
            "%{}%",
            trimmed_query
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        )
    }

    /// Search clipboard entries by substring query across `text_preview` and `mime_type`.
    pub fn search_clipboard(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardRow>, StoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.recent_clipboard(limit);
        }
        let pattern = Self::clipboard_like_pattern(trimmed);
        let raw_rows: Vec<(ClipboardRow, Option<String>)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms, blob_file
                 FROM clipboard_entries
                 WHERE (text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                    OR mime_type LIKE ?1 ESCAPE '\\'
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(
                params![pattern, limit as i64],
                Self::map_clipboard_row_with_blob,
            )?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        self.hydrate_clipboard_rows(raw_rows)
    }

    /// Fetch lightweight clipboard summaries (metadata + byte length) without loading BLOBs.
    pub fn recent_clipboard_summaries(
        &self,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
             FROM clipboard_entries
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], Self::map_clipboard_summary)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Search lightweight clipboard summaries without loading binary `payload` BLOBs.
    pub fn search_clipboard_summaries(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.recent_clipboard_summaries(limit);
        }
        let pattern = Self::clipboard_like_pattern(trimmed);
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
             FROM clipboard_entries
             WHERE (text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                OR mime_type LIKE ?1 ESCAPE '\\'
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], Self::map_clipboard_summary)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Search lightweight clipboard summaries filtered by [`ClipboardCategory`] using the existing
    /// `(pinned DESC, updated_at_ms DESC, id DESC)` index and zero BLOB hydration.
    ///
    /// Exact URL safety checks for `Links` / `Text` are applied in Rust on top of the indexed SQL
    /// pre-filter so dangerous schemes (`javascript:`, `file://`, `data:`) or malformed URLs are
    /// never misclassified as `Links`.
    pub fn search_clipboard_summaries_filtered(
        &self,
        query: &str,
        category: ClipboardCategory,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let trimmed = query.trim();
        let has_query = !trimmed.is_empty();
        if !has_query && category == ClipboardCategory::All {
            return self.recent_clipboard_summaries(limit);
        }
        if category == ClipboardCategory::All {
            return self.search_clipboard_summaries(trimmed, limit);
        }

        let category_sql = match category {
            ClipboardCategory::All => "1=1",
            ClipboardCategory::Pinned => "pinned = 1",
            ClipboardCategory::Images => "mime_type LIKE 'image/%'",
            ClipboardCategory::Links => {
                "mime_type NOT LIKE 'image/%' AND text_preview IS NOT NULL AND (text_preview LIKE 'http://%' OR text_preview LIKE 'https://%')"
            }
            ClipboardCategory::Text => {
                "mime_type NOT LIKE 'image/%' AND (mime_type LIKE 'text/%' OR text_preview IS NOT NULL)"
            }
        };

        let sql_limit = if matches!(category, ClipboardCategory::Links | ClipboardCategory::Text) {
            // Over-fetch slightly so Rust-side strict URL filtering still fills `limit`.
            limit.saturating_mul(4).clamp(limit, MAX_CLIPBOARD_ENTRIES) as i64
        } else {
            limit as i64
        };

        let rows: Vec<ClipboardSummary> = if has_query {
            let pattern = Self::clipboard_like_pattern(trimmed);
            let sql = format!(
                "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                 FROM clipboard_entries
                 WHERE ({category_sql})
                   AND ((text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                        OR mime_type LIKE ?1 ESCAPE '\\')
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?2"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mapped = stmt.query_map(params![pattern, sql_limit], Self::map_clipboard_summary)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        } else {
            let sql = format!(
                "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                 FROM clipboard_entries
                 WHERE {category_sql}
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?1"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mapped = stmt.query_map(params![sql_limit], Self::map_clipboard_summary)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        Ok(rows
            .into_iter()
            .filter(|row| category.matches_summary(row))
            .take(limit)
            .collect())
    }


    /// Lazy-load the raw binary `payload` BLOB for a specific clipboard row ID.
    pub fn get_clipboard_payload(&self, id: i64) -> Result<Option<Vec<u8>>, StoreError> {
        let row_opt: Option<(Vec<u8>, Option<String>)> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT payload, blob_file FROM clipboard_entries WHERE id = ?1")?;
            stmt.query_row(params![id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?
        };
        match row_opt {
            Some((_inline, Some(blob_file))) => self.read_external_blob(&blob_file),
            Some((inline, None)) => Ok(Some(inline)),
            None => Ok(None),
        }
    }

    fn hydrate_clipboard_rows(
        &self,
        raw_rows: Vec<(ClipboardRow, Option<String>)>,
    ) -> Result<Vec<ClipboardRow>, StoreError> {
        let mut out = Vec::with_capacity(raw_rows.len());
        for (mut row, blob_file) in raw_rows {
            if let Some(fname) = blob_file
                && let Some(bytes) = self.read_external_blob(&fname)?
            {
                row.payload = bytes;
            }
            out.push(row);
        }
        Ok(out)
    }

    fn map_clipboard_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipboardSummary> {
        let payload_len = row
            .get::<_, i64>(3)?
            .try_into()
            .unwrap_or(0);
        Ok(ClipboardSummary {
            id: row.get(0)?,
            mime_type: row.get(1)?,
            content_hash: row.get(2)?,
            payload_len,
            text_preview: row.get(4)?,
            width: row.get::<_, Option<i64>>(5)?.and_then(|v| u32::try_from(v).ok()),
            height: row.get::<_, Option<i64>>(6)?.and_then(|v| u32::try_from(v).ok()),
            pinned: row.get::<_, i64>(7)? != 0,
            updated_at_ms: row.get(8)?,
        })
    }

    fn map_clipboard_row_with_blob(
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<(ClipboardRow, Option<String>)> {
        Ok((
            ClipboardRow {
                id: row.get(0)?,
                mime_type: row.get(1)?,
                content_hash: row.get(2)?,
                payload: row.get(3)?,
                text_preview: row.get(4)?,
                width: row.get::<_, Option<i64>>(5)?.and_then(|v| u32::try_from(v).ok()),
                height: row.get::<_, Option<i64>>(6)?.and_then(|v| u32::try_from(v).ok()),
                pinned: row.get::<_, i64>(7)? != 0,
                updated_at_ms: row.get(8)?,
            },
            row.get(9)?,
        ))
    }


}
