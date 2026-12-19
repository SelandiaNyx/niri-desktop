//! Fault-isolated 1-Click Desktop Mode Profiles (`Focus / Gaming / Presentation / Eco`) with
//! atomic symlink-safe pre-mode snapshot persistence and deterministic 1-click Undo restore.
//!
//! - **What this file owns**:
//!   - [`DesktopModeProfile`] curated scene presets (`Focus`, `Gaming`, `Presentation`, `Eco`) with
//!     strict single-language (`zh_CN` / `en_US`) copy via `selandia_ipc::UiLocale`.
//!   - [`DesktopModeTarget`] declarative desired runtime toggles and
//!     [`plan_desktop_mode_requests`] pure diff planner emitting ONLY real existing
//!     [`DaemonRequest`] variants (`DoNotDisturbToggle`, `IdleToggle`, `BarToggle`,
//!     `SetRailStyle`, `SetNightLight`, `PerfSet`).
//!   - [`DesktopModeSnapshot`] reversible pre-mode baseline persisted atomically via
//!     [`crate::fs_safe::atomic_write_bytes_strict`] (`0o600`, `O_NOFOLLOW`, symlink rejection) to
//!     `$XDG_STATE_HOME/selandia-niri/desktop-mode-snapshot.json`.
//!   - User-space async coordinators [`apply_desktop_mode`] and [`restore_previous_desktop_mode`]
//!     synchronizing `selandia-shell.sock` IPC, `night-light.json`, `performance.json`, and
//!     best-effort `PowerProfilesClient` D-Bus fallback when the shell daemon is offline.
//! - **Explicitly does NOT own**:
//!   - GTK/Libadwaita UI rendering (see `selandia-studio/src/domains/home_dashboard/modes_card.rs`).
//!   - Privileged `/etc` writes, `sudo`, or kernel/driver tuning (100% unprivileged user-space).
//!   - `selandia-shell` daemon handlers or IPC wire schema (`crates/selandia-ipc/src/protocol.rs`).
//! - **Fault-isolation & safety boundaries**:
//!   - Missing, oversized (`> 64 KiB`), corrupt, wrong-version, or symlinked snapshot files safely
//!     degrade to `None` (no active mode) with zero cross-blast radius.
//!   - Chained mode switches (`Focus` -> `Gaming`) preserve the *original* pre-mode baseline so
//!     1-click Undo always restores the user's true starting desktop state.
//!   - Hardware/daemon differences (`power-profiles-daemon` absent, shell offline, missing
//!     `night-light.json`) record non-fatal warnings and never fail or panic.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use selandia_ipc::{DaemonRequest, IpcClient, PerfMode, RailStyle, ShellStateSnapshot, UiLocale};
use serde::{Deserialize, Serialize};

use crate::apps_and_store::{MigratedNightLightState, MigratedPerformanceState};
use crate::db::state_root_dir;
use crate::dbus_services::PowerProfilesClient;
use crate::fs_safe::atomic_write_bytes_strict;

/// Current JSON schema version for `desktop-mode-snapshot.json`.
pub const DESKTOP_MODE_SNAPSHOT_VERSION: u8 = 1;

/// Filename under `$XDG_STATE_HOME/selandia-niri/` holding the active pre-mode Undo snapshot.
pub const DESKTOP_MODE_SNAPSHOT_FILENAME: &str = "desktop-mode-snapshot.json";

/// Hard upper bound when reading `desktop-mode-snapshot.json` (protects against corrupt huge files).
const MAX_SNAPSHOT_FILE_BYTES: u64 = 64 * 1024;

/// Default warm Night Light color temperature applied by `Focus` and `Eco` profiles.
pub const DEFAULT_MODE_WARM_KELVIN: u16 = 4200;

/// Per-request IPC timeout so an unresponsive daemon never stalls Studio UI feedback.
const IPC_CALL_TIMEOUT: Duration = Duration::from_millis(600);

/// Curated 1-click desktop scene profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopModeProfile {
    Focus,
    Gaming,
    Presentation,
    Eco,
}

impl DesktopModeProfile {
    /// Canonical display order on Studio's Home dashboard.
    pub const ALL: [Self; 4] = [Self::Focus, Self::Gaming, Self::Presentation, Self::Eco];

    /// Machine-readable slug used in JSON snapshots and logs.
    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Gaming => "gaming",
            Self::Presentation => "presentation",
            Self::Eco => "eco",
        }
    }

    /// Case-insensitive slug parser returning `None` for unrecognized values.
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "focus" | "work" | "study" => Some(Self::Focus),
            "gaming" | "game" => Some(Self::Gaming),
            "presentation" | "present" | "meeting" => Some(Self::Presentation),
            "eco" | "saver" | "battery" => Some(Self::Eco),
            _ => None,
        }
    }

    /// Standard freedesktop symbolic icon name.
    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Focus => "weather-clear-night-symbolic",
            Self::Gaming => "input-gaming-symbolic",
            Self::Presentation => "video-display-symbolic",
            Self::Eco => "power-profile-power-saver-symbolic",
        }
    }

    /// Fallback symbolic icon name if the active icon theme omits the primary glyph.
    pub const fn icon_fallback(self) -> &'static str {
        match self {
            Self::Focus => "notifications-disabled-symbolic",
            Self::Gaming => "applications-games-symbolic",
            Self::Presentation => "preferences-desktop-display-symbolic",
            Self::Eco => "battery-good-symbolic",
        }
    }

    /// Short strictly single-language mode title.
    pub const fn title(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Focus, UiLocale::ZhCn) => "专注模式",
            (Self::Gaming, UiLocale::ZhCn) => "游戏模式",
            (Self::Presentation, UiLocale::ZhCn) => "演示模式",
            (Self::Eco, UiLocale::ZhCn) => "省电模式",
            (Self::Focus, UiLocale::EnUs) => "Focus",
            (Self::Gaming, UiLocale::EnUs) => "Gaming",
            (Self::Presentation, UiLocale::EnUs) => "Presentation",
            (Self::Eco, UiLocale::EnUs) => "Eco",
        }
    }

    /// Concise strictly single-language tooltip/summary explaining every toggle this profile changes.
    pub const fn description(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Focus, UiLocale::ZhCn) => {
                "开启勿扰与护眼暖光，收起侧栏遥测并保持均衡性能。"
            }
            (Self::Gaming, UiLocale::ZhCn) => {
                "切换游戏性能档位，开启勿扰与防休眠，关闭暖光并隐藏侧栏。"
            }
            (Self::Presentation, UiLocale::ZhCn) => {
                "开启勿扰与防休眠，关闭暖光并隐藏侧栏遥测，适合投屏演示。"
            }
            (Self::Eco, UiLocale::ZhCn) => {
                "切换节能性能档位，开启护眼暖光并允许自动休眠，延长续航。"
            }
            (Self::Focus, UiLocale::EnUs) => {
                "Enables Do Not Disturb and warm Night Light, hides rail telemetry, and uses Balanced power."
            }
            (Self::Gaming, UiLocale::EnUs) => {
                "Switches to Gaming power, enables DND and idle inhibit, turns off Night Light, and hides the rail."
            }
            (Self::Presentation, UiLocale::EnUs) => {
                "Enables DND and idle inhibit, turns off Night Light, and hides rail telemetry for clean sharing."
            }
            (Self::Eco, UiLocale::EnUs) => {
                "Switches to Eco power, enables warm Night Light, and allows automatic sleep to extend battery."
            }
        }
    }

    /// Declarative target runtime state for this profile.
    ///
    /// Fields left as `None` are intentionally untouched by the profile (for example, `Eco`
    /// respects whatever DND and rail visibility the user already picked).
    pub const fn target_state(self) -> DesktopModeTarget {
        match self {
            Self::Focus => DesktopModeTarget {
                dnd_enabled: Some(true),
                night_light_enabled: Some(true),
                night_light_kelvin: Some(DEFAULT_MODE_WARM_KELVIN),
                idle_inhibit: Some(false),
                rail_visible: Some(true),
                rail_style: None,
                rail_show_telemetry: Some(false),
                perf_mode: Some(PerfMode::Balanced),
                perf_auto: Some(false),
            },
            Self::Gaming => DesktopModeTarget {
                dnd_enabled: Some(true),
                night_light_enabled: Some(false),
                night_light_kelvin: None,
                idle_inhibit: Some(true),
                rail_visible: Some(false),
                rail_style: None,
                rail_show_telemetry: None,
                perf_mode: Some(PerfMode::Gaming),
                perf_auto: Some(false),
            },
            Self::Presentation => DesktopModeTarget {
                dnd_enabled: Some(true),
                night_light_enabled: Some(false),
                night_light_kelvin: None,
                idle_inhibit: Some(true),
                rail_visible: Some(true),
                rail_style: None,
                rail_show_telemetry: Some(false),
                perf_mode: Some(PerfMode::Balanced),
                perf_auto: Some(false),
            },
            Self::Eco => DesktopModeTarget {
                dnd_enabled: None,
                night_light_enabled: Some(true),
                night_light_kelvin: Some(DEFAULT_MODE_WARM_KELVIN),
                idle_inhibit: Some(false),
                rail_visible: None,
                rail_style: None,
                rail_show_telemetry: None,
                perf_mode: Some(PerfMode::Eco),
                perf_auto: Some(false),
            },
        }
    }
}

/// Declarative desired desktop runtime settings emitted by a profile or Undo snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DesktopModeTarget {
    pub dnd_enabled: Option<bool>,
    pub night_light_enabled: Option<bool>,
    pub night_light_kelvin: Option<u16>,
    pub idle_inhibit: Option<bool>,
    pub rail_visible: Option<bool>,
    pub rail_style: Option<RailStyle>,
    pub rail_show_telemetry: Option<bool>,
    pub perf_mode: Option<PerfMode>,
    pub perf_auto: Option<bool>,
}

/// Reversible pre-mode runtime baseline saved for deterministic 1-click Undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopModeSnapshot {
    #[serde(default = "default_snapshot_version")]
    pub version: u8,
    pub active_mode: DesktopModeProfile,
    #[serde(default)]
    pub captured_at_unix_secs: u64,
    pub dnd_enabled: bool,
    pub night_light_enabled: bool,
    #[serde(default = "default_kelvin")]
    pub night_light_kelvin: u16,
    pub idle_inhibit: bool,
    pub rail_visible: bool,
    #[serde(default)]
    pub rail_style: RailStyle,
    #[serde(default = "default_true")]
    pub rail_show_telemetry: bool,
    #[serde(default)]
    pub perf_mode: PerfMode,
    #[serde(default = "default_true")]
    pub perf_auto: bool,
    #[serde(default)]
    pub power_profile: Option<String>,
}

const fn default_snapshot_version() -> u8 {
    DESKTOP_MODE_SNAPSHOT_VERSION
}

const fn default_kelvin() -> u16 {
    DEFAULT_MODE_WARM_KELVIN
}

const fn default_true() -> bool {
    true
}

impl DesktopModeSnapshot {
    /// Build a reversible snapshot from live shell state, `night-light.json`, and optional PPD profile.
    pub fn from_runtime(
        active_mode: DesktopModeProfile,
        shell: &ShellStateSnapshot,
        night_light: &MigratedNightLightState,
        power_profile: Option<String>,
    ) -> Self {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            version: DESKTOP_MODE_SNAPSHOT_VERSION,
            active_mode,
            captured_at_unix_secs: now_secs,
            dnd_enabled: shell.dnd_enabled,
            night_light_enabled: night_light.enabled,
            night_light_kelvin: night_light.kelvin.clamp(2500, 6500),
            idle_inhibit: shell.idle_inhibited,
            rail_visible: shell.rail_visible,
            rail_style: shell.rail_style,
            rail_show_telemetry: shell.rail_show_telemetry,
            perf_mode: shell.perf_mode,
            perf_auto: shell.perf_auto,
            power_profile: power_profile
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        }
    }

    /// Build or update a snapshot for a transition into `mode`.
    ///
    /// When `existing` is `Some`, preserves the *original* pre-mode baseline fields and updates
    /// only `active_mode` so chained switches (`Focus` -> `Gaming`) still undo back to the true
    /// starting desktop state.
    pub fn next_for_mode(
        existing: Option<Self>,
        active_mode: DesktopModeProfile,
        shell: &ShellStateSnapshot,
        night_light: &MigratedNightLightState,
        power_profile: Option<String>,
    ) -> Self {
        match existing {
            Some(mut prev) => {
                prev.active_mode = active_mode;
                prev
            }
            None => Self::from_runtime(active_mode, shell, night_light, power_profile),
        }
    }

    /// Convert this saved baseline back into a full restore target for 1-click Undo.
    pub fn to_restore_target(&self) -> DesktopModeTarget {
        DesktopModeTarget {
            dnd_enabled: Some(self.dnd_enabled),
            night_light_enabled: Some(self.night_light_enabled),
            night_light_kelvin: Some(self.night_light_kelvin.clamp(2500, 6500)),
            idle_inhibit: Some(self.idle_inhibit),
            rail_visible: Some(self.rail_visible),
            rail_style: Some(self.rail_style),
            rail_show_telemetry: Some(self.rail_show_telemetry),
            perf_mode: Some(self.perf_mode),
            perf_auto: Some(self.perf_auto),
        }
    }
}

/// Summary returned after applying or restoring a desktop mode profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopModeOutcome {
    /// Active profile after the operation (`None` when restored to baseline).
    pub active_mode: Option<DesktopModeProfile>,
    /// Current saved snapshot on disk (`None` after successful restore).
    pub snapshot: Option<DesktopModeSnapshot>,
    /// Number of IPC requests successfully dispatched to `selandia-shell`.
    pub applied_requests: usize,
    /// Whether `selandia-shell.sock` was reachable during this transition.
    pub daemon_online: bool,
    /// Non-fatal subsystem degradation notes (for logs and diagnostics).
    pub warnings: Vec<String>,
}

/// Default state path: `$XDG_STATE_HOME/selandia-niri/desktop-mode-snapshot.json`.
pub fn default_desktop_mode_snapshot_path() -> PathBuf {
    state_root_dir().join(DESKTOP_MODE_SNAPSHOT_FILENAME)
}

/// Load the saved snapshot from disk, degrading safely to `None` on missing, symlinked,
/// oversized, wrong-version, or corrupt files.
pub fn load_desktop_mode_snapshot_from(path: &Path) -> Option<DesktopModeSnapshot> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_SNAPSHOT_FILE_BYTES {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_SNAPSHOT_FILE_BYTES) as usize);
    file.take(MAX_SNAPSHOT_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_SNAPSHOT_FILE_BYTES {
        return None;
    }
    let snap: DesktopModeSnapshot = serde_json::from_slice(&buf).ok()?;
    if snap.version != DESKTOP_MODE_SNAPSHOT_VERSION {
        return None;
    }
    Some(snap)
}

/// Load the active pre-mode snapshot from the default XDG state directory.
pub fn load_desktop_mode_snapshot() -> Option<DesktopModeSnapshot> {
    load_desktop_mode_snapshot_from(&default_desktop_mode_snapshot_path())
}

/// Persist `snap` atomically with `0o600` permissions and symlink rejection (`O_NOFOLLOW`).
pub fn save_desktop_mode_snapshot_to(path: &Path, snap: &DesktopModeSnapshot) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(snap)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    atomic_write_bytes_strict(path, &bytes, 0o600, true)
}

/// Remove the snapshot file if it is a regular file (ignores `NotFound`, refuses symlinks).
pub fn clear_desktop_mode_snapshot_at(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing to remove symlink snapshot {}", path.display()),
        )),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Plan the minimal ordered list of real [`DaemonRequest`] messages needed to transition
/// `current` to `target`.
///
/// Why diffing is mandatory: `selandia-ipc` exposes toggle-only RPCs (`DoNotDisturbToggle`,
/// `IdleToggle`, `BarToggle`) rather than idempotent setters, so sending a toggle unconditionally
/// would *invert* a setting that already matched the target!
pub fn plan_desktop_mode_requests(
    current: &ShellStateSnapshot,
    current_night_light: Option<bool>,
    target: &DesktopModeTarget,
) -> Vec<DaemonRequest> {
    let mut reqs = Vec::with_capacity(6);

    if let Some(want_dnd) = target.dnd_enabled
        && current.dnd_enabled != want_dnd
    {
        reqs.push(DaemonRequest::DoNotDisturbToggle);
    }

    if let Some(want_idle) = target.idle_inhibit
        && current.idle_inhibited != want_idle
    {
        reqs.push(DaemonRequest::IdleToggle);
    }

    if let Some(want_visible) = target.rail_visible
        && current.rail_visible != want_visible
    {
        reqs.push(DaemonRequest::BarToggle);
    }

    let style_changed = target
        .rail_style
        .is_some_and(|want| want != current.rail_style);
    let telem_changed = target
        .rail_show_telemetry
        .is_some_and(|want| want != current.rail_show_telemetry);
    if style_changed || telem_changed {
        reqs.push(DaemonRequest::SetRailStyle {
            style: target.rail_style.unwrap_or(current.rail_style),
            show_telemetry: target.rail_show_telemetry,
        });
    }

    if let Some(want_nl) = target.night_light_enabled {
        let kelvin = if want_nl {
            target
                .night_light_kelvin
                .map(|k| u32::from(k.clamp(2500, 6500)))
        } else {
            None
        };
        if current_night_light != Some(want_nl) || (want_nl && kelvin.is_some()) {
            reqs.push(DaemonRequest::SetNightLight {
                enabled: want_nl,
                kelvin,
            });
        }
    }

    if let Some(want_perf) = target.perf_mode {
        let auto_changed = target.perf_auto.is_some_and(|want| want != current.perf_auto);
        if current.perf_mode != want_perf || auto_changed {
            reqs.push(DaemonRequest::PerfSet {
                mode: want_perf,
                auto_enabled: target.perf_auto,
            });
        }
    }

    reqs
}

fn read_json_default_bounded<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return T::default();
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_SNAPSHOT_FILE_BYTES {
        return T::default();
    }
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_json_strict<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    atomic_write_bytes_strict(path, &bytes, 0o600, true)
}

fn sync_state_files_for_target(
    state_dir: &Path,
    target: &DesktopModeTarget,
    warnings: &mut Vec<String>,
) {
    if let Some(want_nl) = target.night_light_enabled {
        let nl_path = state_dir.join("night-light.json");
        let mut nl: MigratedNightLightState = read_json_default_bounded(&nl_path);
        nl.enabled = want_nl;
        if let Some(k) = target.night_light_kelvin {
            nl.kelvin = k.clamp(2500, 6500);
        }
        if let Err(err) = save_json_strict(&nl_path, &nl) {
            warnings.push(format!("failed updating night-light.json: {err}"));
        }
    }

    if let Some(want_perf) = target.perf_mode {
        let perf_path = state_dir.join("performance.json");
        let mut perf: MigratedPerformanceState = read_json_default_bounded(&perf_path);
        perf.mode = want_perf.as_slug().to_string();
        if want_perf != PerfMode::Gaming {
            perf.work_mode = want_perf.as_slug().to_string();
        }
        if let Some(auto) = target.perf_auto {
            perf.auto_dynamic = auto;
        }
        if let Err(err) = save_json_strict(&perf_path, &perf) {
            warnings.push(format!("failed updating performance.json: {err}"));
        }
    }
}

async fn query_shell_snapshot(socket_path: &Path) -> Option<ShellStateSnapshot> {
    let resp = tokio::time::timeout(
        IPC_CALL_TIMEOUT,
        IpcClient::send_oneshot(socket_path, DaemonRequest::GetStateSnapshot),
    )
    .await
    .ok()?
    .ok()?;
    match resp {
        selandia_ipc::DaemonResponse::StateSnapshot(snap) => Some(*snap),
        _ => None,
    }
}

async fn query_ppd_profile_best_effort() -> Option<String> {
    let client = tokio::time::timeout(IPC_CALL_TIMEOUT, PowerProfilesClient::connect_system())
        .await
        .ok()?
        .ok()?;
    tokio::time::timeout(IPC_CALL_TIMEOUT, client.active_profile())
        .await
        .ok()?
        .ok()
}

async fn set_ppd_profile_best_effort(profile: &str, warnings: &mut Vec<String>) {
    match tokio::time::timeout(IPC_CALL_TIMEOUT, PowerProfilesClient::connect_system()).await {
        Ok(Ok(client)) => {
            if let Err(err) = tokio::time::timeout(
                IPC_CALL_TIMEOUT,
                client.set_active_profile(profile),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                warnings.push(format!("power profile '{profile}' skipped: {err}"));
            }
        }
        Ok(Err(err)) => warnings.push(format!("power-profiles-daemon unavailable: {err}")),
        Err(_) => warnings.push("power-profiles-daemon timed out".to_string()),
    }
}

/// Apply one curated [`DesktopModeProfile`] atomically in user-space (0 `sudo`).
///
/// - When no Undo snapshot exists yet, captures the true pre-mode baseline into
///   `desktop-mode-snapshot.json` (`0o600`, `O_NOFOLLOW`).
/// - When switching between modes (e.g. `Focus` -> `Gaming`), preserves the original baseline and
///   updates only `active_mode` so 1-click Undo always returns to the user's original desktop.
pub async fn apply_desktop_mode(
    socket_path: &Path,
    mode: DesktopModeProfile,
) -> Result<DesktopModeOutcome, String> {
    let state_dir = state_root_dir();
    let snap_path = state_dir.join(DESKTOP_MODE_SNAPSHOT_FILENAME);
    let mut warnings = Vec::new();

    let live_shell = query_shell_snapshot(socket_path).await;
    let daemon_online = live_shell.is_some();

    let (current_shell, disk_nl, existing_snap, disk_perf) = {
        let dir_c = state_dir.clone();
        let snap_p = snap_path.clone();
        let shell_opt = live_shell.clone();
        tokio::task::spawn_blocking(move || {
            let nl: MigratedNightLightState =
                read_json_default_bounded(&dir_c.join("night-light.json"));
            let perf: MigratedPerformanceState =
                read_json_default_bounded(&dir_c.join("performance.json"));
            let existing = load_desktop_mode_snapshot_from(&snap_p);
            let shell = shell_opt.unwrap_or_else(|| ShellStateSnapshot {
                perf_mode: perf.resolved_perf_mode(),
                perf_auto: perf.auto_dynamic,
                ..ShellStateSnapshot::default()
            });
            (shell, nl, existing, perf)
        })
        .await
        .map_err(|e| e.to_string())?
    };

    let next_snap = if let Some(prev) = existing_snap {
        DesktopModeSnapshot::next_for_mode(Some(prev), mode, &current_shell, &disk_nl, None)
    } else {
        let ppd_profile = query_ppd_profile_best_effort().await;
        let mut base_shell = current_shell.clone();
        if !daemon_online {
            base_shell.perf_mode = disk_perf.resolved_perf_mode();
            base_shell.perf_auto = disk_perf.auto_dynamic;
        }
        DesktopModeSnapshot::next_for_mode(None, mode, &base_shell, &disk_nl, ppd_profile)
    };

    {
        let p = snap_path.clone();
        let s = next_snap.clone();
        tokio::task::spawn_blocking(move || save_desktop_mode_snapshot_to(&p, &s))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
    }

    let target = mode.target_state();
    let mut applied_requests = 0_usize;

    if daemon_online {
        let requests = plan_desktop_mode_requests(&current_shell, Some(disk_nl.enabled), &target);
        for req in requests {
            match tokio::time::timeout(IPC_CALL_TIMEOUT, IpcClient::send_oneshot(socket_path, req))
                .await
            {
                Ok(Ok(selandia_ipc::DaemonResponse::Error { code, message })) => {
                    warnings.push(format!("shell IPC error ({code:?}): {message}"));
                }
                Ok(Ok(_)) => applied_requests += 1,
                Ok(Err(err)) => warnings.push(format!("shell IPC failed: {err}")),
                Err(_) => warnings.push("shell IPC request timed out".to_string()),
            }
        }
    } else {
        warnings.push("selandia-shell offline; applied state files and power profile".to_string());
        if let Some(perf) = target.perf_mode {
            set_ppd_profile_best_effort(perf.ppd_profile(), &mut warnings).await;
        }
    }

    {
        let dir_c = state_dir.clone();
        let sync_warn = tokio::task::spawn_blocking(move || {
            let mut w = Vec::new();
            sync_state_files_for_target(&dir_c, &target, &mut w);
            w
        })
        .await
        .map_err(|e| e.to_string())?;
        warnings.extend(sync_warn);
    }

    Ok(DesktopModeOutcome {
        active_mode: Some(mode),
        snapshot: Some(next_snap),
        applied_requests,
        daemon_online,
        warnings,
    })
}

/// Deterministically restore every toggle recorded in `desktop-mode-snapshot.json` and clear the
/// snapshot file (1-click Undo).
pub async fn restore_previous_desktop_mode(socket_path: &Path) -> Result<DesktopModeOutcome, String> {
    let state_dir = state_root_dir();
    let snap_path = state_dir.join(DESKTOP_MODE_SNAPSHOT_FILENAME);
    let mut warnings = Vec::new();

    let (snap, disk_nl) = {
        let dir_c = state_dir.clone();
        let p = snap_path.clone();
        tokio::task::spawn_blocking(move || {
            let nl: MigratedNightLightState =
                read_json_default_bounded(&dir_c.join("night-light.json"));
            (load_desktop_mode_snapshot_from(&p), nl)
        })
        .await
        .map_err(|e| e.to_string())?
    };

    let Some(saved) = snap else {
        return Ok(DesktopModeOutcome {
            active_mode: None,
            snapshot: None,
            applied_requests: 0,
            daemon_online: query_shell_snapshot(socket_path).await.is_some(),
            warnings: vec!["no active desktop mode snapshot to restore".to_string()],
        });
    };

    let target = saved.to_restore_target();
    let live_shell = query_shell_snapshot(socket_path).await;
    let daemon_online = live_shell.is_some();
    let mut applied_requests = 0_usize;

    if let Some(current_shell) = live_shell {
        let requests = plan_desktop_mode_requests(&current_shell, Some(disk_nl.enabled), &target);
        for req in requests {
            match tokio::time::timeout(IPC_CALL_TIMEOUT, IpcClient::send_oneshot(socket_path, req))
                .await
            {
                Ok(Ok(selandia_ipc::DaemonResponse::Error { code, message })) => {
                    warnings.push(format!("shell IPC error ({code:?}): {message}"));
                }
                Ok(Ok(_)) => applied_requests += 1,
                Ok(Err(err)) => warnings.push(format!("shell IPC failed: {err}")),
                Err(_) => warnings.push("shell IPC request timed out".to_string()),
            }
        }
    } else {
        warnings.push("selandia-shell offline; restored state files and power profile".to_string());
        let ppd = saved
            .power_profile
            .as_deref()
            .unwrap_or_else(|| saved.perf_mode.ppd_profile());
        set_ppd_profile_best_effort(ppd, &mut warnings).await;
    }

    let dir_c = state_dir;
    let p_clear = snap_path;
    let sync_warn = tokio::task::spawn_blocking(move || {
        let mut w = Vec::new();
        sync_state_files_for_target(&dir_c, &target, &mut w);
        if let Err(err) = clear_desktop_mode_snapshot_at(&p_clear) {
            w.push(format!("failed clearing desktop-mode-snapshot.json: {err}"));
        }
        w
    })
    .await
    .map_err(|e| e.to_string())?;
    warnings.extend(sync_warn);

    Ok(DesktopModeOutcome {
        active_mode: None,
        snapshot: None,
        applied_requests,
        daemon_online,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::private_runtime_or_temp_dir;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn sample_shell() -> ShellStateSnapshot {
        ShellStateSnapshot {
            dnd_enabled: false,
            idle_inhibited: false,
            rail_visible: true,
            rail_style: RailStyle::FloatingIslands,
            rail_show_telemetry: true,
            perf_mode: PerfMode::Balanced,
            perf_auto: true,
            ..ShellStateSnapshot::default()
        }
    }

    #[test]
    fn profile_slugs_round_trip_and_expose_valid_metadata() {
        for mode in DesktopModeProfile::ALL {
            assert_eq!(DesktopModeProfile::from_slug(mode.as_slug()), Some(mode));
            assert!(!mode.icon_name().is_empty());
            assert!(!mode.icon_fallback().is_empty());
            for loc in UiLocale::ALL {
                assert!(!mode.title(loc).trim().is_empty());
                assert!(!mode.description(loc).trim().is_empty());
            }
        }
        assert_eq!(DesktopModeProfile::from_slug("focus"), Some(DesktopModeProfile::Focus));
        assert_eq!(DesktopModeProfile::from_slug("BATTERY"), Some(DesktopModeProfile::Eco));
        assert_eq!(DesktopModeProfile::from_slug("unknown-mode"), None);
    }

    #[test]
    fn snapshot_round_trip_enforces_0600_and_restore_target() {
        let dir = private_runtime_or_temp_dir("desktop-modes-rt").unwrap();
        let path = dir.join(DESKTOP_MODE_SNAPSHOT_FILENAME);
        let _ = fs::remove_file(&path);

        let shell = sample_shell();
        let nl = MigratedNightLightState {
            enabled: false,
            kelvin: 3800,
            schedule: false,
            start_hour: 21,
            end_hour: 7,
        };
        let snap = DesktopModeSnapshot::from_runtime(
            DesktopModeProfile::Gaming,
            &shell,
            &nl,
            Some("balanced".into()),
        );
        save_desktop_mode_snapshot_to(&path, &snap).unwrap();

        let meta = fs::symlink_metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        let loaded = load_desktop_mode_snapshot_from(&path).expect("snapshot should reload");
        assert_eq!(loaded, snap);

        let restore = loaded.to_restore_target();
        assert_eq!(restore.dnd_enabled, Some(false));
        assert_eq!(restore.night_light_enabled, Some(false));
        assert_eq!(restore.night_light_kelvin, Some(3800));
        assert_eq!(restore.idle_inhibit, Some(false));
        assert_eq!(restore.rail_visible, Some(true));
        assert_eq!(restore.rail_style, Some(RailStyle::FloatingIslands));
        assert_eq!(restore.rail_show_telemetry, Some(true));
        assert_eq!(restore.perf_mode, Some(PerfMode::Balanced));
        assert_eq!(restore.perf_auto, Some(true));

        clear_desktop_mode_snapshot_at(&path).unwrap();
        assert!(load_desktop_mode_snapshot_from(&path).is_none());
        // Clearing an already-absent snapshot is an idempotent no-op.
        clear_desktop_mode_snapshot_at(&path).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_rejects_symlinks_corrupt_json_wrong_version_and_oversized_files() {
        let dir = private_runtime_or_temp_dir("desktop-modes-sec").unwrap();
        let real = dir.join("real.json");
        let link = dir.join("link.json");
        let corrupt = dir.join("corrupt.json");
        let old_ver = dir.join("old-ver.json");
        let huge = dir.join("huge.json");
        let _ = fs::remove_file(&link);

        let snap = DesktopModeSnapshot::from_runtime(
            DesktopModeProfile::Focus,
            &sample_shell(),
            &MigratedNightLightState::default(),
            None,
        );
        save_desktop_mode_snapshot_to(&real, &snap).unwrap();
        symlink(&real, &link).unwrap();

        // Both read, write, and clear must refuse symlink targets.
        assert!(load_desktop_mode_snapshot_from(&link).is_none());
        assert_eq!(
            save_desktop_mode_snapshot_to(&link, &snap).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            clear_desktop_mode_snapshot_at(&link).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );

        // Corrupt JSON gracefully degrades to None.
        fs::write(&corrupt, b"{not valid json").unwrap();
        assert!(load_desktop_mode_snapshot_from(&corrupt).is_none());

        // Unsupported schema version degrades to None.
        let mut wrong = snap;
        wrong.version = 99;
        fs::write(&old_ver, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(load_desktop_mode_snapshot_from(&old_ver).is_none());

        // Oversized file (> 64 KiB) degrades to None.
        fs::write(&huge, vec![b' '; (MAX_SNAPSHOT_FILE_BYTES + 128) as usize]).unwrap();
        assert!(load_desktop_mode_snapshot_from(&huge).is_none());

        // Missing file degrades to None.
        assert!(load_desktop_mode_snapshot_from(&dir.join("missing.json")).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn planner_diffs_toggle_rpcs_precisely_for_gaming_and_restore() {
        let current = sample_shell();
        let reqs = plan_desktop_mode_requests(
            &current,
            Some(true),
            &DesktopModeProfile::Gaming.target_state(),
        );
        assert_eq!(
            reqs,
            vec![
                DaemonRequest::DoNotDisturbToggle,
                DaemonRequest::IdleToggle,
                DaemonRequest::BarToggle,
                DaemonRequest::SetNightLight {
                    enabled: false,
                    kelvin: None,
                },
                DaemonRequest::PerfSet {
                    mode: PerfMode::Gaming,
                    auto_enabled: Some(false),
                },
            ]
        );

        // Running the same planner when the shell already matches Gaming produces 0 requests!
        let gaming_now = ShellStateSnapshot {
            dnd_enabled: true,
            idle_inhibited: true,
            rail_visible: false,
            perf_mode: PerfMode::Gaming,
            perf_auto: false,
            ..current.clone()
        };
        assert!(
            plan_desktop_mode_requests(
                &gaming_now,
                Some(false),
                &DesktopModeProfile::Gaming.target_state(),
            )
            .is_empty()
        );

        // Restoring from snapshot emits the exact inverse transitions back to baseline.
        let snap = DesktopModeSnapshot::from_runtime(
            DesktopModeProfile::Gaming,
            &current,
            &MigratedNightLightState {
                enabled: true,
                kelvin: 4100,
                ..MigratedNightLightState::default()
            },
            None,
        );
        let restore_reqs =
            plan_desktop_mode_requests(&gaming_now, Some(false), &snap.to_restore_target());
        assert_eq!(
            restore_reqs,
            vec![
                DaemonRequest::DoNotDisturbToggle,
                DaemonRequest::IdleToggle,
                DaemonRequest::BarToggle,
                DaemonRequest::SetNightLight {
                    enabled: true,
                    kelvin: Some(4100),
                },
                DaemonRequest::PerfSet {
                    mode: PerfMode::Balanced,
                    auto_enabled: Some(true),
                },
            ]
        );
    }

    #[test]
    fn planner_for_focus_presentation_and_eco_respects_optional_fields() {
        let base = ShellStateSnapshot {
            dnd_enabled: true,
            idle_inhibited: false,
            rail_visible: true,
            rail_style: RailStyle::FloatingIslands,
            rail_show_telemetry: true,
            perf_mode: PerfMode::Balanced,
            perf_auto: false,
            ..ShellStateSnapshot::default()
        };

        // Focus: DND already on, perf already Balanced/manual -> only hides telemetry & turns on Night Light.
        let focus_reqs = plan_desktop_mode_requests(
            &base,
            Some(false),
            &DesktopModeProfile::Focus.target_state(),
        );
        assert_eq!(
            focus_reqs,
            vec![
                DaemonRequest::SetRailStyle {
                    style: RailStyle::FloatingIslands,
                    show_telemetry: Some(false),
                },
                DaemonRequest::SetNightLight {
                    enabled: true,
                    kelvin: Some(u32::from(DEFAULT_MODE_WARM_KELVIN)),
                },
            ]
        );

        // Eco: leaves DND and Rail untouched, switches perf to Eco and turns on warm Night Light.
        let eco_reqs = plan_desktop_mode_requests(
            &base,
            Some(false),
            &DesktopModeProfile::Eco.target_state(),
        );
        assert_eq!(
            eco_reqs,
            vec![
                DaemonRequest::SetNightLight {
                    enabled: true,
                    kelvin: Some(u32::from(DEFAULT_MODE_WARM_KELVIN)),
                },
                DaemonRequest::PerfSet {
                    mode: PerfMode::Eco,
                    auto_enabled: Some(false),
                },
            ]
        );

        // Presentation: turns on IdleInhibit, hides telemetry, turns off Night Light.
        let pres_reqs = plan_desktop_mode_requests(
            &base,
            Some(true),
            &DesktopModeProfile::Presentation.target_state(),
        );
        assert_eq!(
            pres_reqs,
            vec![
                DaemonRequest::IdleToggle,
                DaemonRequest::SetRailStyle {
                    style: RailStyle::FloatingIslands,
                    show_telemetry: Some(false),
                },
                DaemonRequest::SetNightLight {
                    enabled: false,
                    kelvin: None,
                },
            ]
        );
    }

    #[test]
    fn chained_mode_switch_preserves_original_baseline_snapshot() {
        let baseline_shell = ShellStateSnapshot {
            dnd_enabled: false,
            idle_inhibited: false,
            rail_visible: true,
            rail_show_telemetry: true,
            perf_mode: PerfMode::Balanced,
            perf_auto: true,
            ..ShellStateSnapshot::default()
        };
        let baseline_nl = MigratedNightLightState {
            enabled: false,
            kelvin: 4500,
            ..MigratedNightLightState::default()
        };

        let after_focus = DesktopModeSnapshot::next_for_mode(
            None,
            DesktopModeProfile::Focus,
            &baseline_shell,
            &baseline_nl,
            Some("balanced".into()),
        );
        assert_eq!(after_focus.active_mode, DesktopModeProfile::Focus);
        assert!(!after_focus.dnd_enabled);
        assert!(!after_focus.night_light_enabled);

        // Now user switches directly from Focus -> Gaming while Focus state is active.
        let focus_shell = ShellStateSnapshot {
            dnd_enabled: true,
            rail_show_telemetry: false,
            ..baseline_shell
        };
        let focus_nl = MigratedNightLightState {
            enabled: true,
            kelvin: 4200,
            ..baseline_nl
        };
        let after_gaming = DesktopModeSnapshot::next_for_mode(
            Some(after_focus),
            DesktopModeProfile::Gaming,
            &focus_shell,
            &focus_nl,
            Some("performance".into()),
        );
        assert_eq!(after_gaming.active_mode, DesktopModeProfile::Gaming);
        // Must preserve original pre-Focus baseline (not Focus's mutated toggles).
        assert!(!after_gaming.dnd_enabled);
        assert!(!after_gaming.night_light_enabled);
        assert_eq!(after_gaming.night_light_kelvin, 4500);
        assert!(after_gaming.rail_show_telemetry);
        assert_eq!(after_gaming.power_profile.as_deref(), Some("balanced"));
    }

    #[test]
    fn snapshot_deserialize_defaults_missing_optional_fields() {
        let minimal = r#"{
            "active_mode": "focus",
            "dnd_enabled": true,
            "night_light_enabled": false,
            "idle_inhibit": false,
            "rail_visible": true
        }"#;
        let parsed: DesktopModeSnapshot = serde_json::from_str(minimal).unwrap();
        assert_eq!(parsed.version, DESKTOP_MODE_SNAPSHOT_VERSION);
        assert_eq!(parsed.active_mode, DesktopModeProfile::Focus);
        assert_eq!(parsed.night_light_kelvin, DEFAULT_MODE_WARM_KELVIN);
        assert_eq!(parsed.rail_style, RailStyle::FloatingIslands);
        assert!(parsed.rail_show_telemetry);
        assert_eq!(parsed.perf_mode, PerfMode::Balanced);
        assert!(parsed.perf_auto);
        assert!(parsed.power_profile.is_none());
    }

    #[test]
    fn sync_state_files_updates_night_light_and_performance_atomically() {
        let dir = private_runtime_or_temp_dir("desktop-modes-sync").unwrap();
        let mut warnings = Vec::new();
        sync_state_files_for_target(
            &dir,
            &DesktopModeProfile::Eco.target_state(),
            &mut warnings,
        );
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        let nl: MigratedNightLightState =
            read_json_default_bounded(&dir.join("night-light.json"));
        let perf: MigratedPerformanceState =
            read_json_default_bounded(&dir.join("performance.json"));
        assert!(nl.enabled);
        assert_eq!(nl.kelvin, DEFAULT_MODE_WARM_KELVIN);
        assert_eq!(perf.mode, "eco");
        assert_eq!(perf.work_mode, "eco");
        assert!(!perf.auto_dynamic);

        // Gaming must preserve previous `work_mode` ("eco").
        sync_state_files_for_target(
            &dir,
            &DesktopModeProfile::Gaming.target_state(),
            &mut warnings,
        );
        let perf2: MigratedPerformanceState =
            read_json_default_bounded(&dir.join("performance.json"));
        assert_eq!(perf2.mode, "gaming");
        assert_eq!(perf2.work_mode, "eco");

        let _ = fs::remove_dir_all(&dir);
    }
}
