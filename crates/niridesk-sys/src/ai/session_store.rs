//! SQLite WAL Multi-Turn AI Session Manager (`ai::session_store`).
//!
//! - **What this file owns**: Creating, listing, loading, appending messages to, deleting, and
//!   assembling prompt context for conversations stored in `StateStore`.
//! - **Explicitly does NOT touch**: Performs no network requests or JSON config writes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::db::{AiConversationRow, AiMessageRow, StateStore};

use super::config::{AiChatMessage, AiError, AiProfile};
use super::sanitize::sanitize_single_line_text;

/// High-level SQLite session helper for creating/continuing conversations in the `Mod+A` AI Drawer.
pub struct AiSessionManager<'a> {
    store: &'a StateStore,
}

impl<'a> AiSessionManager<'a> {
    pub fn new(store: &'a StateStore) -> Self {
        Self { store }
    }

    pub fn create_conversation(
        &self,
        profile: &AiProfile,
        title: &str,
    ) -> Result<AiConversationRow, AiError> {
        static CONV_SEQ: AtomicU64 = AtomicU64::new(1);
        let now_ms = current_unix_ms();
        let seq = CONV_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("conv-{now_ms}-{:04x}-{seq}", std::process::id() & 0xffff);
        let sanitized_title = sanitize_single_line_text(title, 120);
        let row = AiConversationRow {
            id,
            profile_id: sanitize_single_line_text(&profile.id, 64),
            title: if sanitized_title.is_empty() {
                "New Chat".to_string()
            } else {
                sanitized_title
            },
            model: sanitize_single_line_text(&profile.settings.model, 256),
            system_prompt: profile.settings.system_prompt.clone(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        self.store.upsert_ai_conversation(&row)?;
        Ok(row)
    }

    pub fn list_conversations(
        &self,
        profile_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AiConversationRow>, AiError> {
        Ok(self.store.list_ai_conversations(profile_filter, limit)?)
    }

    pub fn load_messages(&self, conversation_id: &str) -> Result<Vec<AiMessageRow>, AiError> {
        Ok(self.store.list_ai_messages(conversation_id)?)
    }

    pub fn record_user_prompt(
        &self,
        conversation_id: &str,
        prompt: &str,
    ) -> Result<i64, AiError> {
        Ok(self
            .store
            .append_ai_message(conversation_id, "user", prompt, current_unix_ms())?)
    }

    pub fn record_assistant_reply(
        &self,
        conversation_id: &str,
        reply: &str,
    ) -> Result<i64, AiError> {
        Ok(self
            .store
            .append_ai_message(conversation_id, "assistant", reply, current_unix_ms())?)
    }

    pub fn delete_conversation(&self, conversation_id: &str) -> Result<bool, AiError> {
        Ok(self.store.delete_ai_conversation(conversation_id)?)
    }

    /// Assemble the complete multi-turn `[system, ...history]` message array ready for streaming.
    pub fn build_context_messages(
        &self,
        conversation: &AiConversationRow,
        fallback_system_prompt: &str,
    ) -> Result<Vec<AiChatMessage>, AiError> {
        let rows = self.store.list_ai_messages(&conversation.id)?;
        let mut out = Vec::with_capacity(rows.len() + 1);
        let sys = if !conversation.system_prompt.trim().is_empty() {
            conversation.system_prompt.trim()
        } else {
            fallback_system_prompt.trim()
        };
        if !sys.is_empty() {
            out.push(AiChatMessage {
                role: "system".to_string(),
                content: sys.to_string(),
            });
        }
        for r in rows {
            out.push(AiChatMessage {
                role: r.role,
                content: r.content,
            });
        }
        Ok(out)
    }
}

pub(super) fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
