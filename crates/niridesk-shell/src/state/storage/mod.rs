//! Read-only projections for shell surfaces, plus a bounded port for mutations.
//! This is the only shell layer allowed to own a live SQLite connection after startup.
//! GTK receives summaries, never a connection or a lock shared with the I/O thread.

mod chat;
pub(crate) use chat::ChatPage;
mod notifications;
mod rules;
pub(crate) use rules::RuleLoads;
mod worker;
pub(crate) use worker::{Port, Service};

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use niridesk_sys::NotificationRuleEngine;
use niridesk_sys::db::{AppFrecency, ClipboardSummary, MAX_CLIPBOARD_ENTRIES, StateStore};

/// A field-specific generation. Never invalidate an unrelated view on a clipboard change.
#[derive(Default)]
pub(crate) struct Revision(Cell<u64>);

impl Revision {
    pub(crate) fn advance(&self) -> u64 {
        let next = self.0.get().saturating_add(1);
        self.0.set(next);
        next
    }

    pub(crate) fn current(&self, token: u64) -> bool {
        self.0.get() == token
    }
}

pub(crate) struct ShellStore {
    history: notifications::History,
    pub port: Port,
    pub frecencies: HashMap<String, AppFrecency>,
    pub clipboard: Rc<Vec<ClipboardSummary>>,
    pub clipboard_revision: Revision,
    pub clipboard_loading: Cell<bool>,
    pub preview_revision: Revision,
    pub clipboard_budget: super::ClipboardBudget,
    pub publish_revision: Revision,
    pub snippet_revision: Revision,
    pub snippet_pending: Cell<bool>,
    pub snippet_expanding: Cell<bool>,
    pub launch_revision: Revision,
    pub chat: ChatPage,
    pub chat_revision: Revision,
    pub chat_pending: bool,
    pub workspace_pending: bool,
    pub calendar_revision: Revision,
    pub rules: RuleLoads,
}

impl ShellStore {
    /// Called before GTK activation. No clipboard BLOB or history of chat bodies is preloaded.
    pub(super) fn hydrate(db: &StateStore) -> Self {
        Self {
            history: notifications::History::load(db),
            port: Port::default(),
            frecencies: db.app_frecencies().unwrap_or_default(),
            clipboard: Rc::new(
                db.recent_clipboard_summaries(MAX_CLIPBOARD_ENTRIES)
                    .unwrap_or_default(),
            ),
            clipboard_revision: Revision::default(),
            clipboard_loading: Cell::new(false),
            preview_revision: Revision::default(),
            clipboard_budget: super::ClipboardBudget::default(),
            publish_revision: Revision::default(),
            snippet_revision: Revision::default(),
            snippet_pending: Cell::new(false),
            snippet_expanding: Cell::new(false),
            launch_revision: Revision::default(),
            chat: ChatPage::default(),
            chat_revision: Revision::default(),
            chat_pending: false,
            workspace_pending: false,
            calendar_revision: Revision::default(),
            rules: RuleLoads::default(),
        }
    }

    pub(super) fn load_rules(store: &StateStore, ephemeral: bool) -> NotificationRuleEngine {
        if !ephemeral {
            return NotificationRuleEngine::load(Some(store), None);
        }
        // Isolated preview fixtures must never fall through to the real JSON rule file.
        let rows = store.load_notification_rule_rows().unwrap_or_default();
        NotificationRuleEngine::new(
            rows.into_iter()
                .filter_map(|j| serde_json::from_str(&j).ok())
                .collect(),
        )
    }
}
