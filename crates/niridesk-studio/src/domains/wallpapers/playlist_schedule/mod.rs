//! Domain 2 Submodule (Sub-tab 3 `"playlist"`) — Curated Playlist Queue, Reordering,
//! Confirmation-Protected Clearing, Interval / Play-to-End EOF Switching & Shuffle Order
//! (`wallpapers-playlist`).
//!
//! - **What this module owns**:
//!   - `card`: Card layout, rotation mode segmented bar, shuffle/anti-repeat switches, audio quick
//!     strip, async `Next Now`, and 2-step `confirm_destructive` Clear Playlist action.
//!   - `queue_list`: Curated queue row builder (`Move Up`/`Move Down`/`Apply Now`/`Remove` + Undo)
//!     with cycle-free `Weak` self-reference slot.
//!   - `helpers`: Candidate filtering, badge synchronization, and localized copy formatters.
//! - **Explicitly does NOT own**: Thumbnail grid (`gallery/`), fit/scene sliders (`scene_controls/`),
//!   or per-output monitor assignment (`output_policies/`).

mod card;
mod card_actions;
mod helpers;
mod queue_list;

#[cfg(test)]
mod tests;

use niridesk_sys::PlaylistInterval;

pub(super) use card::build_playlist_schedule_card;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RotationOption {
    Off,
    OnFinish,
    Interval(PlaylistInterval),
}
