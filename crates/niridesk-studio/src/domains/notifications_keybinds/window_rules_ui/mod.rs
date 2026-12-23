//! Domain 9 Sub-Tab 3 (`"window-rules"`) — Visual Niri Custom Window Rules Builder
//! (`"niri-window-rules"`) and Live Window Sampler (`"niri-live-windows"`).
//!
//! Coordinates `templates_helpers`, `composer_ui`, `rules_list`, and `save_and_live`.

mod composer_ui;
mod rules_list;
mod save_and_live;
mod templates_helpers;

#[cfg(test)]
mod tests;

pub(in crate::domains::notifications_keybinds) use composer_ui::build_window_rules_cards;
