//! App launch frecency (`app_frecency`), multi-turn AI conversation/message history
//! (`ai_conversations`, `ai_messages`), and 24-slot color swatch ring (`color_swatches`) repos.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    MAX_COLOR_SWATCHES, StateStore, StoreError, has_control_or_bidi, invalid_input,
    sanitize_multiline_text, sanitize_single_line_text,
};

const MAX_DESKTOP_ID_BYTES: usize = 512;
const MAX_FRECENCY_ROWS: i64 = 4_096;
const MAX_AI_ID_BYTES: usize = 128;
const MAX_AI_PROFILE_ID_CHARS: usize = 128;
const MAX_AI_TITLE_CHARS: usize = 256;
const MAX_AI_MODEL_CHARS: usize = 128;
const MAX_AI_SYSTEM_PROMPT_CHARS: usize = 16_384;
const MAX_AI_CONV_LIST_LIMIT: usize = 1_000;
pub(crate) const MAX_AI_MESSAGE_BYTES: usize = 512 * 1024;
const MAX_AI_MESSAGES_FETCH: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AppFrecency {
    pub launch_count: u64,
    pub last_launched_ms: i64,
}

/// Stored AI assistant conversation metadata in SQLite WAL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConversationRow {
    pub id: String,
    pub profile_id: String,
    pub title: String,
    pub model: String,
    pub system_prompt: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Stored AI assistant message row in SQLite WAL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiMessageRow {
    pub id: i64,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub created_at_ms: i64,
}

/// Stored color picker swatch row in SQLite WAL (24-item ring buffer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorSwatchRow {
    pub hex: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub picked_at_ms: i64,
}

impl AppFrecency {
    /// Compute time-decayed frecency score relative to `now_ms`.
    pub fn score(&self, now_ms: i64) -> f64 {
        let age_hours = ((now_ms.saturating_sub(self.last_launched_ms)) as f64) / 3_600_000.0;
        let recency_weight = if age_hours <= 4.0 {
            4.0
        } else if age_hours <= 24.0 {
            2.5
        } else if age_hours <= 168.0 {
            1.5
        } else {
            0.8
        };
        ((self.launch_count as f64).ln_1p() * 25.0) * recency_weight
    }
}


impl StateStore {
    /// Increment launch counter and update last-launched timestamp for `desktop_id`.
    pub fn record_app_launch(&self, desktop_id: &str, now_ms: i64) -> Result<(), StoreError> {
        if desktop_id.is_empty()
            || desktop_id.len() > MAX_DESKTOP_ID_BYTES
            || has_control_or_bidi(desktop_id)
        {
            return Err(invalid_input("invalid desktop_id"));
        }
        self.conn.execute(
            "INSERT INTO app_frecency (desktop_id, launch_count, last_launched_ms)
             VALUES (?1, 1, ?2)
             ON CONFLICT(desktop_id) DO UPDATE SET
                 launch_count = CASE
                     WHEN app_frecency.launch_count < 9007199254740991
                     THEN app_frecency.launch_count + 1
                     ELSE app_frecency.launch_count
                 END,
                 last_launched_ms = excluded.last_launched_ms",
            params![desktop_id, now_ms],
        )?;
        Ok(())
    }

    /// Load the full `desktop_id -> AppFrecency` map for Omni-Ray launcher ranking.
    pub fn app_frecencies(&self) -> Result<HashMap<String, AppFrecency>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT desktop_id, launch_count, last_launched_ms
             FROM app_frecency
             ORDER BY last_launched_ms DESC
             LIMIT ?1",
        )?;
        let mut map = HashMap::new();
        let mut rows = stmt.query(params![MAX_FRECENCY_ROWS])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            let ts: i64 = row.get(2)?;
            map.insert(
                id,
                AppFrecency {
                    launch_count: u64::try_from(count.max(0)).unwrap_or(0),
                    last_launched_ms: ts,
                },
            );
        }
        Ok(map)
    }

    // ========================================================================
    // AI Conversations & Multi-Turn Messages (SQLite WAL)
    // ========================================================================

    /// Create or update an AI conversation metadata row.
    pub fn upsert_ai_conversation(&self, conv: &AiConversationRow) -> Result<(), StoreError> {
        if conv.id.is_empty() || conv.id.len() > MAX_AI_ID_BYTES || has_control_or_bidi(&conv.id) {
            return Err(invalid_input("invalid AI conversation id"));
        }
        let profile_id = sanitize_single_line_text(&conv.profile_id, MAX_AI_PROFILE_ID_CHARS);
        let title = sanitize_single_line_text(&conv.title, MAX_AI_TITLE_CHARS);
        let model = sanitize_single_line_text(&conv.model, MAX_AI_MODEL_CHARS);
        let system_prompt =
            sanitize_multiline_text(&conv.system_prompt, MAX_AI_SYSTEM_PROMPT_CHARS);
        self.conn.execute(
            "INSERT INTO ai_conversations
                 (id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 profile_id = excluded.profile_id,
                 title = excluded.title,
                 model = excluded.model,
                 system_prompt = excluded.system_prompt,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                conv.id,
                profile_id,
                title,
                model,
                system_prompt,
                conv.created_at_ms,
                conv.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    /// Fetch a single AI conversation metadata row by `id`.
    pub fn get_ai_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<AiConversationRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms
                 FROM ai_conversations
                 WHERE id = ?1",
                params![conversation_id],
                |row| {
                    Ok(AiConversationRow {
                        id: row.get(0)?,
                        profile_id: row.get(1)?,
                        title: row.get(2)?,
                        model: row.get(3)?,
                        system_prompt: row.get(4)?,
                        created_at_ms: row.get(5)?,
                        updated_at_ms: row.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    /// List AI conversations ordered by `updated_at_ms DESC`.
    pub fn list_ai_conversations(
        &self,
        profile_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AiConversationRow>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let bounded_limit = i64::try_from(limit.min(MAX_AI_CONV_LIST_LIMIT)).unwrap_or(i64::MAX);
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<AiConversationRow> {
            Ok(AiConversationRow {
                id: row.get(0)?,
                profile_id: row.get(1)?,
                title: row.get(2)?,
                model: row.get(3)?,
                system_prompt: row.get(4)?,
                created_at_ms: row.get(5)?,
                updated_at_ms: row.get(6)?,
            })
        };

        if let Some(pid) = profile_filter {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms
                 FROM ai_conversations
                 WHERE profile_id = ?1
                 ORDER BY updated_at_ms DESC, created_at_ms DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![pid, bounded_limit], map_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
        } else {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms
                 FROM ai_conversations
                 ORDER BY updated_at_ms DESC, created_at_ms DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![bounded_limit], map_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
        }
    }

    /// Delete an AI conversation and cascade-delete all its messages.
    pub fn delete_ai_conversation(&self, conversation_id: &str) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "DELETE FROM ai_conversations WHERE id = ?1",
            params![conversation_id],
        )?;
        Ok(changed > 0)
    }

    /// Append a message (`"system"` | `"user"` | `"assistant"`) to `conversation_id`,
    /// bumping `ai_conversations.updated_at_ms`.
    pub fn append_ai_message(
        &self,
        conversation_id: &str,
        role: &str,
        content: &str,
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        if conversation_id.is_empty()
            || conversation_id.len() > MAX_AI_ID_BYTES
            || has_control_or_bidi(conversation_id)
        {
            return Err(invalid_input("invalid AI conversation id"));
        }
        if !matches!(role, "system" | "user" | "assistant") {
            return Err(invalid_input("invalid AI message role"));
        }
        if content.len() > MAX_AI_MESSAGE_BYTES {
            return Err(invalid_input("AI message exceeds 512 KiB limit"));
        }
        let tx = self.begin_immediate()?;
        self.conn.execute(
            "INSERT INTO ai_messages (conversation_id, role, content, created_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![conversation_id, role, content, now_ms],
        )?;
        let msg_id = self.conn.last_insert_rowid();
        self.conn.execute(
            "UPDATE ai_conversations SET updated_at_ms = ?1 WHERE id = ?2",
            params![now_ms, conversation_id],
        )?;
        tx.commit()?;
        Ok(msg_id)
    }

    /// Fetch messages in `conversation_id` in chronological order (bounded to prevent OOM).
    pub fn list_ai_messages(&self, conversation_id: &str) -> Result<Vec<AiMessageRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, conversation_id, role, content, created_at_ms
             FROM ai_messages
             WHERE conversation_id = ?1
             ORDER BY id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![conversation_id, MAX_AI_MESSAGES_FETCH], |row| {
            Ok(AiMessageRow {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                role: row.get(2)?,
                content: row.get(3)?,
                created_at_ms: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Clear all messages inside `conversation_id` while retaining the conversation shell.
    pub fn clear_ai_conversation_messages(
        &self,
        conversation_id: &str,
    ) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "DELETE FROM ai_messages WHERE conversation_id = ?1",
            params![conversation_id],
        )?)
    }

    // ========================================================================
    // Color Swatches Ring Buffer (Max 24 Recent Colors)
    // ========================================================================

    /// Upsert a picked RGBA color swatch into the 24-item ring buffer (`color_swatches`).
    pub fn record_color_swatch(
        &self,
        r: u8,
        g: u8,
        b: u8,
        a: u8,
        now_ms: i64,
    ) -> Result<String, StoreError> {
        let hex = if a == 255 {
            format!("#{r:02X}{g:02X}{b:02X}")
        } else {
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
        };
        let tx = self.begin_immediate()?;
        let max_seq: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM color_swatches",
            [],
            |row| row.get(0),
        )?;
        let next_seq = max_seq.saturating_add(1);
        self.conn.execute(
            "INSERT INTO color_swatches (hex, r, g, b, a, picked_at_ms, seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(hex) DO UPDATE SET
                 r = excluded.r,
                 g = excluded.g,
                 b = excluded.b,
                 a = excluded.a,
                 picked_at_ms = excluded.picked_at_ms,
                 seq = excluded.seq",
            params![
                hex,
                i64::from(r),
                i64::from(g),
                i64::from(b),
                i64::from(a),
                now_ms,
                next_seq
            ],
        )?;

        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM color_swatches", [], |row| row.get(0))?;
        let excess = total.saturating_sub(MAX_COLOR_SWATCHES as i64);
        if excess > 0 {
            self.conn.execute(
                "DELETE FROM color_swatches
                 WHERE hex IN (
                     SELECT hex FROM color_swatches
                     ORDER BY picked_at_ms ASC, seq ASC
                     LIMIT ?1
                 )",
                params![excess],
            )?;
        }
        tx.commit()?;
        Ok(hex)
    }

    /// Return up to `MAX_COLOR_SWATCHES` recent picked color swatches newest-first.
    pub fn list_color_swatches(&self) -> Result<Vec<ColorSwatchRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT hex, r, g, b, a, picked_at_ms
             FROM color_swatches
             ORDER BY picked_at_ms DESC, seq DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![MAX_COLOR_SWATCHES as i64], |row| {
            Ok(ColorSwatchRow {
                hex: row.get(0)?,
                r: row.get::<_, i64>(1)?.clamp(0, 255) as u8,
                g: row.get::<_, i64>(2)?.clamp(0, 255) as u8,
                b: row.get::<_, i64>(3)?.clamp(0, 255) as u8,
                a: row.get::<_, i64>(4)?.clamp(0, 255) as u8,
                picked_at_ms: row.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Delete a color swatch by `#RRGGBB` / `#RRGGBBAA` hex key.
    pub fn delete_color_swatch(&self, hex: &str) -> Result<bool, StoreError> {
        let normalized = hex.trim().to_ascii_uppercase();
        let key = if normalized.starts_with('#') {
            normalized
        } else {
            format!("#{normalized}")
        };
        let changed = self
            .conn
            .execute("DELETE FROM color_swatches WHERE hex = ?1", params![key])?;
        Ok(changed > 0)
    }

    /// Clear all stored color swatches.
    pub fn clear_color_swatches(&self) -> Result<usize, StoreError> {
        Ok(self.conn.execute("DELETE FROM color_swatches", [])?)
    }

    // ========================================================================
    // Notification Rules Persistence (`notification_rules` ordered table)
    // ========================================================================


}
