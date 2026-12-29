//! Data structures and scope/permission enums for Flatpak enumeration and sandbox governance.
//!
//! - **Owns**: `FlatpakScope`, `FlatpakAppInfo`, `FlatpakAppsReport`, `FlatpakPermission`, and
//!   `FlatpakPermissions`.
//! - **Does NOT own**: Keyfile/CLI parsing (`parse.rs`) or async subprocess execution (`ops.rs`).
//! - **Safety & degradation boundaries**: Pure serializable value types with no I/O or host
//!   assumptions; only recognized installations have a CLI selector.

use serde::{Deserialize, Serialize};

/// Installation scope owning a Flatpak application.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FlatpakScope {
    User,
    System,
    Named(String),
    Unknown,
}

fn valid_component(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 255
        && !raw.starts_with(['.', '-'])
        && raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

impl FlatpakScope {
    /// FlatpakDir emits "system (ID)" for a non-default installation. Never
    /// silently redirect a translated, malformed or future label to the default.
    pub fn from_installation(raw: &str) -> Self {
        match raw {
            "user" => Self::User,
            "system" => Self::System,
            other => other
                .strip_prefix("system (")
                .and_then(|s| s.strip_suffix(')'))
                .filter(|id| valid_component(id) && *id != "default")
                .map_or(Self::Unknown, |id| Self::Named(id.into())),
        }
    }

    pub fn as_flag(&self) -> Option<String> {
        match self {
            Self::User => Some("--user".into()),
            Self::System => Some("--system".into()),
            Self::Named(id) if valid_component(id) && id != "default" => {
                Some(format!("--installation={id}"))
            }
            _ => None,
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
    #[serde(default)]
    pub arch: String,
    /// Flatpak list and ps expose the first twelve hex digits. Actions
    /// independently bind the complete commit from scoped info.
    #[serde(default)]
    pub active: String,
}

impl FlatpakAppInfo {
    pub fn full_ref(&self) -> String {
        format!("app/{}/{}/{}", self.app_id, self.arch, self.branch)
    }

    pub(super) fn valid_ref(&self) -> bool {
        super::super::common::validate_flatpak_app_id(&self.app_id).is_ok()
            && valid_component(&self.arch)
            && valid_component(&self.branch)
            && is_hash(&self.active, 12)
    }

    pub(super) fn check(&self) -> Result<(), FlatpakError> {
        let valid = self.valid_ref() && self.scope.as_flag().is_some();
        valid.then_some(()).ok_or(FlatpakError::Unsupported)
    }
}

pub(super) fn is_hash(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Result envelope returned when probing installed Flatpak applications.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppsReport {
    pub flatpak_installed: bool,
    pub apps: Vec<FlatpakAppInfo>,
    pub error: Option<String>,
}

impl FlatpakAppsReport {
    /// A future installation label should only make its own rows read-only.
    /// For a batch update, however, all scopes must be known before any work.
    pub fn can_update(&self) -> bool {
        self.flatpak_installed
            && self.error.is_none()
            && !self.apps.is_empty()
            && self.apps.iter().all(|app| app.check().is_ok())
    }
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
    #[serde(default)]
    pub raw_effective: String,
    #[serde(default)]
    pub home_read_only: bool,
    #[serde(default)]
    pub host_read_only: bool,
}

impl FlatpakPermissions {
    /// Broader grants remain effective until the broader switch is changed.
    pub fn inherited(&self, perm: FlatpakPermission) -> bool {
        matches!(perm, FlatpakPermission::DriGpu) && self.all_devices
            || matches!(perm, FlatpakPermission::FsHome) && self.fs_host
    }

    pub fn value(&self, permission: FlatpakPermission) -> bool {
        use FlatpakPermission::*;
        match permission {
            Network => self.network,
            Ipc => self.ipc,
            Wayland => self.wayland,
            X11 => self.x11,
            PulseAudio => self.pulseaudio,
            DriGpu => self.dri_gpu || self.all_devices,
            AllDevices => self.all_devices,
            Bluetooth => self.bluetooth,
            FsHome => self.fs_home || self.fs_host,
            FsHost => self.fs_host,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlatpakError {
    Missing,
    Unsupported,
    Unavailable,
    Cancelled,
    Denied,
    Timeout,
    Failed,
    Changed,
    Busy,
    UnsafeOverride,
    CannotUndo,
    Readback,
    RolledBack,
    Partial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlatpakAction {
    Set(FlatpakPermission, bool),
    Reset,
    Undo,
    Launch,
    Uninstall,
}

pub enum FlatpakOutcome {
    Permissions(Box<super::ops::FlatpakReview>),
    /// A detached child is only a submission. ps may observe a new matching
    /// revision, but cannot identify which installation an existing process used.
    Launch {
        new_instance: bool,
    },
    Removed(FlatpakAppsReport),
}
