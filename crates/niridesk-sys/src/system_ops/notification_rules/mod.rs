//! SwayNC-compatible per-application notification rule engine (`NotificationRuleEngine`)
//! backed by a pure-Rust bounded-backtracking regex evaluator, quiet-hours DND schedule, and
//! versioned SQLite persistence.
//!
//! - **Submodule layout**:
//!   - `regex_vm/` — Bounded-backtracking AST regex parser/evaluator & validator.
//!   - `engine.rs` — Rule types, SwayNC JSON import, evaluation and silence helpers.
//!   - `snapshot.rs` — Legacy JSON import, field preservation and conditional save/undo.
//!   - `dnd_schedule.rs` — Fault-isolated quiet-hours schedule configuration (`dnd_schedule.json`).
//!   - `tests.rs` — Unit & fuzz tests for regex bounds, rule matching, persistence & DND wrap-around.
//! - **Managed paths & APIs**: `StateStore` (`notification_rules` SQLite table), first-use import of
//!   `$XDG_STATE_HOME/niridesk/notification_rules.json`, `$XDG_STATE_HOME/niridesk/dnd_schedule.json`,
//!   and SwayNC `notification-visibility` JSON import (`from_swaync_json`).
//! - **Explicitly does NOT touch**: D-Bus notification daemon socket ownership, notification
//!   rendering/UI widgets, or unrelated desktop/system configuration files.
//! - **Fault-isolation & safety boundaries**: Regex compilation caps nesting depth (`MAX_REGEX_DEPTH = 64`),
//!   evaluation bounds steps (`MAX_REGEX_STEPS = 65_536`) to prevent ReDoS/stack overflow, and
//!   malformed rules are marked `valid = false` and safely skipped without breaking other rules or
//!   notification delivery.

mod dnd_schedule;
mod engine;
mod regex_vm;
mod sanitize;
mod snapshot;
pub use snapshot::NotificationRulesSnapshot;

pub use dnd_schedule::{
    DndScheduleConfig, default_dnd_schedule_path, load_dnd_schedule_from, save_dnd_schedule_to,
};
pub use engine::{
    NotificationEvalInput, NotificationRule, NotificationRuleAction, NotificationRuleDecision,
    NotificationRuleEngine, build_silence_app_rule, escape_regex_literal, silence_app_default,
    silence_app_in_store, silence_app_rule_id, upsert_silence_app_rule,
};
pub use regex_vm::validate_notification_regex;

#[cfg(test)]
mod tests;
