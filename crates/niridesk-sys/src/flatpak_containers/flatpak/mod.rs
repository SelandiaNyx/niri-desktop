//! Flatpak application enumeration, Flatseal-style `[Context]` sandbox permission parsing,
//! per-user override mutations, detached `app.slice` launch, update-all, and scoped removal.
//!
//! - **Owns**: Thin module facade exposing `types`, `parse`, and `ops` submodules while
//!   preserving 100% public API compatibility for `niridesk_sys::flatpak_containers`.
//! - **Does NOT own**: Docker/Podman containers (`containers.rs`), Waydroid (`waydroid.rs`), or
//!   shared validators/subprocess helpers (`common.rs`).
//! - **Safety & degradation boundaries**: All IDs pass `validate_flatpak_app_id`; missing `flatpak`
//!   binary degrades cleanly to `flatpak_installed: false` on probe or typed error on mutation.

mod ops;
mod parse;
mod types;

#[cfg(test)]
mod tests;

pub use ops::{
    launch_flatpak_app, probe_flatpak_apps, probe_flatpak_permissions, reset_flatpak_overrides,
    set_flatpak_permission, uninstall_flatpak_app, update_all_flatpaks,
};
pub use parse::{
    build_flatpak_launch_spec, build_flatpak_override_args, parse_flatpak_list_output,
    parse_flatpak_permissions,
};
pub use types::{
    FlatpakAppInfo, FlatpakAppsReport, FlatpakPermission, FlatpakPermissions, FlatpakScope,
};
