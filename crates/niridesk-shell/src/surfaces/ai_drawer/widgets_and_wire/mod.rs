//! Header/dropdown/prompt widget builders, weak-reference keyboard & submit wiring, and bounded
//! reply-duration cache helpers for `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - Coordinates cohesive submodules:
//!   - [`header_and_sessions`]: title bar, New Chat (`Ctrl+N`), weak-ref two-step Delete
//!     confirmation timer, Close button, and ellipsized searchable session selector.
//!   - [`prompt_input`]: prompt `TextView`, Send/Stop button sync, pure prompt fallback resolver,
//!     and IME-safe `Enter`/`Shift+Enter`/`Up` recall wiring.
//!   - [`window_keys`]: `Esc` progressive cancel/close, `Ctrl+N`, and `Ctrl+L` window shortcuts.
//!   - [`reply_cache`]: bounded per-session assistant reply duration map.
//!
//! ## What This Module Does NOT Own
//! - Layer-Shell window lifecycle or public `AiDrawerSurface` methods (`super::mod`).
//! - Streaming message rendering (`super::chat_view`), settings (`super::settings_panel`), or
//!   context chips (`super::context_chips`).
//!
//! ## Reference-Cycle & Memory Safety
//! All `EventControllerKey` callbacks and deferred disarm timers downgrade GTK widget handles
//! (`downgrade()` / `upgrade()`) so `Window -> Controller -> Window`, `TextView -> Controller ->
//! TextView`, and timer closures never retain strong reference cycles.

mod header_and_sessions;
mod prompt_input;
mod reply_cache;
#[cfg(test)]
mod tests;
mod window_keys;

pub(super) use header_and_sessions::{build_header_row, build_session_dropdown};
pub(crate) use prompt_input::sync_send_or_stop_button;
pub(super) use prompt_input::{
    PromptWireCtx, build_prompt_input_widgets, wire_prompt_submission_and_keys,
};
#[cfg(test)]
pub(super) use reply_cache::MAX_REPLY_DURATIONS_CACHE;
pub(super) use reply_cache::record_reply_duration;
pub(super) use window_keys::install_window_key_controller;
