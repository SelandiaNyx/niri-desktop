//! Card `"configs-portable-bundle"`: portable `.tar.gz` cross-machine migration bundle
//! export, tar-slip-proof preview, and validated transactional import.
//!
//! # Responsibilities
//! - `copy_and_sanitize`: single-language category/summary/error formatters and Unicode
//!   Bidi/control-char display sanitization (`sanitize_bundle_display_text`).
//! - `widgets_and_export`: card layout, cycle-free `WeakBundleWidgets` handle bundle, and
//!   `FileDialog::save` export wiring.
//! - `preview_and_import`: `FileDialog::open` read-only tar-slip-safe preview wiring and
//!   confirmed transactional import wiring (with `spawn_blocking` post-import state reloads).
//!
//! # Safety & Invariants
//! - All signal, dialog, and async completion callbacks hold `WeakBundleWidgets` (`glib::WeakRef`)
//!   only — zero strong GTK widget reference cycles across `btn_export`/`btn_preview`/`btn_import`.
//! - Untrusted archive paths and error strings are sanitized before reaching GTK labels, tooltips,
//!   or toasts, while raw `PathBuf` values stay untouched for backend archive operations.
//! - Post-import synchronous disk reads execute inside `tokio::task::spawn_blocking`.

mod copy_and_sanitize;
mod preview_and_import;
mod widgets_and_export;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(in crate::domains::configs_audit) use copy_and_sanitize::{
    format_bundle_category_badge, format_bundle_preview_summary,
};
pub(in crate::domains::configs_audit) use widgets_and_export::build_portable_bundle_card;
