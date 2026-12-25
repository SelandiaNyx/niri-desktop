//! Core 4 and extended 5 XDG default application role cards (`"default-apps"` and
//! `"default-apps-media"`) plus candidate filtering and display sanitization helpers.
//!
//! ## Ownership & Boundaries
//! - **Owns**:
//!   - `candidates`: Core/extended role tables, localized copy, and candidate filtering/assembly.
//!   - `sanitize`: Whitespace-first Bidi and control-character sanitization strictly at the display
//!     boundary (leaving raw `.desktop` IDs untouched for `xdg-mime`).
//!   - `core_card`: Card `"default-apps"` (4 core desktop roles via `xdg-mime`).
//!   - `extended_card`: Card `"default-apps-media"` (5 extended MIME roles via `xdg-mime`) with
//!     `glib::WeakRef` handles to prevent strong GTK closure cycles.
//! - **Does NOT own**: Hardware RGB / Razer peripheral controls (siblings under `apps_peripherals`).
//! - **Safety**: Zero `unsafe`, zero panicking `.unwrap()`/`.expect()` in production paths, zero
//!   blocking I/O on the GTK main thread (`collect_extended_role_candidate_ids` runs on
//!   `tokio::task::spawn_blocking`), and zero `/etc` writes or mutations in `read_only_mode`.

mod candidates;
mod core_card;
mod extended_card;
mod sanitize;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub(super) use candidates::{
    CORE_DEFAULT_APP_ROLES, assemble_extended_candidate_labels, extended_mime_role_copy,
    filter_apps_for_core_role,
};
pub(in crate::domains::display_input) use core_card::build_core_default_apps_card;
pub(in crate::domains::display_input) use extended_card::build_extended_default_apps_card;
