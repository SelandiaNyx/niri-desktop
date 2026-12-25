//! Keyboard/pointer interaction, auth/challenge state transitions, power confirmation, and visual
//! auth-state derivation for `wayland_greeter`.
//!
//! - **Owns**: Thin module facade re-exporting visual state helpers for `wayland_greeter::state`
//!   while organizing `impl GreeterState` interaction handlers by domain.
//! - **Submodules**:
//!   - `auth_flow`: User/session cycling, power confirmation, PAM challenge submission, and worker events.
//!   - `keyboard`: XKB key dispatch, greeter hotkeys, compose reset, and active-field editing.
//!   - `pointer_hotplug`: Pointer hover/cursor-shape sync, click routing, and Wayland global removal.
//!   - `visual_state`: Pure derivation of `GreeterAuthVisualState` and `PamBanner`.
//!   - `tests`: Focused unit tests for auth flow, keyboard filtering, hotplug cleanup, and visuals.
//! - **Does NOT own**: Wayland protocol dispatch (`dispatch`), event polling (`event_loop`),
//!   SHM slot management (`shm_surface`), or surface rendering (`renderer`).
//! - **Safety & isolation**: Zero-GTK; preserves `ZeroizeVecOnDrop` and `volatile_zeroize` wiping
//!   for all credential buffers and avoids touching unrelated renderer Bidi sanitization.

mod auth_flow;
mod keyboard;
mod pointer_hotplug;
mod visual_state;
#[cfg(test)]
mod tests;

pub(super) use self::visual_state::{compute_auth_visual_state, compute_pam_banner};
