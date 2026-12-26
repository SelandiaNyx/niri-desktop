//! Read-only `StateStore` queries, SQL `LIKE` escaping, and lazy BLOB hydration for
//! `clipboard_entries`.
//!
//! Query invariants:
//! - Hot listing/search queries order by `(pinned DESC, updated_at_ms DESC, id DESC)` to match
//!   the covering index without triggering `TEMP B-TREE` sorts.
//! - Summary queries read `COALESCE(payload_len, LENGTH(payload))` so binary BLOBs are never
//!   loaded into memory when rendering history lists or applying category filters.
//! - `Links` / `Text` category queries over-fetch (clamped to `MAX_CLIPBOARD_ENTRIES`) so strict
//!   Rust-side URL validation can reject dangerous or malformed schemes while still filling `limit`.
//! - SQL `LIKE` patterns escape `\`, `%`, and `_` with `ESCAPE '\'` for literal matching.
//!
//! Does NOT mutate rows or unlink blob files (`write.rs`).

use rusqlite::{OptionalExtension, params};

use super::types::{ClipboardCategory, ClipboardRow, ClipboardSummary};
use crate::db::{MAX_CLIPBOARD_ENTRIES, MAX_TEXT_PREVIEW_CHARS, StateStore, StoreError};

const MAX_CLIPBOARD_QUERY_LIMIT: usize = MAX_CLIPBOARD_ENTRIES * 4;

fn clamp_clipboard_limit(limit: usize) -> i64 {
    i64::try_from(limit.min(MAX_CLIPBOARD_QUERY_LIMIT)).unwrap_or(i64::MAX)
}

impl StateStore {
    /// Fetch most recent clipboard items (pinned first, then newest).
    pub fn recent_clipboard(&self, limit: usize) -> Result<Vec<ClipboardRow>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let raw_rows: Vec<(ClipboardRow, Option<String>)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms, blob_file
                 FROM clipboard_entries
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(
                params![clamp_clipboard_limit(limit)],
                Self::map_clipboard_row_with_blob,
            )?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        self.hydrate_clipboard_rows(raw_rows)
    }

    fn clipboard_like_pattern(trimmed_query: &str) -> String {
        let bounded: String = trimmed_query.chars().take(MAX_TEXT_PREVIEW_CHARS).collect();
        format!(
            "%{}%",
            bounded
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
        if limit == 0 {
            return Ok(Vec::new());
        }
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
                params![pattern, clamp_clipboard_limit(limit)],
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
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
             FROM clipboard_entries
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(
            params![clamp_clipboard_limit(limit)],
            Self::map_clipboard_summary,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Search lightweight clipboard summaries without loading binary `payload` BLOBs.
    pub fn search_clipboard_summaries(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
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
        let rows = stmt.query_map(
            params![pattern, clamp_clipboard_limit(limit)],
            Self::map_clipboard_summary,
        )?;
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

        let sql_limit = if matches!(category, ClipboardCategory::Links | ClipboardCategory::Text) {
            // Over-fetch slightly so Rust-side strict URL filtering still fills `limit`
            // (never panics on `limit = usize::MAX`).
            let capped = limit.min(MAX_CLIPBOARD_ENTRIES);
            capped.saturating_mul(4).min(MAX_CLIPBOARD_ENTRIES) as i64
        } else {
            clamp_clipboard_limit(limit)
        };

        let rows: Vec<ClipboardSummary> = if has_query {
            let pattern = Self::clipboard_like_pattern(trimmed);
            let sql = match category {
                ClipboardCategory::All => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE (text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                        OR mime_type LIKE ?1 ESCAPE '\\'
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?2"
                }
                ClipboardCategory::Pinned => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE (pinned = 1)
                       AND ((text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                            OR mime_type LIKE ?1 ESCAPE '\\')
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?2"
                }
                ClipboardCategory::Images => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE (mime_type LIKE 'image/%')
                       AND ((text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                            OR mime_type LIKE ?1 ESCAPE '\\')
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?2"
                }
                ClipboardCategory::Links => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE (mime_type NOT LIKE 'image/%' AND text_preview IS NOT NULL AND (text_preview LIKE 'http://%' OR text_preview LIKE 'https://%'))
                       AND ((text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                            OR mime_type LIKE ?1 ESCAPE '\\')
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?2"
                }
                ClipboardCategory::Text => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE (mime_type NOT LIKE 'image/%' AND (mime_type LIKE 'text/%' OR text_preview IS NOT NULL))
                       AND ((text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                            OR mime_type LIKE ?1 ESCAPE '\\')
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?2"
                }
            };
            let mut stmt = self.conn.prepare_cached(sql)?;
            let mapped = stmt.query_map(params![pattern, sql_limit], Self::map_clipboard_summary)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        } else {
            let sql = match category {
                ClipboardCategory::All => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?1"
                }
                ClipboardCategory::Pinned => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE pinned = 1
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?1"
                }
                ClipboardCategory::Images => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE mime_type LIKE 'image/%'
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?1"
                }
                ClipboardCategory::Links => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE mime_type NOT LIKE 'image/%' AND text_preview IS NOT NULL AND (text_preview LIKE 'http://%' OR text_preview LIKE 'https://%')
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?1"
                }
                ClipboardCategory::Text => {
                    "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                     FROM clipboard_entries
                     WHERE mime_type NOT LIKE 'image/%' AND (mime_type LIKE 'text/%' OR text_preview IS NOT NULL)
                     ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                     LIMIT ?1"
                }
            };
            let mut stmt = self.conn.prepare_cached(sql)?;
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
        let payload_len = row.get::<_, i64>(3)?.try_into().unwrap_or(0);
        Ok(ClipboardSummary {
            id: row.get(0)?,
            mime_type: row.get(1)?,
            content_hash: row.get(2)?,
            payload_len,
            text_preview: row.get(4)?,
            width: row
                .get::<_, Option<i64>>(5)?
                .and_then(|v| u32::try_from(v).ok()),
            height: row
                .get::<_, Option<i64>>(6)?
                .and_then(|v| u32::try_from(v).ok()),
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
                width: row
                    .get::<_, Option<i64>>(5)?
                    .and_then(|v| u32::try_from(v).ok()),
                height: row
                    .get::<_, Option<i64>>(6)?
                    .and_then(|v| u32::try_from(v).ok()),
                pinned: row.get::<_, i64>(7)? != 0,
                updated_at_ms: row.get(8)?,
            },
            row.get(9)?,
        ))
    }
}
