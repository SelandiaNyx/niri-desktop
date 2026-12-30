//! Isolated visual Niri window-rules engine (`conf/custom-window-rules.kdl`), SQLite notification
//! history reader, and live desktop test-notification dispatcher (`D-Bus` + `notify-send` fallback).
//!
//! - **What this module owns**: Thin re-export facade joining:
//!   1. `validation`: marker/bound constants, [`CustomWindowRule`], KDL escaping, regex syntax
//!      validation, and rule normalization.
//!   2. `kdl_codec`: canonical KDL blocks with byte-preserving outer spans.
//!   3. `reviewed`: selected-document validation, replayable undo, passive reload observation.
//!   4. `persistence_and_notify`: notification history and test-notification delivery.
//! - **Explicitly does NOT touch**: Native desktop rules (`conf/windows.kdl`), game rules
//!   (`conf/window-rules-games.kdl`), GPU render guard (`conf/render-guard.kdl`), custom keybinds
//!   (`conf/custom-binds.kdl`), user overrides (`conf/local.kdl`), or `/etc` configs.
//! - **Fault-isolation & safety boundaries**: Rejects KDL injection, malformed regexes, control
//!   chars, and out-of-range bounds; preserves hand-authored content outside managed markers;
//!   validates staged full KDL trees before atomically swapping `conf/custom-window-rules.kdl`.

mod kdl_codec;
mod persistence_and_notify;
mod reviewed;
#[cfg(test)]
mod tests;
mod validation;

pub use kdl_codec::{parse_custom_window_rules_from_kdl, render_custom_window_rules_block};
pub use persistence_and_notify::{
    TestNotificationDeliveryMethod, TestNotificationOutcome, build_notify_send_args,
    clear_notification_history_from, load_recent_notification_history,
    load_recent_notification_history_from, send_test_desktop_notification,
};
pub use reviewed::{Change, Issue, Mutation, Snapshot};
pub(crate) use validation::is_bidi_format_char;
pub use validation::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER,
    CUSTOM_WINDOW_RULES_FILE_HEADER, CUSTOM_WINDOW_RULES_REL_PATH, CustomWindowRule,
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY, MIN_WINDOW_RULE_COLUMN_PROPORTION,
    MIN_WINDOW_RULE_OPACITY, escape_kdl_string, validate_custom_window_rule,
    validate_window_rule_regex,
};
