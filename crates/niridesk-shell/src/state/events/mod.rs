//! Sensitive credential wrapper, shell surface mode enums, `UiEvent`, and `BackendCommand`.
//!
//! - **What this module owns**: Thin facade re-exporting `SecretBytes` (volatile-zeroized across
//!   full allocation capacity on drop, redacted `Debug`), `QuickDeckSection`, `OmniMode`,
//!   `PowerActionKind`, the GTK4 main-loop `UiEvent` enum, and the background Tokio
//!   `BackendCommand` enum.
//! - **Explicitly does NOT own**: Calendar math (`time_calendar.rs`), wallpaper/theme resolution
//!   (`theme_catalog.rs`), or mutable runtime state (`model.rs`).
//! - **Safety invariants**: Delegates credential scrubbing to `types::zeroize_vec_capacity`
//!   (`ptr::write_volatile` + `SeqCst` compiler fence) across `0..buf.capacity()` so sensitive
//!   passphrases never linger in active or spare heap bytes or debug logs.

mod backend_command;
mod performance;
mod types;
mod ui_event;
#[cfg(test)]
mod tests;

pub use backend_command::{BackendCommand, WallpaperChoice};
pub use performance::{PerformanceOp, PerformanceRequest};
pub use types::{OmniMode, PowerActionKind, QuickDeckSection, SecretBytes};
pub use ui_event::{UiEvent, WorkspaceEdit};
