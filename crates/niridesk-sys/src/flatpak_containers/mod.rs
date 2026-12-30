//! Built-in Flatseal-style Flatpak visual sandbox governance, live Docker / Podman container
//! runtime control, and Waydroid Android application discovery & launcher backend for
//! `niridesk-sys`.
//!
//! - **Owns**: Thin module facade exposing `common`, `flatpak`, `containers`, and `waydroid`
//!   submodules. Lifecycle and logs require a freshly verified local inventory.
//! - **Does NOT own**: systemd unit Polkit control (`autostart.rs` / `storage_and_packages.rs`),
//!   Arch pacman/AUR packages (`app_store_and_netsec.rs`), or Waydroid LXC cpuset pinning
//!   (`gaming_and_affinity/`).
//! - **Safety & degradation boundaries**: Strict identifier validation rejects leading `-` and
//!   injection chars before spawning subprocesses. Waydroid discovery uses the shared desktop
//!   catalog and a non-activating session query. Launch requires a reviewed, fresh selection.

mod common;
mod containers;
mod flatpak;
mod waydroid;

#[cfg(test)]
mod tests;

pub use common::{
    DetachedLaunchSpec, sanitize_terminal_text, validate_android_package_name,
    validate_container_id_or_name, validate_flatpak_app_id,
};
pub use containers::scheduling as container_cpu;
pub use containers::{
    ContainerAction, ContainerInventory, ContainerIssue, ContainerRuntime, ContainerState,
    ContainerTarget, LiveContainerInfo, LiveContainersReport, LocalRuntime, control_container,
    parse_docker_ps_json_lines, parse_podman_ps_json, probe_container_inventory,
    probe_live_containers, read_container_logs, sanitize_container_logs,
};
pub use flatpak::portal;
pub use flatpak::{
    FlatpakAction, FlatpakAppInfo, FlatpakAppsReport, FlatpakError, FlatpakOutcome,
    FlatpakPermission, FlatpakPermissions, FlatpakReview, FlatpakScope, apply_flatpak_action,
    build_flatpak_launch_spec, build_flatpak_override_args, parse_flatpak_list_output,
    parse_flatpak_permissions, probe_flatpak_apps, probe_flatpak_permissions, update_all_flatpaks,
};
pub use waydroid::{
    WaydroidAppInfo, WaydroidAppsReport, WaydroidLaunch, WaydroidLaunchError, WaydroidMode,
    WaydroidSessionStatus, build_waydroid_launch_spec, default_waydroid_icons_dir,
    launch_waydroid_app, parse_waydroid_app_list_output, parse_waydroid_status_output,
    probe_waydroid_apps, probe_waydroid_session_status,
};
