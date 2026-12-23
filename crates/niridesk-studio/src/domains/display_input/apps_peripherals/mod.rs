//! Domain 3 Submodule — Core & Extended XDG Default Applications + Hardware RGB / Razer
//! Peripherals (Sub-Tab 5 `"apps-rgb"`).
//!
//! Coordinates `default_apps`, `rgb_helpers`, `rgb_card`, and `rgb_razer_section`.
//! Zero `/etc` writes and zero HID writes on page load or in `read_only_mode`.

mod default_apps;
mod rgb_card;
mod rgb_helpers;
mod rgb_razer_section;

#[cfg(test)]
mod tests;

pub(in crate::domains::display_input) use default_apps::{
    build_core_default_apps_card, build_extended_default_apps_card,
};
pub(in crate::domains::display_input) use rgb_card::build_hardware_rgb_card;
