//! Domain 8 Submodule — Built-in Flatseal-Style Flatpak Apps & Visual Sandbox Permissions
//! (`"pkg-flatpak-sandbox"` inside the `"installed"` sub-tab).
//!
//! Decomposed into cohesive leaf modules:
//! - `helpers`: shared `FlatpakSandboxState`, count/scope formatters, search filter, and
//!   permission metadata/accessors.
//! - `inspector/`: selected-app summary header, launch/reset/uninstall actions (`header_actions`),
//!   raw override expander, and 10 Flatseal-style sandbox permission toggles (`permissions_grid`).
//! - `app_list`: async permission loader, searchable Flatpak application list, and full report
//!   renderer (`render_all`).
//! - `card_build`: card shell assembly, initial non-blocking probe, `Refresh`, and `Update All`.
//!
//! - **Explicitly does NOT touch**: Arch pacman/AUR store, XDG autostart, or containers.

mod app_list;
mod card_build;
mod helpers;
mod inspector;

pub(in crate::domains::packages_security) use card_build::build_flatpak_sandbox_card;
#[cfg(test)]
pub(in crate::domains::packages_security) use helpers::{
    filter_flatpak_apps, flatpak_permission_meta, format_flatpak_count_badge,
    format_flatpak_scope_label,
};
