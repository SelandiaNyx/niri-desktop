//! Prepare Studio services, configuration and first-paint data on a worker.
//! No GTK objects are created during preparation. Only PreparedStudio::attach
//! constructs the UI state. Expensive live telemetry follows in hydrate.rs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use niridesk_ipc::{ShellStateSnapshot, default_socket_path};
use niridesk_sys::{
    AppearanceDocument, ArchPackageReport, AudioController, AudioSnapshot, BluetoothSnapshot,
    ConfigFilesManager, ContainerVirtReport, CpuTopologyInfo, GamingSchedulerStatus,
    LanguageConfigFile, MangoHudPosition, MangoHudPreset, MangoHudStatus, NiriClient,
    NiriSnapshotManager, RemoteSecurityReport, ScreenRecorderController, StorageOverview,
    UserCacheInspection, WallpaperBackendController, WallpaperStateFile,
    default_mangohud_config_path, load_user_desktop_state, read_system_timezone, state_root_dir,
};

use crate::runtime::hydrate::build_fast_seed_wallpaper_library;
use crate::runtime::theme_config::ActiveThemeConfig;

use super::types::{PreparedStudio, StudioServices};
use super::{StudioInitialData, StudioRuntime, StudioWorkers};

impl StudioRuntime {
    /// Synchronous bridge for diagnostics and tests. The application uses the
    /// Send-only preparation step on the GIO pool before attaching on GTK.
    pub fn initialize_fast(read_only_mode: bool) -> std::io::Result<(Self, StudioInitialData)> {
        Ok(Self::prepare(read_only_mode)?.attach())
    }

    pub(crate) fn prepare(read_only_mode: bool) -> std::io::Result<PreparedStudio> {
        Ok(Self::prepare_in(read_only_mode, StudioWorkers::start()?))
    }

    pub(crate) fn prepare_in(read_only_mode: bool, workers: Arc<StudioWorkers>) -> PreparedStudio {
        Self::prepare_with(read_only_mode, workers, false)
    }

    /// A public illustration must not depend on the user's current sessions,
    /// favorite files, per-application environment, device names or locale.
    pub(crate) fn prepare_gallery() -> std::io::Result<PreparedStudio> {
        Ok(Self::prepare_with(true, StudioWorkers::start()?, true))
    }

    fn prepare_with(
        read_only_mode: bool,
        workers: Arc<StudioWorkers>,
        gallery: bool,
    ) -> PreparedStudio {
        let state_dir = state_root_dir();
        let user_state = if gallery {
            Default::default()
        } else {
            load_user_desktop_state()
        };
        // A malformed file may fall back for display only. Retain no write
        // authority unless the actual snapshot was checked on this worker.
        let appearance = if gallery {
            None
        } else {
            AppearanceDocument::open_in(&state_dir).ok()
        };
        let app_file = appearance
            .as_ref()
            .map(|doc| doc.values().clone())
            .unwrap_or_default();
        let lang_file = if gallery {
            LanguageConfigFile::default()
        } else {
            LanguageConfigFile::load_from(&LanguageConfigFile::default_path())
        };
        let wp_state = if gallery {
            WallpaperStateFile::default()
        } else {
            WallpaperStateFile::load_default()
        };

        let socket_path = default_socket_path();
        let niri = if gallery {
            None
        } else {
            NiriClient::from_env().ok()
        };
        let audio = AudioController::new(app_file.audio_overamp);

        // The launch directory may contain an unrelated project or an
        // untrusted checkout. Even the first launch without a config must
        // use the same XDG root for the editor, snapshots and preferences.
        let config_mgr = Arc::new(ConfigFilesManager::from_default_paths());
        let niri_dir = config_mgr.niri_dir();
        let niri_root_config = niri_dir.join("config.kdl");
        let snapshot_mgr = NiriSnapshotManager::new(niri_dir, state_dir.join("recovery-snapshots"));

        let hw_monitor = Arc::new(Mutex::new(None));
        let process_sampler = Arc::new(Mutex::new(None));
        let screen_recorder = Arc::new(tokio::sync::Mutex::new(ScreenRecorderController::new()));
        let wallpaper_ctrl = Arc::new(tokio::sync::Mutex::new(WallpaperBackendController::new(
            WallpaperStateFile::default_path(),
            wp_state.clone(),
        )));

        let theme_cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.25);

        // Input and layout controls open verified documents when mapped.
        let keybinds = Vec::new();
        // Defer JSON swatch loads, SQLite rule reads, $PATH scans,
        // and zone1970.tab parsing to `build_hydration_future` after the first window is presented.
        // Private configuration archives load only inside the backup card.
        let color_swatches = Vec::new();
        let notification_rules = Vec::new();
        let applications = if gallery {
            Default::default()
        } else {
            crate::runtime::applications::Seed::load(&state_dir)
        };
        let optional_tools = Vec::new();

        let system_timezone = if gallery {
            String::from("UTC")
        } else {
            read_system_timezone()
        };
        let (clock_sync_system_tz, clock_timezone, available_timezones) =
            super::clock_seed::prepare(
                &system_timezone,
                &lang_file.clock_timezone,
                lang_file.clock_sync_system_tz,
                niridesk_sys::is_valid_iana_timezone,
            );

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

        let fast_wallpapers = if gallery {
            Default::default()
        } else {
            build_fast_seed_wallpaper_library(&wp_state, &user_state)
        };

        let initial = StudioInitialData {
            user_state,
            daemon_online: false,
            daemon_pid: None,
            shell_snapshot,
            niri_version: None,
            niri_outputs: Vec::new(),
            primary_output_name: None,
            hidraw_devices: None,
            desktop_apps: Vec::new(),
            desktop_index: Default::default(),
            default_apps: HashMap::new(),
            audio_snapshot: AudioSnapshot::default(),
            color_swatches,
            tesseract_langs: vec!["chi_sim".into(), "eng".into()],
            network_status: None,
            wifi_aps: Vec::new(),
            bluetooth: BluetoothSnapshot::default(),
            remote_security: RemoteSecurityReport::default(),
            ppd_profile: None,
            gaming_sched: GamingSchedulerStatus::default(),
            mangohud: MangoHudStatus {
                installed: false,
                config_path: if gallery {
                    PathBuf::new()
                } else {
                    default_mangohud_config_path()
                },
                config_exists: false,
                active_preset: MangoHudPreset::Horizontal,
                position: MangoHudPosition::TopLeft,
                pci_dev: None,
            },
            telemetry: None,
            top_cpu_procs: Vec::new(),
            cpu_topology: CpuTopologyInfo::default(),
            storage_overview: StorageOverview::default(),
            cache_inspection: UserCacheInspection {
                thumbnails_path: PathBuf::from("~/.cache/thumbnails"),
                thumbnails_bytes: 0,
                thumbnails_files: 0,
                trash_path: PathBuf::from("~/.local/share/Trash"),
                trash_bytes: 0,
                trash_files: 0,
            },
            arch_packages: ArchPackageReport {
                installed_count: 0,
                orphan_packages: Vec::new(),
                pacman_cache_bytes: 0,
                update_status: Default::default(),
                pending_repo_updates: Vec::new(),
                aur_helper: None,
                optional_tools,
                installed_packages: Vec::new(),
            },
            containers_virt: ContainerVirtReport::default(),
            notification_rules,
            keybinds,
            niri_root_config: niri_root_config.clone(),
            wallpaper_state: wp_state,
            wallpaper_library: fast_wallpapers,
            health_audit: None,
            system_timezone,
            clock_sync_system_tz,
            clock_timezone,
            available_timezones,
        };

        let services = StudioServices {
            workers,
            socket_path,
            audio,
            niri,
            snapshot_mgr,
            config_mgr,
            hw_monitor,
            process_sampler,
            screen_recorder,
            wallpaper_ctrl,
            niri_root_config,
        };

        PreparedStudio {
            applications,
            gallery,
            read_only_mode,
            services,
            theme: theme_cfg,
            appearance,
            initial,
        }
    }
}
