//! Card `"config-backups-history"`: read/preview/prune browser over local `.bak` archives under
//! `$XDG_STATE_HOME/niridesk/config-backups/`.
//!
//! # Responsibilities
//! - `helpers`: pure single-language badge/footer/error/confirmation/a11y formatters and timestamp
//!   + compact byte-size formatting.
//! - `preview_panel`: collapsible read-only monospace content preview inset panel.
//! - `row_build`: per-backup row widgets with async preview and confirmed deletion wiring.
//! - `card_build`: outer card layout, cycle-free [`WeakBackupWidgets`], render loop, and
//!   background directory load hook.
//!
//! # Safety & Invariants
//! - All signal, render, and async completion callbacks capture `glib::WeakRef` handles via
//!   `WeakBackupWidgets` (and `Weak<dyn Fn()>` for the footer toggle), eliminating strong GTK
//!   reference cycles across `refresh_btn`, `btn_close_prev`, `btn_prev`, and `trigger_load`.
//! - All disk reads, directory scans, and deletions run inside `tokio::task::spawn_blocking`.
//! - `config_backups` does not modify snapshot storage (`snapshots_card`) or migration bundles
//!   (`portable_bundle`).

mod card_build;
mod helpers;
mod preview_panel;
mod row_build;

#[cfg(test)]
mod tests;

pub(in crate::domains::configs_audit) use card_build::build_config_backups_card;
