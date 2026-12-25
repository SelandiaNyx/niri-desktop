//! Core runtime state types shared across all 10 Studio domains.
//!
//! - **Owns**: [`StudioInitialData`] (baseline & hydrated domain snapshot),
//!   [`StudioRuntime`] (shared controllers, locks, and Tokio handle), and
//!   [`EcoSyncState`] (per-app theme sync outcome).
//! - **Does NOT own**: Runtime construction (`fast_init.rs`), IPC dispatch
//!   (`bridge_ipc.rs`), or theme target probing (`eco_targets.rs`).
//! - **Invariants**: All public fields preserve exact types and `Clone` bounds
//!   required by `runtime::mod` and domain view builders; no GTK widget strong
//!   references are stored here.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use niridesk_ipc::ShellStateSnapshot;
use niridesk_sys::{
    ArchPackageReport, AudioController, AudioSnapshot, BluetoothSnapshot, BrightnessController,
    ConfigFilesManager, ConfigSnapshotMeta, ContainerVirtReport, CpuTopologyInfo, DefaultAppRole,
    DesktopAppEntry, DesktopSettingsKdl, GamingSchedulerStatus, GpuLaunchMode, HardwareMonitor,
    InputSettingsKdl, JournalLogEntry, MangoHudStatus, NetworkStatus, NiriClient, NiriKeybind,
    NiriOutput, NiriSnapshotManager, NotificationRule, PerfOrchestrator, PickedColorSwatch,
    ProcessEntry, ProcessSampler, RemoteSecurityReport, ScreenRecorderController, StorageOverview,
    SystemHealthAuditReport, SystemTelemetrySnapshot, SystemdServiceInfo, UserCacheInspection,
    UserDesktopState, WallpaperBackendController, WallpaperLibrarySnapshot, WallpaperStateFile,
    WifiAccessPoint,
};

use crate::runtime::theme_config::ActiveThemeConfig;

/// Complete initial & hydrated data snapshot across all 10 Studio domains.
#[derive(Clone)]
pub struct StudioInitialData {
    pub user_state: UserDesktopState,
    pub daemon_online: bool,
    pub daemon_pid: Option<u32>,
    pub shell_snapshot: ShellStateSnapshot,
    pub niri_version: Option<String>,
    pub niri_outputs: Vec<NiriOutput>,
    pub primary_output_name: Option<String>,
    pub brightness_percent: u8,
    pub desktop_kdl: DesktopSettingsKdl,
    pub input_kdl: InputSettingsKdl,
    pub hidraw_devices: Option<Vec<niridesk_rgb::HidrawDeviceInfo>>,
    pub desktop_apps: Vec<DesktopAppEntry>,
    pub default_apps: HashMap<DefaultAppRole, Option<String>>,
    pub audio_snapshot: AudioSnapshot,
    pub color_swatches: Vec<PickedColorSwatch>,
    pub tesseract_langs: Vec<String>,
    pub network_status: Option<NetworkStatus>,
    pub wifi_aps: Vec<WifiAccessPoint>,
    pub bluetooth: BluetoothSnapshot,
    pub remote_security: RemoteSecurityReport,
    pub ppd_profile: Option<String>,
    pub gaming_sched: GamingSchedulerStatus,
    pub mangohud: MangoHudStatus,
    pub telemetry: Option<SystemTelemetrySnapshot>,
    pub top_cpu_procs: Vec<ProcessEntry>,
    pub gpu_app_prefs: HashMap<String, GpuLaunchMode>,
    pub cpu_topology: CpuTopologyInfo,
    pub cpu_affinity_prefs: HashMap<String, Vec<u32>>,
    pub storage_overview: StorageOverview,
    pub cache_inspection: UserCacheInspection,
    pub systemd_services: Vec<SystemdServiceInfo>,
    pub journal_logs: Vec<JournalLogEntry>,
    pub arch_packages: ArchPackageReport,
    pub containers_virt: ContainerVirtReport,
    pub notification_rules: Vec<NotificationRule>,
    pub keybinds: Vec<NiriKeybind>,
    pub niri_root_config: PathBuf,
    pub snapshots: Vec<ConfigSnapshotMeta>,
    pub wallpaper_state: WallpaperStateFile,
    pub wallpaper_library: WallpaperLibrarySnapshot,
    pub health_audit: Option<SystemHealthAuditReport>,
    pub system_timezone: String,
    pub clock_sync_system_tz: bool,
    pub clock_timezone: String,
    pub available_timezones: Vec<String>,
}

/// Shared runtime services passed cleanly across all 10 Studio domains.
#[derive(Clone)]
pub struct StudioRuntime {
    pub tokio_rt: Arc<tokio::runtime::Runtime>,
    pub read_only_mode: bool,
    pub socket_path: PathBuf,
    pub audio: AudioController,
    pub brightness: BrightnessController,
    pub niri: Option<NiriClient>,
    pub snapshot_mgr: NiriSnapshotManager,
    pub config_mgr: Arc<ConfigFilesManager>,
    pub hw_monitor: Arc<Mutex<Option<HardwareMonitor>>>,
    pub process_sampler: Arc<Mutex<Option<ProcessSampler>>>,
    pub screen_recorder: Arc<tokio::sync::Mutex<ScreenRecorderController>>,
    pub wallpaper_ctrl: Arc<tokio::sync::Mutex<WallpaperBackendController>>,
    pub perf_orchestrator: Arc<tokio::sync::Mutex<PerfOrchestrator>>,
    pub theme_state: Rc<RefCell<ActiveThemeConfig>>,
    pub niri_root_config: PathBuf,
    pub theme_write_lock: Arc<tokio::sync::Mutex<()>>,
    pub perf_write_lock: Arc<tokio::sync::Mutex<()>>,
    pub notif_write_lock: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Debug, Clone)]
pub enum EcoSyncState {
    Synced(String),
    NotInstalled(String),
    Failed(String),
}
