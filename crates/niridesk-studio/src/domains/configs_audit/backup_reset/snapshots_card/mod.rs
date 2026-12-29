//! Card `"kdl-snapshots"`: KDL snapshot creation, restoration, deletion, and factory reset host.
//!
//! # Responsibilities
//! - `helpers`: deletion traversal guard, reload warning/title formatters, and Bidi-safe snapshot
//!   label sanitization.
//! - `row_build`: individual snapshot row widgets with `glib::WeakRef` status handles.
//! - `card_build`: outer card layout, `WeakSnapshotsWidgets` rebuild hook, and create flow.
//!
//! # Safety & Invariants
//! - `validate_and_delete_snapshot_dir` rejects symlinks, traversal, control chars, and escaped
//!   directories before invoking `remove_dir_all`.
//! - All rebuild, confirm, and async callbacks capture `glib::WeakRef` only so destroying the card
//!   releases every widget cleanly.

mod card_build;
mod helpers;
mod row_build;

#[cfg(test)]
mod tests;

pub(in crate::domains::configs_audit) use card_build::build_snapshots_and_factory_card;
pub(super) use helpers::{
    INITIAL_BACKUP_CAP, MAX_FETCH_BACKUPS, MAX_SNAPSHOT_ERROR_CHARS,
    sanitize_snapshot_display,
};
#[cfg(test)]
pub(in crate::domains::configs_audit) use helpers::localize_snapshot_title;
#[cfg(test)]
pub(super) use helpers::{format_reload_warning_suffix, validate_and_delete_snapshot_dir};
