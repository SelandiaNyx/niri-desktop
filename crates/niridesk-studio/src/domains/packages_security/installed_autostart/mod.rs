//! Sub-tab 3 (`"installed"`) — Unified Applications, XDG Autostart & Installed Arch Packages
//! Browser (`"pkg-browser"`).
//!
//! - **Owns**:
//!   - `browser_card.rs`: Card shell, tab switching, debounced search, refresh, and view dispatcher.
//!   - `desktop_apps_tab.rs`: Desktop application rows with inline status badges & launch button.
//!   - `app_popover.rs`: Per-app manage popover (Autostart, GPU routing, dynamic CPU affinity).
//!   - `autostart_and_pacman.rs`: XDG autostart tab & installed Arch packages browser tab.
//!   - `helpers.rs`: CPU preset helpers, autostart status/icon helpers, and summary formatters.
//! - **Does NOT own**: Curated App Store (`app_store.rs`), Repo Search & Safe Upgrade
//!   (`repo_upgrade/`), or Host Firewall / Listening Ports (`firewall_ports/`).
//! - **Safety & degradation**: Blocks uninstalling `is_protected_core_package` system packages;
//!   rolls back optimistic GPU/CPU toggles on disk/Polkit failure; breaks per-popover widget cycles
//!   with weak refs; disables mutating controls cleanly in `runtime.read_only_mode`.

mod app_popover;
pub(in crate::domains::packages_security) use app_popover::{
    manage_button, open_controls, package_caption,
};
mod autostart_controls;
pub(in crate::domains::packages_security) use autostart_controls::AutostartState;
mod autostart_and_pacman;
mod browser_card;
mod browser_filter;
mod desktop_apps_tab;
mod helpers;

pub(in crate::domains::packages_security) use self::browser_card::build_installed_browser_card;
#[cfg(test)]
pub(in crate::domains::packages_security) use self::helpers::{
    CpuPresetKind, autostart_status_caption, build_cpu_presets_for_topology, cpu_preset_label,
    format_autostart_summary, format_browser_summary, format_compact_cpu_pin_badge,
    matching_cpu_preset,
};
