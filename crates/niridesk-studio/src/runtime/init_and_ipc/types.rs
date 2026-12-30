//! Core runtime state types shared across all 11 Studio domains.
//!
//! - **Owns**: [`StudioInitialData`] (baseline & hydrated domain snapshot),
//!   [`StudioRuntime`] (shared controllers, locks, and Tokio handle).
//! - **Does NOT own**: Runtime construction (`fast_init.rs`), IPC dispatch
//!   (`bridge_ipc.rs`).
//! - **Invariants**: All public fields preserve exact types and `Clone` bounds
//!   required by `runtime::mod` and domain view builders; no GTK widget strong
//!   references are stored here.

mod identity;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use niridesk_ipc::ShellStateSnapshot;
use niridesk_sys::{
    ArchPackageReport, AudioController, AudioSnapshot, BluetoothSnapshot, ConfigFilesManager,
    ContainerVirtReport, CpuTopologyInfo, DefaultAppRole, DesktopAppEntry, GamingSchedulerStatus,
    HardwareMonitor, MangoHudStatus, NetworkStatus, NiriClient, NiriKeybind, NiriOutput,
    NiriSnapshotManager, NotificationRule, PickedColorSwatch, RemoteSecurityReport,
    StorageOverview, SystemHealthAuditReport, SystemTelemetrySnapshot, UserDesktopState,
    WallpaperLibrarySnapshot, WallpaperStateFile, WifiAccessPoint,
};

use crate::runtime::applications::{Library, Seed};
use crate::runtime::theme_config::ActiveThemeConfig;

/// Complete initial & hydrated data snapshot across all 11 Studio domains.
#[derive(Clone)]
pub struct StudioInitialData {
    pub user_state: UserDesktopState,
    pub daemon_online: bool,
    pub daemon_pid: Option<u32>,
    pub shell_snapshot: ShellStateSnapshot,
    pub niri_version: Option<String>,
    pub niri_outputs: Vec<NiriOutput>,
    pub primary_output_name: Option<String>,
    pub(crate) desktop_index: crate::domains::DesktopAppIndex,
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
    pub cpu_topology: CpuTopologyInfo,
    pub storage_overview: StorageOverview,
    pub arch_packages: ArchPackageReport,
    pub containers_virt: ContainerVirtReport,
    pub notification_rules: Vec<NotificationRule>,
    pub keybinds: Vec<NiriKeybind>,
    pub niri_root_config: PathBuf,
    pub wallpaper_state: WallpaperStateFile,
    pub wallpaper_library: WallpaperLibrarySnapshot,
    pub health_audit: Option<SystemHealthAuditReport>,
    pub system_timezone: String,
    pub clock_sync_system_tz: bool,
    pub clock_timezone: String,
    pub available_timezones: Vec<String>,
}

/// Only GTK owns the shared editable theme. Cloning a runtime for a row used
/// to duplicate paths and controller handles. All domains now share one service
/// set. The Rc deliberately prevents a UI runtime crossing threads.
#[derive(Clone)]
pub struct StudioRuntime {
    pub(crate) applications: Rc<Library>,
    pub(crate) wallpapers: Rc<crate::domains::wallpapers::Editor>,
    /// Export uses an inert data source. Ordinary read-only sessions can
    /// still use the actual backends for diagnostics and integration tests.
    pub(crate) gallery: bool,
    pub read_only_mode: bool,
    pub theme_state: Rc<RefCell<ActiveThemeConfig>>,
    pub(crate) appearance: Rc<crate::runtime::AppearanceEditor>,
    /// Keep a checked reverse action across card rebuilds in this window.
    /// No host metadata or authorization token is persisted to user JSON.
    pub(crate) hostname_history: Rc<identity::HostHistory>,
    pub(crate) time_sync_history: Rc<identity::ClockHistory>,
    pub(crate) maintenance_history: [Rc<identity::MaintenanceHistory>; 2],
    // One task mutation or confirmation in this window, including menus
    // reopened while a previous authorization or signal is still running.
    pub(crate) task_action_busy: Rc<std::cell::Cell<bool>>,
    pub(crate) timezone_changing: Rc<std::cell::Cell<bool>>,
    pub(crate) timezone_undo: Rc<RefCell<Option<(niridesk_sys::SystemTimezone, String)>>>,
    pub(super) services: Arc<StudioServices>,
}

impl std::ops::Deref for StudioRuntime {
    type Target = StudioServices;

    fn deref(&self) -> &Self::Target {
        &self.services
    }
}

/// Transfer object for startup. The compiler enforces Send at the GIO boundary.
/// It can be fully hydrated for exports before GTK attaches any state.
pub(crate) struct PreparedStudio {
    pub(super) applications: Seed,
    pub(super) gallery: bool,
    pub(super) read_only_mode: bool,
    pub(super) services: StudioServices,
    pub(super) theme: ActiveThemeConfig,
    pub(super) appearance: Option<niridesk_sys::AppearanceDocument>,
    pub(super) wallpaper: Option<niridesk_sys::wallpaper_engine::WallpaperDocument>,
    pub(super) initial: StudioInitialData,
}

impl PreparedStudio {
    pub(crate) fn attach(mut self) -> (StudioRuntime, StudioInitialData) {
        let applications = Rc::new(self.applications.attach());
        applications.publish(
            0,
            self.initial.desktop_apps.clone(),
            std::mem::take(&mut self.initial.desktop_index),
        );
        let runtime = StudioRuntime {
            wallpapers: Rc::new(crate::domains::wallpapers::Editor::new(
                self.wallpaper,
                &self.initial.wallpaper_state,
            )),
            hostname_history: Rc::default(),
            time_sync_history: Rc::default(),
            maintenance_history: Default::default(),
            task_action_busy: Rc::default(),
            timezone_changing: Rc::default(),
            timezone_undo: Rc::default(),
            applications,
            read_only_mode: self.read_only_mode,
            gallery: self.gallery,
            appearance: Rc::new(crate::runtime::AppearanceEditor::new(
                self.appearance,
                &self.theme,
            )),
            theme_state: Rc::new(RefCell::new(self.theme)),
            services: Arc::new(self.services),
        };
        (runtime, self.initial)
    }
}

impl std::ops::Deref for StudioServices {
    type Target = super::workers::StudioWorkers;

    fn deref(&self) -> &Self::Target {
        &self.workers
    }
}

/// Window-specific backend handles delegate shared work to the session.
#[derive(Clone)]
pub struct StudioServices {
    pub(crate) workers: Arc<super::workers::StudioWorkers>,
    pub socket_path: PathBuf,
    pub audio: AudioController,
    pub niri: Option<NiriClient>,
    pub snapshot_mgr: NiriSnapshotManager,
    pub config_mgr: Arc<ConfigFilesManager>,
    pub hw_monitor: Arc<Mutex<Option<HardwareMonitor>>>,
    pub niri_root_config: PathBuf,
}

#[cfg(test)]
impl StudioRuntime {
    /// Exercise the normal mapped controls with a file manager rooted in
    /// a disposable tree. Keep all other services in preview mode. An
    /// alternate etc directory also disables elevation inside the manager.
    pub(crate) fn with_config_fixture(mut self, root: &std::path::Path) -> Self {
        assert!(self.read_only_mode && root.is_absolute() && root.parent().is_some());
        // A synthetic config must never open a reload observer on the
        // compositor discovered while constructing the preview runtime.
        let services = Arc::make_mut(&mut self.services);
        services.niri = None;
        services.config_mgr = Arc::new(
            ConfigFilesManager::new(root.join("niri"), root.join("cfg"), root.join("history"))
                .with_home_dir(root.join("home"))
                .with_etc_root(root.join("etc")),
        );
        self.read_only_mode = false;
        self
    }
}
