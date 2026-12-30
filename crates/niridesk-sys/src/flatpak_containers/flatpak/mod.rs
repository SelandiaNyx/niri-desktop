//! Flatpak app inventories and deployment-bound actions for Studio.
//! Flatpak's shared per-user override is managed separately from operations
//! on one installation. No other package or container runtime is touched.

mod keyfile;
mod ops;
mod parse;
pub mod portal;
mod store;
mod transport;
mod types;

#[cfg(test)]
mod tests;

pub use ops::{
    FlatpakReview, apply_flatpak_action, probe_flatpak_apps, probe_flatpak_permissions,
    update_all_flatpaks,
};
pub use parse::{
    build_flatpak_launch_spec, build_flatpak_override_args, parse_flatpak_list_output,
    parse_flatpak_permissions,
};
pub use types::{
    FlatpakAction, FlatpakAppInfo, FlatpakAppsReport, FlatpakError, FlatpakOutcome,
    FlatpakPermission, FlatpakPermissions, FlatpakScope,
};
