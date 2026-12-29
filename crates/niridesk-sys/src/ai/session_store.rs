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

/// Resolve through exactly the same code as the HTTP sender. Changing a key or
/// model at one provider does not move history. A different endpoint or profile does.
fn destination(profile: &AiProfile) -> Result<String, AiError> {
    let (url, _, native) = super::streaming::resolve_chat_completions_url(&profile.settings)?;
    let canonical = reqwest::Url::parse(&url)
        .map_err(|_| AiError::InvalidConfig("invalid provider URL".into()))?;
    let encoded = serde_json::to_vec(&(&profile.id, canonical.as_str(), native))?;
    Ok(crate::db::sha256_hex(&encoded))
}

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
        self.store.create_bound_conversation(&row, &destination(profile)?)?;
        Ok(row)
    }

    /// Existing databases intentionally have no default binding.
    pub fn can_continue(&self, id: &str, profile: &AiProfile) -> Result<bool, AiError> {
        Ok(self.store.matches_destination(id, &destination(profile)?)?)
    }

    /// Prepare a single send against its original recipient. Never silently switch
    /// a missing, legacy or mismatched history to the currently selected provider.
    /// Retrying an interrupted request can reuse its final unanswered user row.
    pub fn prepare_send(
        &self, profile: &AiProfile, conversation_id: Option<&str>, prompt: &str,
        fallback_system_prompt: &str,
    ) -> Result<(String, Vec<AiChatMessage>), AiError> {
        if prompt.trim().is_empty() || prompt.len() > crate::db::MAX_AI_MESSAGE_BYTES {
            return Err(AiError::InvalidConfig("invalid prompt size".into()));
        }
        let conversation = if let Some(id) = conversation_id {
            if !self.can_continue(id, profile)? {
                return Err(AiError::InvalidConfig("different conversation destination".into()));
            }
            self.store.get_ai_conversation(id)?
                .ok_or_else(|| AiError::InvalidConfig("conversation unavailable".into()))?
        } else {
            let title: String = prompt.chars().take(28).collect();
            self.create_conversation(profile, &title)?
        };
        let id = &conversation.id;
        let repeated = self.store.transcript(id, None)?.messages.last()
            .is_some_and(|m| m.role == "user" && m.content == prompt);
        if !repeated {
            self.record_user_prompt(id, prompt)?;
        }
        let context = self.build_context_messages(&conversation, fallback_system_prompt)?;
        if !self.can_continue(id, profile)?
            || !context.last().is_some_and(|m| m.role == "user" && m.content == prompt)
        {
            return Err(AiError::InvalidConfig("conversation changed".into()));
        }
        Ok((conversation.id, context))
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

    /// Assemble the latest bounded multi-turn `[system, ...history]` message array ready for streaming.
    pub fn build_context_messages(
        &self,
        conversation: &AiConversationRow,
        fallback_system_prompt: &str,
    ) -> Result<Vec<AiChatMessage>, AiError> {
        let rows = self.store.transcript(&conversation.id, None)?.messages;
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
