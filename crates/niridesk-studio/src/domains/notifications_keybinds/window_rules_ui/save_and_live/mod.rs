//! Async custom window rules loader, Add/Save validator & persister, and companion Card 2
//! (`"niri-live-windows"`) live Niri window picker for `notifications_keybinds::window_rules_ui`.
//!
//! Decomposed into cohesive submodules:
//! - `sanitize`: Pure Bidi/control display sanitizer, error formatter, rule upsert helper, and
//!   live window filter/sorter (GTK-free for direct unit testing).
//! - `save_form`: Weak GTK save-form handle bundle and validated candidate rule builder.
//! - `save_handler`: Initial async loader, `Enter`-key submission, and atomic `niri validate`
//!   + hot-reload persistence via `glib::WeakRef` handles.
//! - `live_windows`: Companion live window picker card with `read_only_mode` gating, Bidi-safe
//!   display labels, raw regex anchor generation, and cycle-free weak references.
//! - `tests`: Pure unit tests for sanitization, sorting/filtering, error formatting, and upsert.
//!
//! - **Lifecycle invariant**: Long-lived GTK signal handlers and `spawn_scoped` callbacks capture
//!   only `glib::WeakRef` widget handles (and `rebuild_slot_weak`) so destroying either card
//!   releases widgets cleanly with zero reference cycles.

mod live_windows;
mod sanitize;
mod save_form;
mod save_handler;

#[cfg(test)]
mod tests;

pub(super) use live_windows::build_live_windows_card;
pub(super) use save_handler::wire_rules_load_and_save;
