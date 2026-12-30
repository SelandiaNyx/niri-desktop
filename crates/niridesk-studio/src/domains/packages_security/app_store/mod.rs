//! Sub-tab 1 (`"store"`) — Flagship Everyday GUI App Store (`"pkg-app-store"`).
//!
//! # Responsibilities
//! - `filters`: category filtering, search ranking, and single-language badge/summary formatters.
//! - `card_build`: outer section card, category pill bar, search entry, refresh button, and grid.
//! - `tile_build`: individual curated app tile with Polkit install/uninstall and AUR terminal launch.
//! - `manage`: resolve one installed package only on demand and reuse the application editor.
//!
//! # Non-Responsibilities
//! - Does NOT own live Arch repo / AUR search (`repo_upgrade/`), full installed browser
//!   (`installed_autostart/`), or host firewall rules (`firewall_ports/`).
//!
//! # Safety & Invariants
//! - Never runs `pacman -Sy` partial upgrades; disables uninstall for `is_protected_core_package`.
//! - Stores `glib::WeakRef<gtk4::Button>` in category pills and async/confirmation callbacks so
//!   filtered tiles and destroyed tabs never leak via strong self-cycles.

mod card_build;
mod filters;
mod manage;
mod tile_build;

#[cfg(test)]
mod tests;

pub(super) use card_build::build_app_store_card;
#[cfg(test)]
pub(super) use filters::{
    filter_curated_apps, format_store_filter_summary, format_store_installed_badge,
};
