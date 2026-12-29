//! Indexed clipboard queries. Validate sizes and storage types in SQLite
//! before materializing a value. Summary scans never fetch payload bytes.
//! Full scans stream one row at a time under a shared hydration budget.
//! Every predicate is a closed, internal expression. All user text is bound.

use rusqlite::{OptionalExtension, params};

use super::types::{ClipboardCategory, ClipboardRow, ClipboardSummary};
use super::write::{MAX_CONTENT_HASH_BYTES, MAX_MIME_TYPE_BYTES};
use crate::db::{
    MAX_CLIPBOARD_ENTRIES, MAX_CLIPBOARD_PAYLOAD_BYTES, MAX_TEXT_PREVIEW_CHARS, StateStore,
    StoreError, invalid_input,
};

const MAX_CLIPBOARD_QUERY_LIMIT: usize = MAX_CLIPBOARD_ENTRIES * 4;
const HYDRATION_BUDGET: usize = 2 * MAX_CLIPBOARD_PAYLOAD_BYTES;
const METADATA: &str = "id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)),
                         text_preview, width, height, pinned, updated_at_ms";

fn clamp_clipboard_limit(limit: usize) -> i64 {
    limit.min(MAX_CLIPBOARD_QUERY_LIMIT) as i64
}

// octet_length(column) reads the record header even for multi-megabyte
// strings. Older supported SQLite releases require an explicit byte cast.
// Never pass a user-supplied identifier to this function.
fn bytes(column: &'static str) -> String {
    if rusqlite::version_number() >= 3_043_000 {
        format!("octet_length({column})")
    } else {
        format!("length(CAST({column} AS BLOB))")
    }
}

// Existing pre-migration inline rows may lack payload_len. Never accept a
// truncated inline value, two competing sources or an unbounded external
// filename. A stale or malformed entry is isolated *before* applying LIMIT.
fn valid_entry() -> String {
    let mime = bytes("mime_type");
    let key = bytes("content_hash");
    let preview = bytes("text_preview");
    let name = bytes("blob_file");
    let max_preview = 4 * MAX_TEXT_PREVIEW_CHARS;
    format!(
        "typeof(mime_type)='text' AND {mime} BETWEEN 1 AND {MAX_MIME_TYPE_BYTES}
         AND typeof(content_hash)='text' AND {key} BETWEEN 1 AND {MAX_CONTENT_HASH_BYTES}
         AND (text_preview IS NULL OR (typeof(text_preview)='text' AND {preview} <= {max_preview}))
         AND (width IS NULL OR typeof(width)='integer')
         AND (height IS NULL OR typeof(height)='integer')
         AND typeof(updated_at_ms)='integer' AND pinned IN (0,1)
         AND typeof(payload)='blob' AND length(payload) <= {MAX_CLIPBOARD_PAYLOAD_BYTES}
         AND (payload_len IS NULL OR typeof(payload_len)='integer')
         AND ((blob_file IS NULL AND (payload_len IS NULL OR payload_len=length(payload)))
           OR (typeof(blob_file)='text' AND {name}=69 AND length(payload)=0
               AND payload_len BETWEEN 1 AND {MAX_CLIPBOARD_PAYLOAD_BYTES}))"
    )
}

fn select(category: ClipboardCategory, full: bool) -> String {
    let filter = match category {
        ClipboardCategory::All => "1",
        ClipboardCategory::Pinned => "pinned=1",
        ClipboardCategory::Images => "mime_type LIKE 'image/%'",
        ClipboardCategory::Links => {
            "mime_type NOT LIKE 'image/%' AND
            (text_preview LIKE 'http://%' OR text_preview LIKE 'https://%')"
        }
        ClipboardCategory::Text => {
            "mime_type NOT LIKE 'image/%' AND
            (mime_type LIKE 'text/%' OR text_preview IS NOT NULL)"
        }
    };
    let extra = if full { ", payload, blob_file" } else { "" };
    let safe = valid_entry();
    format!(
        "SELECT {METADATA}{extra} FROM clipboard_entries
         WHERE {safe} AND ({filter})
           AND (?1 IS NULL OR text_preview LIKE ?1 ESCAPE '\\' OR mime_type LIKE ?1 ESCAPE '\\')
         ORDER BY pinned DESC, updated_at_ms DESC, id DESC LIMIT ?2"
    )
}

fn pattern(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(MAX_TEXT_PREVIEW_CHARS).collect();
    Some(format!(
        "%{}%",
        bounded
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    ))
}

impl StateStore {
    /// Complete items, newest first within each pin group. Stops before a
    /// result would exceed 64 MiB. Use summary queries for long lists.
    pub fn recent_clipboard(&self, limit: usize) -> Result<Vec<ClipboardRow>, StoreError> {
        self.search_clipboard("", limit)
    }

    /// Payloads share one read snapshot with their metadata. A second
    /// lookup by row id could pair a previous label with replacement bytes.
    pub fn search_clipboard(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardRow>, StoreError> {
        self.full_rows(query, limit, HYDRATION_BUDGET)
    }

    fn full_rows(
        &self,
        query: &str,
        limit: usize,
        mut available: usize,
    ) -> Result<Vec<ClipboardRow>, StoreError> {
        let mut stmt = self
            .conn
            .prepare_cached(&select(ClipboardCategory::All, true))?;
        let mut rows = stmt.query(params![pattern(query), clamp_clipboard_limit(limit)])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let Ok(info) = Self::map_clipboard_summary(row) else {
                // Legacy rows can contain invalid UTF-8. They should not
                // suppress the next item's text or break unrelated searches.
                continue;
            };
            if info.payload_len > available {
                break;
            }
            let data = match row.get::<_, Option<String>>(10) {
                Ok(Some(file)) => {
                    let Ok(Some(data)) = self.read_external_blob(&file) else {
                        continue;
                    };
                    data
                }
                Ok(None) => row.get(9)?,
                Err(_) => continue,
            };
            if data.len() != info.payload_len {
                continue;
            }
            available -= data.len();
            out.push(ClipboardRow {
                id: info.id,
                mime_type: info.mime_type,
                content_hash: info.content_hash,
                payload: data,
                text_preview: info.text_preview,
                width: info.width,
                height: info.height,
                pinned: info.pinned,
                updated_at_ms: info.updated_at_ms,
            });
        }
        Ok(out)
    }

    pub fn recent_clipboard_summaries(
        &self,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        self.search_clipboard_summaries("", limit)
    }

    pub fn search_clipboard_summaries(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        self.search_clipboard_summaries_filtered(query, ClipboardCategory::All, limit)
    }

    /// The database prefilter keeps the pin/time index. Strict URL checks
    /// run on the previews in Rust. Continue past rejected URLs up to the
    /// ring limit, even when many malformed links precede the first valid one.
    pub fn search_clipboard_summaries_filtered(
        &self,
        query: &str,
        category: ClipboardCategory,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let scan = if matches!(category, ClipboardCategory::Links | ClipboardCategory::Text) {
            MAX_CLIPBOARD_ENTRIES as i64
        } else {
            clamp_clipboard_limit(limit)
        };
        let mut stmt = self.conn.prepare_cached(&select(category, false))?;
        let mut rows = stmt.query(params![pattern(query), scan])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if let Ok(info) = Self::map_clipboard_summary(row)
                && category.matches_summary(&info)
            {
                out.push(info);
                if out.len() == limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Fetch a single validated inline or external payload. An invalid
    /// declared length must never authorize allocating an arbitrary BLOB.
    pub fn get_clipboard_payload(&self, id: i64) -> Result<Option<Vec<u8>>, StoreError> {
        let sql = format!(
            "SELECT payload, blob_file, COALESCE(payload_len, length(payload))
             FROM clipboard_entries WHERE id=?1 AND {}",
            valid_entry()
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let selected = stmt
            .query_row(params![id], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, u32>(2)? as usize,
                ))
            })
            .optional()?;
        let Some((inline, file, size)) = selected else {
            return Ok(None);
        };
        let data = match file {
            Some(name) => self.read_external_blob(&name)?,
            None => Some(inline),
        };
        if data.as_ref().is_some_and(|v| v.len() != size) {
            return Err(invalid_input("wrong clipboard payload length"));
        }
        Ok(data)
    }

    fn map_clipboard_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipboardSummary> {
        Ok(ClipboardSummary {
            id: row.get(0)?,
            mime_type: row.get(1)?,
            content_hash: row.get(2)?,
            payload_len: row.get::<_, u32>(3)? as usize,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_rows_do_not_hide_healthy_entries_or_expose_untrusted_bytes() {
        let db = StateStore::open_in_memory().unwrap();
        let good = db.record_clipboard("text/plain", b"good", 1).unwrap();
        // A two-byte inline payload with false metadata, a competing
        // external source, and overlong/malformed metadata. None can
        // be hydrated or count against the first page of results.
        for (n, change) in [
            "payload_len=1",
            "payload_len=NULL, payload='abc'",
            "blob_file=printf('%064d.blob',42)",
            "text_preview=hex(zeroblob(2048))",
            "mime_type=hex(zeroblob(65))",
            "content_hash=hex(zeroblob(65))",
            "width='bad'",
            "pinned=2",
        ]
        .into_iter()
        .enumerate()
        {
            let id = db
                .upsert_clipboard("text/plain", &format!("id-{n}"), b"xx", 2)
                .unwrap();
            db.conn
                .execute(
                    &format!("UPDATE clipboard_entries SET {change} WHERE id=?1"),
                    [id],
                )
                .unwrap();
            assert_eq!(db.get_clipboard_payload(id).unwrap(), None);
        }
        assert_eq!(db.recent_clipboard(1).unwrap()[0].id, good);
        assert_eq!(
            db.search_clipboard_summaries("text", 1).unwrap()[0].id,
            good
        );
        db.conn
            .execute(
                "UPDATE clipboard_entries SET payload_len=NULL WHERE id=?1",
                [good],
            )
            .unwrap();
        assert_eq!(
            db.get_clipboard_payload(good).unwrap().as_deref(),
            Some(b"good".as_slice())
        );
    }

    #[test]
    fn malformed_text_is_local_and_full_results_obey_a_total_budget() {
        let db = StateStore::open_in_memory().unwrap();
        for (i, v) in [b"a".as_slice(), b"bb", b"ccc", b"malformed"]
            .into_iter()
            .enumerate()
        {
            db.record_clipboard("text/plain", v, i as i64).unwrap();
        }
        db.conn.execute("UPDATE clipboard_entries SET text_preview=CAST(X'ff' AS TEXT) WHERE updated_at_ms=3",[]).unwrap();
        let summaries = db.recent_clipboard_summaries(9).unwrap();
        assert_eq!(summaries.len(), 3);
        let rows = db.full_rows("", usize::MAX, 5).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].payload, b"ccc");
        assert_eq!(rows[1].payload, b"bb");
    }

    #[test]
    fn real_search_statements_keep_the_time_index() {
        let db = StateStore::open_in_memory().unwrap();
        for category in ClipboardCategory::ALL {
            let sql = format!("EXPLAIN QUERY PLAN {}", select(category, false));
            let mut stmt = db.conn.prepare(&sql).unwrap();
            let plans = stmt
                .query_map(params![pattern("%"), 20], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert!(
                plans.iter().all(|p| !p.contains("TEMP B-TREE")),
                "{plans:?}"
            );
            assert!(plans.iter().any(|p| p.contains("USING INDEX")), "{plans:?}");
        }
    }
}
