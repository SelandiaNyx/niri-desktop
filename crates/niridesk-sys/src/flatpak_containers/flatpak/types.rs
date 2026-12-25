//! Data structures and scope/permission enums for Flatpak enumeration and sandbox governance.
//!
//! - **Owns**: `FlatpakScope`, `FlatpakAppInfo`, `FlatpakAppsReport`, `FlatpakPermission`, and
//!   `FlatpakPermissions`.
//! - **Does NOT own**: Keyfile/CLI parsing (`parse.rs`) or async subprocess execution (`ops.rs`).
//! - **Safety & degradation boundaries**: Pure serializable value types with no I/O or host
//!   assumptions; `FlatpakScope::from_installation` defaults unknown scopes to `System`.

use serde::{Deserialize, Serialize};

/// Installation scope owning a Flatpak application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FlatpakScope {
    User,
    System,
}

impl FlatpakScope {
    /// Return the corresponding Flatpak CLI scope flag (`--user` or `--system`).
    pub fn as_flag(self) -> &'static str {
        match self {
            Self::User => "--user",
            Self::System => "--system",
        }
    }

    /// Map the `installation` column from `flatpak list` to a typed scope.
    pub fn from_installation(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "user" || lower.starts_with("user ") || lower.starts_with("per-user") {
            Self::User
        } else {
            Self::System
        }
    }
}

/// Summary metadata for a single installed Flatpak application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppInfo {
    pub app_id: String,
    pub name: String,
    pub version: String,
    pub branch: String,
    pub origin: String,
    pub scope: FlatpakScope,
    pub size: String,
}

/// Result envelope returned when probing installed Flatpak applications.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppsReport {
    pub flatpak_installed: bool,
    pub apps: Vec<FlatpakAppInfo>,
    pub error: Option<String>,
}

/// Structured Flatseal-style sandbox permissions toggleable per user via `flatpak override`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlatpakPermission {
    Network,
    Ipc,
    Wayland,
    X11,
    PulseAudio,
    DriGpu,
    AllDevices,
    Bluetooth,
    FsHome,
    FsHost,
}

impl FlatpakPermission {
    /// Canonical iteration order for all supported permission toggles.
    pub const ALL: [Self; 10] = [
        Self::Network,
        Self::Ipc,
        Self::Wayland,
        Self::X11,
        Self::PulseAudio,
        Self::DriGpu,
        Self::AllDevices,
        Self::Bluetooth,
        Self::FsHome,
        Self::FsHost,
    ];
}

/// Effective sandbox permissions and raw per-user override text for one Flatpak app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakPermissions {
    pub app_id: String,
    pub network: bool,
    pub ipc: bool,
    pub wayland: bool,
    pub x11: bool,
    pub pulseaudio: bool,
    pub dri_gpu: bool,
    pub all_devices: bool,
    pub bluetooth: bool,
    pub fs_home: bool,
    pub fs_host: bool,
    pub has_user_overrides: bool,
    pub raw_overrides: String,
}
