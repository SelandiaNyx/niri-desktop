//! Sub-tab 5 (`"containers"`) — Containers, Virtualization Engines (`"pkg-containers"`), and
//! Live Docker/Podman Runtime + Waydroid Android Apps Launcher (`"pkg-live-containers"`).
//!
//! Decomposed into five cohesive leaf modules:
//! - `helpers`: shared constants, slot aliases, badge formatters, and Waydroid search filter.
//! - `virt_overview_card`: `build_containers_card` & Polkit unit controls for Docker/Podman/Waydroid/KVM.
//! - `waydroid_section`: searchable Waydroid Android apps launcher flow section.
//! - `live_containers_card`: `build_live_containers_card` (runtime chips, live container rows, refresh).
//! - `actions_and_logs`: `wire_container_action_button` & bounded 80-line `build_container_logs_popover`.
//!
//! - **Explicitly does NOT touch**: App store, Arch repos, autostart, Flatpak sandbox, or firewall.

mod actions_and_logs;
mod helpers;
mod live_containers_card;
mod virt_overview_card;
mod waydroid_section;

pub(in crate::domains) use waydroid_section::wire_waydroid_launch;

#[cfg(test)]
pub(in crate::domains::packages_security) use helpers::{
    filter_waydroid_apps, format_container_state_label, format_live_containers_badge,
    format_waydroid_count_badge, short_container_id,
};
pub(in crate::domains::packages_security) use live_containers_card::build_live_containers_card;
pub(in crate::domains::packages_security) use virt_overview_card::build_containers_card;
