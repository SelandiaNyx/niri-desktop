//! One bounded local page of a conversation, loaded only when the assistant is opened.
//! The selected profile and the persisted destination must agree before any history
//! is assembled for a request. Older pages and legacy conversations stay readable.

use niridesk_sys::db::{AiConversationRow, StateStore, Transcript};
use niridesk_sys::{AiError, AiProfile, AiSessionManager};

#[derive(Default)]
pub(crate) struct ChatPage {
    pub index: Vec<AiConversationRow>,
    pub selected: Option<String>,
    pub transcript: Transcript,
    pub historical: bool,
    pub local_only: bool,
    pub loaded: bool,
}

impl ChatPage {
    pub(crate) fn read(
        db: &StateStore,
        profile: Option<&AiProfile>,
        requested: Option<&str>,
        before: Option<i64>,
    ) -> Result<Self, AiError> {
        let index = db.conversation_index()?;
        let chosen = match requested {
            Some(cid) => Some(index.iter().find(|row| row.id == cid).ok_or_else(|| {
                AiError::InvalidConfig("conversation no longer available".into())
            })?),
            None => index.first(),
        };
        let mut transcript = Transcript::default();
        let mut local_only = false;
        if let Some(row) = chosen {
            transcript = db.transcript(&row.id, before)?;
            local_only = profile.is_none_or(|active| {
                !AiSessionManager::new(db)
                    .can_continue(&row.id, active)
                    .unwrap_or(false)
            });
        }
        Ok(Self {
            selected: chosen.map(|row| row.id.clone()),
            transcript,
            local_only,
            index,
            historical: before.is_some(),
            loaded: true,
        })
    }
}
