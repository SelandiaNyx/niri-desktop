//! Bounded history projections and immutable per-conversation destinations.
//! A legacy import carries no proof of its endpoint. Its local messages remain
//! readable, but creating a binding is permitted only for a newly inserted ID.
//! Only a digest of the resolved provider address and profile is stored here.

use super::{AiConversationRow, AiMessageRow, StateStore, StoreError, invalid_input};
use rusqlite::{OptionalExtension, params};

const PAGE_MESSAGES: usize = 96;
const PAGE_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub struct Transcript {
    pub messages: Vec<AiMessageRow>,
    pub has_older: bool,
}

impl StateStore {
    pub(crate) fn create_bound_conversation(
        &self,
        row: &AiConversationRow,
        destination: &str,
    ) -> Result<(), StoreError> {
        let tx = self.begin_immediate()?;
        if self.get_ai_conversation(&row.id)?.is_some() {
            return Err(invalid_input("conversation already exists"));
        }
        self.upsert_ai_conversation(row)?;
        self.conn.execute(
            "INSERT INTO ai_destinations (conversation_id, destination) VALUES (?1, ?2)",
            params![row.id, destination],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn matches_destination(
        &self,
        id: &str,
        destination: &str,
    ) -> Result<bool, StoreError> {
        let matched = self
            .conn
            .query_row(
                "SELECT 1 FROM ai_destinations WHERE conversation_id = ?1 AND destination = ?2",
                params![id, destination],
                |_| Ok(()),
            )
            .optional()?;
        Ok(matched.is_some())
    }

    /// The dropdown never needs a conversation's (possibly large) system prompt.
    pub fn conversation_index(&self) -> Result<Vec<AiConversationRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, profile_id, title, model, created_at_ms, updated_at_ms
             FROM ai_conversations ORDER BY updated_at_ms DESC, rowid DESC LIMIT 500",
        )?;
        stmt.query_map([], |row| {
            Ok(AiConversationRow {
                id: row.get(0)?,
                profile_id: row.get(1)?,
                title: row.get(2)?,
                model: row.get(3)?,
                system_prompt: String::new(),
                created_at_ms: row.get(4)?,
                updated_at_ms: row.get(5)?,
            })
        })?
        .collect::<Result<_, _>>()
        .map_err(StoreError::from)
    }

    /// Read newest-first so a long conversation can never silently omit the
    /// question just typed. Check byte length before allocating each Rust String.
    pub fn transcript(&self, id: &str, before: Option<i64>) -> Result<Transcript, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, role, length(CAST(content AS BLOB)), content, created_at_ms
             FROM ai_messages WHERE conversation_id = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
        )?;
        let mut rows = stmt.query(params![
            id,
            before.unwrap_or(i64::MAX),
            (PAGE_MESSAGES + 1) as i64
        ])?;
        let mut page = Transcript::default();
        let mut remaining = PAGE_BYTES;
        while let Some(row) = rows.next()? {
            let size = usize::try_from(row.get::<_, i64>(2)?)
                .map_err(|_| invalid_input("invalid message length"))?;
            if size > remaining || page.messages.len() == PAGE_MESSAGES {
                if page.messages.is_empty() {
                    return Err(invalid_input("message exceeds page size"));
                }
                page.has_older = true;
                break;
            }
            remaining -= size;
            page.messages.push(AiMessageRow {
                id: row.get(0)?,
                conversation_id: id.to_owned(),
                role: row.get(1)?,
                content: row.get(3)?,
                created_at_ms: row.get(4)?,
            });
        }
        page.messages.reverse();
        Ok(page)
    }
}
