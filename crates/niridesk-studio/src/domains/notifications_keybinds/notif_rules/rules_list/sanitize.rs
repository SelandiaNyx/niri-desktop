//! Display-text Bidi/control sanitizer, weak GTK handle bundles, and shared context for
//! `notifications_keybinds::notif_rules::rules_list`.
//!
//! - **Owns**: Unicode Bidi/control stripping for labels, tooltips, a11y labels, dialogs, and error
//!   strings; `WeakNotifAddWidgets` and `RuleListCtx` weak-ref bundles to prevent strong GTK cycles.
//! - **Does NOT own**: Backend mutation or persistence (raw rule IDs, names, and regexes MUST stay
//!   unmodified when matching state or saving to SQLite/JSON).
//! - **Safety**: Pure sanitization, zero `unsafe`, zero panicking paths, bounded character outputs.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;

use super::NotifRulesUi;
use super::session::Session;
use crate::domains::DomainCoordinator;
pub(in crate::domains::notifications_keybinds::notif_rules) use crate::domains::sanitize::sanitize_single_line as sanitize_rule_display_text;
use crate::runtime::StudioRuntime;

pub(super) type RebuildRulesFn = Rc<dyn Fn()>;

/// Maximum displayed character count (including trailing `'…'`) for rule titles.
pub(super) const RULE_TITLE_MAX_CHARS: usize = 120;
/// Maximum displayed character count (including trailing `'…'`) for rule match summaries.
pub(super) const RULE_PATTERN_MAX_CHARS: usize = 200;
/// Maximum displayed character count (including trailing `'…'`) for regex error details.
pub(in crate::domains::notifications_keybinds::notif_rules) const RULE_ERROR_MAX_CHARS: usize = 200;

/// Format the fallback localized title for an unnamed or control-only notification rule.
pub(super) fn fallback_rule_title(idx: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("通知过滤规则 #{:02}", idx + 1)
    } else {
        format!("Notification Rule #{:02}", idx + 1)
    }
}

/// Sanitize a localized rule title for display without altering empty-title fallback semantics.
/// If a user-supplied title becomes empty after stripping control/Bidi chars, falls back to the
/// localized default title and clears `title_is_user`.
pub(super) fn sanitize_rule_title_for_display(
    raw_title: &str,
    is_user: bool,
    idx: usize,
    loc: UiLocale,
) -> (String, bool) {
    let cleaned = sanitize_rule_display_text(raw_title, RULE_TITLE_MAX_CHARS);
    if cleaned.is_empty() {
        (fallback_rule_title(idx, loc), false)
    } else {
        (cleaned, is_user)
    }
}

/// Weak references to add-rule form widgets so `btn_add_rule` never forms a strong GTK reference
/// cycle with the `Entry` widgets that trigger it via `connect_activate`.
#[derive(Clone)]
pub(super) struct WeakNotifAddWidgets {
    pub(super) name_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) app_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) summary_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) action_dd: glib::WeakRef<gtk4::DropDown>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
}

impl WeakNotifAddWidgets {
    pub(super) fn from_ui(ui: &NotifRulesUi<'_>) -> Self {
        Self {
            name_entry: ui.name_entry.downgrade(),
            app_entry: ui.app_entry.downgrade(),
            summary_entry: ui.summary_entry.downgrade(),
            action_dd: ui.action_dd.downgrade(),
            status_lbl: ui.rules_status_lbl.downgrade(),
        }
    }

    pub(super) fn clear_entries(&self) {
        if let Some(e) = self.name_entry.upgrade() {
            e.set_text("");
        }
        if let Some(e) = self.app_entry.upgrade() {
            e.set_text("");
        }
        if let Some(e) = self.summary_entry.upgrade() {
            e.set_text("");
        }
    }
}

/// Shared state/weak-handle context for rule row actions and add-rule submission.
#[derive(Clone)]
pub(super) struct RuleListCtx {
    pub(super) session: Rc<Session>,
    pub(super) busy: Rc<Cell<bool>>,
    pub(super) runtime: StudioRuntime,
    pub(super) rebuild_slot: Weak<RefCell<Option<RebuildRulesFn>>>,
    pub(super) coord: DomainCoordinator,
    pub(super) validate_inputs: Weak<dyn Fn()>,
    pub(super) loc: UiLocale,
}

impl RuleListCtx {
    pub(super) fn validate_if_alive(&self) {
        if let Some(v) = self.validate_inputs.upgrade() {
            v();
        }
    }

    pub(super) fn rebuild_if_alive(&self) {
        // Clone callback and drop `RefCell` borrow before invoking so re-entrant teardown never panics.
        let cb = self.rebuild_slot.upgrade().and_then(|s| s.borrow().clone());
        if let Some(cb) = cb {
            cb();
        }
    }

}
