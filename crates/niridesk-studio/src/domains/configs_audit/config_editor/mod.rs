//! The existing configs-editor card coordinates one checked ConfigDocument.
//! UI callbacks hold weak handles, navigation and loading guard drafts, and
//! every save or undo is reviewed against a fixed document before commit.

mod diff_validate;
mod editor_ui;
mod file_loader;
mod helpers;
mod save_undo;
mod session;

pub(crate) use diff_validate::review_path;
pub(crate) use save_undo::review::review_pane;

#[cfg(test)]
mod niri_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod widget_tests;

pub(in crate::domains::configs_audit) use editor_ui::build_config_editor_card;
#[cfg(test)]
pub(in crate::domains::configs_audit) use helpers::{category_label, format_count_badge};
