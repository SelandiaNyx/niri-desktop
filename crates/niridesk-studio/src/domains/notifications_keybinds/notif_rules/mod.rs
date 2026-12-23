//! Domain 9 Sub-Tab 1 (`"notifications"`) — Per-App Notification Regex/Urgency Rules
//! (`"notif-rules"`) & SQLite Notification History + Live Test Dispatcher (`"notif-history"`).
//!
//! - **Owns**:
//!   - `helpers.rs`: Action/urgency choices, rule localizer, regex validator & write helper.
//!   - `rules_card.rs`: Card `"notif-rules"` shell & creation form.
//!   - `rules_list.rs`: Rule list renderer, reorder/toggle/delete handlers & add-rule handler.
//!   - `history_card.rs`: Card `"notif-history"` SQLite viewer & live test notification tester.
//!   - `tests.rs`: Unit tests for copy, regex validation, and timestamp/action helpers.
//! - **Explicitly does NOT touch**: Niri KDL keybinds or window rules (`keybinds_matrix.rs`,
//!   `window_rules_ui/`), `niridesk-shell` notification rendering, or blocking DB reads on UI init.
//! - **Fault-isolation & safety boundaries**: Uses `runtime.notif_write_lock` for serialized rule
//!   writes, validates regexes before saving, marks user notification payloads `.nd-user-content`,
//!   and disables all mutating/D-Bus actions in `read_only_mode`.

mod helpers;
mod history_card;
mod rules_card;
mod rules_list;
#[cfg(test)]
mod tests;

pub(in crate::domains::notifications_keybinds) use self::history_card::build_notification_history_and_test_card;
pub(in crate::domains::notifications_keybinds) use self::rules_card::build_notification_rules_card;
