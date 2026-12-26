//! Resilient Tokio runtime construction and non-blocking `<10ms` Studio fast init.
//!
//! - **Owns**: [`build_studio_tokio_runtime`] (multi-thread with `current_thread`
//!   fallback) and [`StudioRuntime::initialize_fast`].
//! - **Does NOT own**: Async full-domain hydration (`bridge_ipc.rs` / `hydrate.rs`),
//!   IPC dispatch (`bridge_ipc.rs`), or theme file persistence (`sync_persist.rs`).
//! - **Latency & Safety**: `initialize_fast` performs zero subprocess spawns, zero
//!   network/D-Bus awaits, and zero `.unwrap()`/`.expect()` calls. Heavy scans
//!   (snapshots, swatches, SQLite rules, `$PATH` probes, `zone1970.tab`) are
//!   deferred to `build_hydration_future` for sub-30ms cold start.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use niridesk_ipc::{ShellStateSnapshot, default_socket_path};
use niridesk_sys::{
    AppearanceConfigFile, ArchPackageReport, AudioController, AudioSnapshot, BluetoothSnapshot,
    BrightnessController, ConfigFilesManager, ContainerVirtReport, CpuTopologyInfo,
    DesktopSettingsKdl, GamingSchedulerStatus, InputSettingsKdl, LanguageConfigFile,
    MangoHudPosition, MangoHudPreset, MangoHudStatus, NiriClient, NiriSnapshotManager,
    PerfOrchestrator, PerfPolicyConfig, RemoteSecurityReport, ScreenRecorderController,
    StorageOverview, UserCacheInspection, WallpaperBackendController, WallpaperStateFile,
    default_mangohud_config_path, load_cpu_affinity_prefs, load_gpu_app_routing_prefs,
    load_user_desktop_state, parse_niri_keybinds, read_system_timezone, state_root_dir,
};

use crate::runtime::hydrate::{build_fast_seed_wallpaper_library, resolve_best_niri_config_path};
use crate::runtime::theme_config::ActiveThemeConfig;

use super::{StudioInitialData, StudioRuntime};

pub(super) fn build_studio_tokio_runtime() -> Arc<tokio::runtime::Runtime> {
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

        // Strictly validates XDG_CONFIG_HOME is absolute and falls back to trusted HOME
        // (pure env fast-path when HOME is absolute; `getpwuid_r` only when missing/relative).
        let xdg_cfg = niridesk_sys::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
            .unwrap_or_else(|_| {
                niri_dir
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf()
            });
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
}
