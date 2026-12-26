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
use niridesk_sys::NotificationRule;

use super::NotifRulesUi;
use super::super::helpers::persist_notification_rules_with_feedback;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) type RebuildRulesFn = Rc<dyn Fn()>;

/// Maximum displayed character count (including trailing `'…'`) for rule titles.
pub(super) const RULE_TITLE_MAX_CHARS: usize = 120;
/// Maximum displayed character count (including trailing `'…'`) for rule match summaries.
pub(super) const RULE_PATTERN_MAX_CHARS: usize = 200;
/// Maximum displayed character count (including trailing `'…'`) for regex error details.
pub(in crate::domains::notifications_keybinds::notif_rules) const RULE_ERROR_MAX_CHARS: usize = 200;

/// Returns `true` for the canonical 17 Unicode Bidi override/isolate/mark and zero-width/BOM
/// format characters that can reorder or hide glyphs inside GTK labels, a11y labels, or dialogs.
const fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted rule names, regex summaries, or backend errors for single-line GTK display.
///
/// - Strips the canonical 17 Bidi/zero-width/BOM format characters and remaining C0/C1 controls.
/// - Collapses all Unicode whitespace (including `\r`, `\n`, `\t`, `\x0B`, `\x0C`, `\u{0085}`)
///   BEFORE checking `char::is_control()` so line breaks/tabs separate tokens instead of fusing.
/// - Bounds output inside the loop to `max_chars` Unicode scalar values, reserving trailing `'…'`
///   on truncation and trimming any space immediately before `'…'`.
pub(in crate::domains::notifications_keybinds::notif_rules) fn sanitize_rule_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for c in raw.chars() {
        if is_bidi_or_invisible_format(c) {
            continue;
        }
        if c.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(c);
        out_len += 1;
    }

    if truncated {
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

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
    pub(super) state: Rc<RefCell<Vec<NotificationRule>>>,
    pub(super) busy: Rc<Cell<bool>>,
    pub(super) runtime: StudioRuntime,
    pub(super) rebuild_slot: Weak<RefCell<Option<RebuildRulesFn>>>,
    pub(super) coord: DomainCoordinator,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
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

    /// Persist `candidate` asynchronously, committing it to `self.state` only on success and
    /// always clearing `busy`, re-validating inputs, and rebuilding the list afterwards.
    pub(super) fn persist_candidate(
        &self,
        candidate: Vec<NotificationRule>,
        status_lbl: &gtk4::Label,
        success_msg: Option<&'static str>,
        on_committed: impl FnOnce() + 'static,
    ) {
        let candidate_done = candidate.clone();
        let ctx_done = self.clone();
        persist_notification_rules_with_feedback(
            &self.runtime,
            candidate,
            &self.coord,
            status_lbl,
            success_msg,
            self.loc,
            move |persisted| {
                ctx_done.busy.set(false);
                if persisted {
                    *ctx_done.state.borrow_mut() = candidate_done;
                    on_committed();
                }
                ctx_done.validate_if_alive();
                ctx_done.rebuild_if_alive();
            },
        );
    }
}
