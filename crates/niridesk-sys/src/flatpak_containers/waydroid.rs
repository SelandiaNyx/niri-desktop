//! Waydroid discovery is read-only. Use the ordinary XDG launcher catalog and
//! the already-running container manager. Never enumerate Android packages
//! through the CLI, which can thaw a frozen guest even on a read request.
//! A confirmed launch rechecks the package, desktop entry, manager and session.

mod desktop;
mod legacy;
mod session;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub use desktop::{WaydroidLaunch, WaydroidLaunchError, launch_waydroid_app, probe_waydroid_apps};
pub use legacy::{
    build_waydroid_launch_spec, parse_waydroid_app_list_output, parse_waydroid_status_output,
};
pub use session::probe_waydroid_session_status;

/// Only observations from a live, already-owned system bus endpoint can
/// be reviewed. Deserializing a report or parsing CLI output never grants it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WaydroidMode {
    Missing,
    ServiceStopped,
    #[default]
    Unavailable,
    OtherSession,
    Idle,
    Frozen,
    Running,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidSessionStatus {
    pub waydroid_installed: bool,
    pub session_running: bool,
    pub container_running: bool,
    pub session_state: String,
    pub container_state: String,
    pub ip_address: Option<String>,
    pub wayland_display: Option<String>,
    pub vendor_type: Option<String>,
    #[serde(skip)]
    mode: WaydroidMode,
    #[serde(skip)]
    observation: Option<session::Observation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidAppInfo {
    pub name: String,
    pub package_name: String,
    pub categories: Vec<String>,
    pub icon_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaydroidAppsReport {
    pub waydroid_installed: bool,
    pub session_status: WaydroidSessionStatus,
    pub apps: Vec<WaydroidAppInfo>,
    pub error: Option<String>,
}

impl WaydroidSessionStatus {
    pub fn mode(&self) -> WaydroidMode {
        self.mode
    }
}

/// Standard export location used by Waydroid's user manager. Custom icon
/// paths are never opened to resolve an app's identity or enable a launch.
pub fn default_waydroid_icons_dir() -> Option<PathBuf> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")
        .ok()
        .map(|root| root.join("waydroid/data/icons"))
}

#[cfg(test)]
mod tests;
