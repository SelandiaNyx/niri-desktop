//! Domain 3 Sub-Tab 4 (`"input"`) — Promoted Fcitx5 Input Method Studio (`"input-fcitx5"`).
//!
//! Coordinates `handles`, `helpers`, `ui_build`, `snapshot_sync`, `tier1_actions`,
//! and `tier2_actions`.

mod handles;
mod helpers;
mod review;
mod snapshot_sync;
mod tier1_actions;
mod tier2_actions;
mod ui_build;

#[cfg(test)]
mod tests;

pub(in crate::domains::display_input) use ui_build::build_fcitx5_studio_card;
