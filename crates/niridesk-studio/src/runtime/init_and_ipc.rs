//! `StudioInitialData`, `StudioRuntime`, `EcoSyncState`, `<10ms` fast init, Tokio-to-GLib
//! `spawn_on_main` bridge, and fire-and-forget `niridesk-shell.sock` IPC sender.

use std::cell::RefCell;
use std::collections::HashMap;
use std::env;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use niridesk_design::ThemeTargetPaths;
use niridesk_ipc::{DaemonRequest, IpcClient, ShellStateSnapshot, default_socket_path};
use niridesk_sys::{
    ArchPackageReport, AudioController, AudioSnapshot, BluetoothSnapshot, BrightnessController,
    ConfigFilesManager, ConfigSnapshotMeta, ContainerVirtReport, CpuTopologyInfo, DefaultAppRole,
    DesktopAppEntry, DesktopSettingsKdl, GamingSchedulerStatus, GpuLaunchMode, HardwareMonitor,
    InputSettingsKdl, JournalLogEntry, MangoHudStatus, NetworkStatus, NiriClient, NiriKeybind,
    NiriOutput, NiriSnapshotManager, NotificationRule, PerfOrchestrator, PerfPolicyConfig,
    PickedColorSwatch, ProcessEntry, ProcessSampler, RemoteSecurityReport,
    ScreenRecorderController, StorageOverview, SystemHealthAuditReport, SystemTelemetrySnapshot,
    SystemdServiceInfo, UserCacheInspection, UserDesktopState, WallpaperBackendController,
    WallpaperLibrarySnapshot, WallpaperStateFile, WifiAccessPoint, default_mangohud_config_path,
    load_cpu_affinity_prefs, load_gpu_app_routing_prefs, load_user_desktop_state,
    parse_niri_keybinds, read_system_timezone, state_root_dir,
    AppearanceConfigFile, LanguageConfigFile, MangoHudPosition, MangoHudPreset,
};

use super::hydrate::{build_fast_seed_wallpaper_library, hydrate_all_domains_async, primary_niri_output, resolve_best_niri_config_path};
use super::theme_config::ActiveThemeConfig;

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

fn command_exists_in_path(bin: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(bin);
        candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    })
}

pub(super) fn evaluate_eco_targets(
    targets: &ThemeTargetPaths,
    write_err: Option<&str>,
) -> Vec<(&'static str, EcoSyncState)> {
    let items: [(&'static str, &std::path::Path, bool); 9] = [
        ("Niri", &targets.niri_theme_kdl, command_exists_in_path("niri")),
        ("GTK3/GTK4", &targets.gtk4_css, true),
        (
            "Qt6/KDE",
            &targets.qt6ct_conf,
            command_exists_in_path("qt6ct")
                || command_exists_in_path("kbuildsycoca6")
                || command_exists_in_path("dolphin"),
        ),
        (
            "Alacritty",
            &targets.alacritty_toml,
            command_exists_in_path("alacritty"),
        ),
        (
            "Fcitx5",
            &targets.fcitx5_classicui_conf,
            command_exists_in_path("fcitx5"),
        ),
        ("btop", &targets.btop_theme, command_exists_in_path("btop")),
        ("cava", &targets.cava_theme, command_exists_in_path("cava")),
        ("mpv", &targets.mpv_conf, command_exists_in_path("mpv")),
        ("Fish", &targets.fish_theme, command_exists_in_path("fish")),
    ];
    items
        .into_iter()
        .map(|(name, path, installed)| {
            let p_str = path.display().to_string();
            if let Some(err) = write_err {
                (name, EcoSyncState::Failed(format!("{p_str}: {err}")))
            } else if !installed {
                (name, EcoSyncState::NotInstalled(p_str))
            } else if path.is_file() {
                (name, EcoSyncState::Synced(p_str))
            } else {
                (
                    name,
                    EcoSyncState::Failed(format!("missing target file: {p_str}")),
                )
            }
        })
        .collect()
}

pub(super) fn resolve_xdg_theme_targets() -> Option<ThemeTargetPaths> {
    let config_home = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    match (config_home, data_home) {
        (Some(cfg_root), Some(data_root)) => Some(ThemeTargetPaths::under_roots(cfg_root, data_root)),
        _ => None,
    }
}

fn build_studio_tokio_runtime() -> Arc<tokio::runtime::Runtime> {
    if let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .thread_name("niridesk-studio-io")
        .build()
    {
        return Arc::new(rt);
    }
    eprintln!("niridesk-studio: multi-thread tokio runtime unavailable; falling back to current-thread");
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => Arc::new(rt),
        Err(err) => {
            eprintln!("niridesk-studio: fatal tokio runtime initialization error: {err}");
            std::process::exit(1);
        }
    }
}

impl StudioRuntime {
    /// Non-blocking `<10ms` initialization for instant single-press `<60ms` window presentation!
    /// Performs zero subprocess invocations and zero network/D-Bus awaits on the UI thread.
    pub fn initialize_fast(read_only_mode: bool) -> (Self, StudioInitialData) {
        let tokio_rt = build_studio_tokio_runtime();

        let state_dir = state_root_dir();
        let user_state = load_user_desktop_state();
        let app_file = AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
        let lang_file = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
        let wp_state = WallpaperStateFile::load_default();

        let socket_path = default_socket_path();
        let niri = NiriClient::from_env().ok();
        let audio = AudioController::new(app_file.audio_overamp);

        let brightness = {
            let _guard = tokio_rt.enter();
            if read_only_mode {
                BrightnessController::unavailable()
            } else {
                BrightnessController::spawn_auto()
            }
        };

        let niri_root_config = resolve_best_niri_config_path();
        let niri_dir = niri_root_config
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let snapshot_mgr =
            NiriSnapshotManager::new(&niri_dir, state_dir.join("recovery-snapshots"));

        let xdg_cfg = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| niri_dir.parent().unwrap_or_else(|| Path::new(".")).to_path_buf());
        let config_mgr = Arc::new(ConfigFilesManager::new(
            &niri_dir,
            xdg_cfg,
            state_dir.join("config-backups"),
        ));

        let hw_monitor = Arc::new(Mutex::new(None));
        let process_sampler = Arc::new(Mutex::new(None));
        let screen_recorder = Arc::new(tokio::sync::Mutex::new(ScreenRecorderController::new()));
        let wallpaper_ctrl = Arc::new(tokio::sync::Mutex::new(WallpaperBackendController::new(
            WallpaperStateFile::default_path(),
            wp_state.clone(),
        )));

        let theme_cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.25);

        let policy = PerfPolicyConfig {
            work_mode: user_state.performance.resolved_work_mode(),
            auto_dynamic: user_state.performance.auto_dynamic,
            gaming_vrr: user_state.performance.gaming_vrr,
            gaming_low_latency_audio: user_state.performance.gaming_low_latency_audio,
            gaming_auto_dnd: user_state.performance.gaming_auto_dnd,
            gaming_mute_wallpaper: user_state.performance.gaming_mute_wallpaper,
            gaming_pause_wallpaper: user_state.performance.gaming_pause_wallpaper,
            custom_game_app_ids: Vec::new(),
        };
        let perf_orchestrator = Arc::new(tokio::sync::Mutex::new(PerfOrchestrator::new(
            None,
            niri.clone(),
            audio.clone(),
            policy,
        )));

        // Fast local config reads (< 2ms total, zero subprocesses)
        let desktop_kdl =
            DesktopSettingsKdl::load_from(&niri_dir.join("conf/desktop-settings.kdl"))
                .unwrap_or_default();
        let input_kdl =
            InputSettingsKdl::load_from(&niri_dir.join("conf/input.kdl")).unwrap_or_default();
        let keybinds = parse_niri_keybinds(&niri_root_config).unwrap_or_default();
        // Defer snapshot dir walks, JSON swatch loads, SQLite rule reads, $PATH scans,
        // and zone1970.tab parsing to `build_hydration_future` for sub-30ms cold start.
        let snapshots = Vec::new();
        let color_swatches = Vec::new();
        let notification_rules = Vec::new();
        let gpu_app_prefs = load_gpu_app_routing_prefs(&state_dir);
        let cpu_affinity_prefs = load_cpu_affinity_prefs(&state_dir);
        let optional_tools = Vec::new();

        let system_timezone = read_system_timezone();
        let clock_sync_system_tz = lang_file.clock_sync_system_tz;
        let clock_timezone = if !lang_file.clock_timezone.trim().is_empty() {
            lang_file.clock_timezone.trim().to_string()
        } else if !system_timezone.trim().is_empty() {
            system_timezone.trim().to_string()
        } else {
            "UTC".to_string()
        };
        let mut available_timezones = Vec::with_capacity(4);
        for tz in [system_timezone.as_str(), clock_timezone.as_str(), "UTC"] {
            if !tz.is_empty() && !available_timezones.iter().any(|existing| existing == tz) {
                available_timezones.push(tz.to_string());
            }
        }

        let shell_snapshot = ShellStateSnapshot {
            perf_mode: user_state.performance.resolved_perf_mode(),
            perf_auto: user_state.performance.auto_dynamic,
            rail_edge: theme_cfg.rail_edge,
            rail_style: theme_cfg.rail_style,
            rail_show_telemetry: theme_cfg.rail_show_telemetry,
            active_theme_preset: theme_cfg.preset_id.clone(),
            dark_mode: theme_cfg.mode.is_dark(),
            locale: theme_cfg.locale,
            wallpaper_path: user_state
                .wallpaper
                .resolved_static_backdrop()
                .map(|p| p.display().to_string()),
            clock_sync_system_tz,
            clock_timezone: if clock_sync_system_tz {
                None
            } else {
                Some(clock_timezone.clone())
            },
            ..ShellStateSnapshot::default()
        };

        let fast_wallpapers = build_fast_seed_wallpaper_library(&wp_state, &user_state);

        let initial = StudioInitialData {
            user_state,
            daemon_online: false,
            daemon_pid: None,
            shell_snapshot,
            niri_version: None,
            niri_outputs: Vec::new(),
            primary_output_name: None,
            brightness_percent: brightness.get_percent(),
            desktop_kdl,
            input_kdl,
            hidraw_devices: None,
            desktop_apps: Vec::new(),
            default_apps: HashMap::new(),
            audio_snapshot: AudioSnapshot::default(),
            color_swatches,
            tesseract_langs: vec!["chi_sim".into(), "eng".into()],
            network_status: None,
            wifi_aps: Vec::new(),
            bluetooth: BluetoothSnapshot::default(),
            remote_security: RemoteSecurityReport::default(),
            ppd_profile: None,
            gaming_sched: GamingSchedulerStatus {
                scx_kernel_supported: Path::new("/sys/kernel/sched_ext/state").exists(),
                scx_state: "disabled".into(),
                scx_active_ops: None,
                scx_scheds_installed: false,
                gamemoded_installed: false,
                gamemoded_active: false,
            },
            mangohud: MangoHudStatus {
                installed: false,
                config_path: default_mangohud_config_path(),
                config_exists: false,
                active_preset: MangoHudPreset::Horizontal,
                position: MangoHudPosition::TopLeft,
                pci_dev: None,
            },
            telemetry: None,
            top_cpu_procs: Vec::new(),
            gpu_app_prefs,
            cpu_topology: CpuTopologyInfo::default(),
            cpu_affinity_prefs,
            storage_overview: StorageOverview {
                mounts: Vec::new(),
                nvme_thermals: Vec::new(),
                removable_drives: Vec::new(),
            },
            cache_inspection: UserCacheInspection {
                thumbnails_path: PathBuf::from("~/.cache/thumbnails"),
                thumbnails_bytes: 0,
                thumbnails_files: 0,
                trash_path: PathBuf::from("~/.local/share/Trash"),
                trash_bytes: 0,
                trash_files: 0,
            },
            systemd_services: Vec::new(),
            journal_logs: Vec::new(),
            arch_packages: ArchPackageReport {
                installed_count: 0,
                orphan_packages: Vec::new(),
                pacman_cache_bytes: 0,
                pending_repo_updates: Vec::new(),
                aur_helper: None,
                optional_tools,
                installed_packages: Vec::new(),
            },
            containers_virt: ContainerVirtReport::default(),
            notification_rules,
            keybinds,
            niri_root_config: niri_root_config.clone(),
            snapshots,
            wallpaper_state: wp_state,
            wallpaper_library: fast_wallpapers,
            health_audit: None,
            system_timezone,
            clock_sync_system_tz,
            clock_timezone,
            available_timezones,
        };

        let runtime = Self {
            tokio_rt,
            read_only_mode,
            socket_path,
            audio,
            brightness,
            niri,
            snapshot_mgr,
            config_mgr,
            hw_monitor,
            process_sampler,
            screen_recorder,
            wallpaper_ctrl,
            perf_orchestrator,
            theme_state: Rc::new(RefCell::new(theme_cfg)),
            niri_root_config,
            theme_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            perf_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            notif_write_lock: Arc::new(tokio::sync::Mutex::new(())),
        };

        (runtime, initial)
    }

    /// Construct the runtime AND complete full system hydration (used by `--self-test` and
    /// `--render-screenshots` so every domain renders live hardware, wallpaper, and audit data).
    pub fn initialize(read_only_mode: bool) -> (Self, StudioInitialData) {
        let (runtime, fast) = Self::initialize_fast(read_only_mode);
        let fut = runtime.build_hydration_future(fast);
        let hydrated = runtime.tokio_rt.block_on(fut);

        if let Some(scale) = primary_niri_output(
            &hydrated.niri_outputs,
            hydrated.primary_output_name.as_deref(),
        )
        .and_then(|o| o.logical.as_ref().map(|l| l.scale))
        .filter(|s| s.is_finite() && (0.5..=4.0).contains(s))
        {
            runtime.theme_state.borrow_mut().output_scale = scale;
        }
        (runtime, hydrated)
    }

    /// Resolve the focused/active primary output before falling back to alphabetical `first()`.
    pub fn resolve_primary_output<'a>(
        outputs: &'a [NiriOutput],
        preferred_name: Option<&str>,
    ) -> Option<&'a NiriOutput> {
        primary_niri_output(outputs, preferred_name)
    }

    /// Build a `Send + 'static` future that probes all async D-Bus, IPC, PipeWire, `/proc`,
    /// Steam Workshop `431960`, systemd, and 7-Layer Health Audit backends concurrently off the UI thread.
    pub fn build_hydration_future(
        &self,
        baseline: StudioInitialData,
    ) -> impl Future<Output = StudioInitialData> + Send + 'static {
        let socket_path = self.socket_path.clone();
        let niri = self.niri.clone();
        let audio = self.audio.clone();
        let brightness = self.brightness.clone();
        let hw_monitor = Arc::clone(&self.hw_monitor);
        let proc_sampler = Arc::clone(&self.process_sampler);
        let niri_root = self.niri_root_config.clone();
        let snap_mgr = self.snapshot_mgr.clone();

        async move {
            hydrate_all_domains_async(
                baseline,
                &socket_path,
                niri.as_ref(),
                &audio,
                &brightness,
                &hw_monitor,
                &proc_sampler,
                &niri_root,
                &snap_mgr,
            )
            .await
        }
    }

    /// Spawn a background Tokio future and deliver its result onto the GTK main thread.
    pub fn spawn_on_main<T, Fut, F>(&self, fut: Fut, on_done: F)
    where
        T: Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
        F: FnOnce(T) + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel::<T>();
        self.tokio_rt.spawn(async move {
            let out = fut.await;
            let _ = tx.send(out);
        });
        glib::MainContext::default().spawn_local(async move {
            if let Ok(val) = rx.await {
                on_done(val);
            }
        });
    }

    /// Send a fire-and-forget IPC request to `niridesk-shell.sock` (skipped in `read_only_mode`).
    pub fn send_daemon_ipc(&self, request: DaemonRequest) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        self.tokio_rt.spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, request),
            )
            .await;
        });
    }
}
