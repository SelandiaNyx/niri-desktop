//! Domain 10 Sub-Tab 2 (`"editor"`) — Full-OS 3-Category Configuration Editor
//! (`"configs-editor"`).
//!
//! Coordinates `helpers`, `editor_ui`, `file_loader/`, `diff_validate`, and `save_undo`.

mod diff_validate;
mod editor_ui;
mod file_loader;
mod helpers;
mod save_undo;

#[cfg(test)]
mod tests;

pub(in crate::domains::configs_audit) use editor_ui::build_config_editor_card;
#[cfg(test)]
pub(in crate::domains::configs_audit) use helpers::{category_label, format_count_badge};
