//! Shared Tokio <-> GLib async bridge, `<10ms` fast baseline state loader, async background
//! system hydrator, 9-app theme persister, and `selandia-shell.sock` IPC dispatcher.

use std::cell::RefCell;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use selandia_design::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE, ResolvedTheme, ThemeTargetPaths, default_preset, find_preset,
    write_cross_app_themes,
};
use selandia_ipc::{
    DaemonRequest, DaemonResponse, DockEdge, IpcClient, ShellStateSnapshot, UiLocale,
    default_socket_path,
};
use selandia_sys::{
    AppearanceConfigFile, ArchPackageReport, AspectCategory, AudioController, AudioSnapshot,
    BluetoothSnapshot, BluezClient, BrightnessController, ConfigFilesManager, ConfigSnapshotMeta,
    ContainerVirtReport, DefaultAppRole, DesktopAppEntry, DesktopSettingsKdl,
    GamingSchedulerStatus, GpuLaunchMode, HardwareMonitor, InputSettingsKdl, JournalLogEntry,
    LanguageConfigFile, NetworkManagerClient, NetworkStatus, NiriClient, NiriKeybind, NiriOutput,
    NiriSnapshotManager, NotificationRule, NotificationRuleEngine, PerfOrchestrator,
    PerfPolicyConfig, PickedColorSwatch, PowerProfilesClient, ProcessEntry, ProcessSampler,
    RemoteSecurityReport, ScreenRecorderController, StorageOverview, SystemHealthAuditReport,
    SystemTelemetrySnapshot, SystemdServiceInfo, UserCacheInspection, UserDesktopState,
    WallpaperBackendController, WallpaperItem, WallpaperKind, WallpaperLibrarySnapshot,
    WallpaperResolution, WallpaperSource, WallpaperStateFile, WifiAccessPoint,
    default_color_swatches_json_path, default_niri_config_path, detect_optional_tools,
    inspect_user_caches, list_available_timezones, list_systemd_services,
    load_gpu_app_routing_prefs, load_swatches_json, load_user_desktop_state, parse_niri_keybinds,
    probe_arch_packages, probe_containers_and_virt, probe_remote_and_security,
    probe_scx_and_gamemode, probe_storage_overview, query_default_apps, query_journalctl_logs,
    read_system_timezone, run_seven_layer_health_audit, scan_desktop_apps, scan_wallpaper_library,
    set_system_timezone, state_root_dir,
};

/// Active visual, structural, and single-language locale state inside Studio.
#[derive(Debug, Clone)]
pub struct ActiveThemeConfig {
    pub preset_id: String,
    pub mode: ColorMode,
    pub eye_care: EyeCareMode,
    pub corner_override: Option<CornerProfile>,
    pub reduced_motion: bool,
    pub rail_edge: DockEdge,
    pub locale: UiLocale,
    pub opacity_override: Option<f32>,
    pub font_scale: f32,
    pub output_scale: f64,
    pub resolved: ResolvedTheme,
}

impl ActiveThemeConfig {
    pub fn from_files(
        state: &UserDesktopState,
        app_file: &AppearanceConfigFile,
        lang_file: &LanguageConfigFile,
        scale: f64,
    ) -> Self {
        let preset = find_preset(&app_file.preset)
            .or_else(|| find_preset(&state.appearance.preset))
            .unwrap_or_else(default_preset);
        let mode = if app_file.color_mode.eq_ignore_ascii_case("light") {
            ColorMode::Light
        } else {
            ColorMode::Dark
        };
        let eye_care =
            EyeCareMode::from_slug(&app_file.eye_care).unwrap_or(EyeCareMode::Comfort);
        let corner_override = app_file
            .corner_profile
            .as_deref()
            .and_then(CornerProfile::from_slug);
        let reduced_motion = app_file.reduced_motion;
        let opacity = (app_file.opacity as f32).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        let font_scale = app_file
            .font_scale
            .clamp(MIN_FONT_SCALE, MAX_FONT_SCALE);
        let locale = UiLocale::try_from_code(&lang_file.ui_language)
            .or_else(|| UiLocale::try_from_code(&state.language.ui_language))
            .unwrap_or_else(UiLocale::from_env);

        let mut resolved = preset.resolve_with_overrides(
            mode,
            eye_care,
            reduced_motion,
            Some(opacity),
            Some(font_scale),
        );
        if let Some(p) = corner_override {
            resolved = resolved.with_corner_profile(p);
        }

        Self {
            preset_id: preset.id.to_string(),
            mode,
            eye_care,
            corner_override,
            reduced_motion,
            rail_edge: app_file.rail_edge,
            locale,
            opacity_override: Some(opacity),
            font_scale,
            output_scale: if scale.is_finite() && (0.5..=4.0).contains(&scale) {
                scale
            } else {
                1.25
            },
            resolved,
        }
    }

    pub fn recompute(&mut self) {
        let preset = find_preset(&self.preset_id).unwrap_or_else(default_preset);
        let clamped_opacity = self
            .opacity_override
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        let clamped_scale = self.font_scale.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE);
        self.opacity_override = clamped_opacity;
        self.font_scale = clamped_scale;

        let mut resolved = preset.resolve_with_overrides(
            self.mode,
            self.eye_care,
            self.reduced_motion,
            clamped_opacity,
            Some(clamped_scale),
        );
        if let Some(override_profile) = self.corner_override {
            resolved = resolved.with_corner_profile(override_profile);
        }
        self.preset_id = preset.id.to_string();
        self.resolved = resolved;
    }

    pub fn build_reload_theme_request(&self) -> DaemonRequest {
        DaemonRequest::ReloadTheme {
            preset: Some(self.preset_id.clone()),
            dark: Some(self.mode.is_dark()),
            eye_care: Some(self.eye_care.as_str().to_string()),
            corner_profile: Some(self.resolved.corner_profile.as_str().to_string()),
            rail_edge: Some(self.rail_edge),
            locale: Some(self.locale),
            opacity_override: self.opacity_override,
            font_scale: Some(self.font_scale),
        }
    }
}

/// Complete initial & hydrated data snapshot across all 10 Studio domains.
#[derive(Clone)]
pub struct StudioInitialData {
    pub user_state: UserDesktopState,
    pub daemon_online: bool,
    pub daemon_pid: Option<u32>,
    pub shell_snapshot: ShellStateSnapshot,
    pub niri_version: Option<String>,
    pub niri_outputs: Vec<NiriOutput>,
    pub brightness_percent: u8,
    pub desktop_kdl: DesktopSettingsKdl,
    pub input_kdl: InputSettingsKdl,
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
    pub telemetry: Option<SystemTelemetrySnapshot>,
    pub top_cpu_procs: Vec<ProcessEntry>,
    pub gpu_app_prefs: HashMap<String, GpuLaunchMode>,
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
    pub hw_monitor: Arc<Mutex<HardwareMonitor>>,
    pub process_sampler: Arc<Mutex<ProcessSampler>>,
    pub screen_recorder: Arc<tokio::sync::Mutex<ScreenRecorderController>>,
    pub wallpaper_ctrl: Arc<tokio::sync::Mutex<WallpaperBackendController>>,
    pub perf_orchestrator: Arc<tokio::sync::Mutex<PerfOrchestrator>>,
    pub theme_state: Rc<RefCell<ActiveThemeConfig>>,
    pub niri_root_config: PathBuf,
}

impl StudioRuntime {
    /// Non-blocking `<10ms` initialization for instant single-press `<60ms` window presentation!
    /// Performs zero subprocess invocations and zero network/D-Bus awaits on the UI thread.
    pub fn initialize_fast(read_only_mode: bool) -> (Self, StudioInitialData) {
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(3)
                .enable_all()
                .thread_name("selandia-studio-io")
                .build()
                .expect("build tokio runtime for selandia-studio"),
        );

        let state_dir = state_root_dir();
        let user_state = load_user_desktop_state();
        let app_file = AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
        let lang_file = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
        let wp_state = WallpaperStateFile::load_default();

        let socket_path = default_socket_path();
        let niri = NiriClient::from_env().ok();
        let audio = AudioController::new(false);

        let brightness = {
            let _guard = tokio_rt.enter();
            BrightnessController::spawn_auto()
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

        let hw_monitor = Arc::new(Mutex::new(HardwareMonitor::new()));
        let process_sampler = Arc::new(Mutex::new(ProcessSampler::new()));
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
        let snapshots = snapshot_mgr.list_snapshots().unwrap_or_default();
        let color_swatches = load_swatches_json(&default_color_swatches_json_path());
        let notification_rules = NotificationRuleEngine::load(None, None).rules();
        let gpu_app_prefs = load_gpu_app_routing_prefs(&state_dir);
        let optional_tools = detect_optional_tools();

        let system_timezone = read_system_timezone();
        let clock_sync_system_tz = lang_file.clock_sync_system_tz;
        let clock_timezone = if !lang_file.clock_timezone.trim().is_empty() {
            lang_file.clock_timezone.trim().to_string()
        } else {
            "Asia/Shanghai".to_string()
        };
        let available_timezones = list_available_timezones();

        let shell_snapshot = ShellStateSnapshot {
            perf_mode: user_state.performance.resolved_perf_mode(),
            perf_auto: user_state.performance.auto_dynamic,
            rail_edge: theme_cfg.rail_edge,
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
            brightness_percent: brightness.get_percent(),
            desktop_kdl,
            input_kdl,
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
            telemetry: None,
            top_cpu_procs: Vec::new(),
            gpu_app_prefs,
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
                aur_helper: Some("paru".into()),
                optional_tools,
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
        };

        (runtime, initial)
    }

    /// Construct the runtime AND complete full system hydration (used by `--self-test` and
    /// `--render-screenshots` so every domain renders live hardware, wallpaper, and audit data).
    pub fn initialize(read_only_mode: bool) -> (Self, StudioInitialData) {
        let (runtime, fast) = Self::initialize_fast(read_only_mode);
        let fut = runtime.build_hydration_future(fast);
        let hydrated = runtime.tokio_rt.block_on(fut);

        if let Some(scale) = hydrated
            .niri_outputs
            .first()
            .and_then(|o| o.logical.as_ref().map(|l| l.scale))
            .filter(|s| s.is_finite() && (0.5..=4.0).contains(s))
        {
            runtime.theme_state.borrow_mut().output_scale = scale;
        }
        (runtime, hydrated)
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

    /// Send a fire-and-forget IPC request to `selandia-shell.sock` (skipped in `read_only_mode`).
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

    /// Persist all 9 cross-ecosystem application themes, save `appearance.json`,
    /// and notify `selandia-shell` via full `DaemonRequest::ReloadTheme`.
    pub fn persist_and_broadcast_theme(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let resolved = cfg.resolved.clone();
        let preset_id = cfg.preset_id.clone();
        let dark = cfg.mode.is_dark();
        let eye_care = cfg.eye_care.as_str().to_string();
        let corner_profile = cfg.corner_override.map(|p| p.as_str().to_string());
        let reduced_motion = cfg.reduced_motion;
        let rail_edge = cfg.rail_edge;
        let opacity = cfg.opacity_override.unwrap_or(0.95);
        let font_scale = cfg.font_scale;
        let scale = cfg.output_scale;
        let reload_req = cfg.build_reload_theme_request();
        let sock = self.socket_path.clone();

        self.tokio_rt.spawn(async move {
            let config_home = env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
            let data_home = env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));

            if let (Some(cfg_root), Some(data_root)) = (config_home, data_home) {
                let targets = ThemeTargetPaths::under_roots(cfg_root, data_root);
                if let Err(err) = write_cross_app_themes(&resolved, &targets, scale) {
                    tracing::warn!(?err, "failed writing 9-app cross-ecosystem themes");
                }
            }

            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.preset = preset_id;
            app_cfg.color_mode = if dark { "dark".into() } else { "light".into() };
            app_cfg.eye_care = eye_care;
            app_cfg.corner_profile = corner_profile;
            app_cfg.reduced_motion = reduced_motion;
            app_cfg.rail_edge = rail_edge;
            app_cfg.opacity = f64::from(opacity);
            app_cfg.font_scale = font_scale;
            let _ = app_cfg.save_to(&app_path);

            let _ = tokio::time::timeout(
                Duration::from_millis(600),
                IpcClient::send_oneshot(&sock, reload_req),
            )
            .await;
        });
    }

    /// Persist 4-way `DockEdge`, send `DaemonRequest::SetDockEdge`, AND send full `DaemonRequest::ReloadTheme`.
    pub fn persist_and_broadcast_dock_edge(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        self.send_daemon_ipc(DaemonRequest::SetDockEdge {
            edge: cfg.rail_edge,
        });
        self.persist_and_broadcast_theme(cfg);
    }

    /// Persist `UiLocale` to `language.json`, send `DaemonRequest::SetLocale`, AND send full `DaemonRequest::ReloadTheme`.
    pub fn persist_and_broadcast_locale(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let locale = cfg.locale;
        let sock = self.socket_path.clone();
        self.tokio_rt.spawn(async move {
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.ui_language = locale.as_code().to_string();
            let _ = lang_cfg.save_to(&lang_path);

            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, DaemonRequest::SetLocale { locale }),
            )
            .await;
        });
        self.persist_and_broadcast_theme(cfg);
    }

    /// Persist status-bar/calendar/lockscreen clock timezone settings to `language.json` and
    /// immediately push `DaemonRequest::SetClockTimezone` to `selandia-shell`.
    pub fn persist_and_broadcast_clock_timezone(
        &self,
        sync_with_system: bool,
        timezone: Option<String>,
    ) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        self.tokio_rt.spawn(async move {
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.clock_sync_system_tz = sync_with_system;
            if let Some(ref tz) = timezone
                && !tz.trim().is_empty()
            {
                lang_cfg.clock_timezone = tz.trim().to_string();
            }
            let _ = lang_cfg.save_to(&lang_path);

            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(
                    &sock,
                    DaemonRequest::SetClockTimezone {
                        sync_with_system,
                        timezone: if sync_with_system { None } else { timezone },
                    },
                ),
            )
            .await;
        });
    }

    /// Switch the OS system timezone via `org.freedesktop.timedate1` (interactive Polkit prompt)
    /// and notify `selandia-shell` to refresh its clock if synced with system timezone.
    pub fn apply_system_timezone_async<F>(
        &self,
        target_tz: String,
        clock_sync_system_tz: bool,
        clock_tz: Option<String>,
        on_done: F,
    ) where
        F: FnOnce(Result<String, String>) + 'static,
    {
        if self.read_only_mode {
            on_done(Err("read-only mode".to_string()));
            return;
        }
        let sock = self.socket_path.clone();
        self.spawn_on_main(
            async move {
                set_system_timezone(&target_tz)
                    .await
                    .map_err(|e| e.to_string())?;
                let live_tz = read_system_timezone();
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    IpcClient::send_oneshot(
                        &sock,
                        DaemonRequest::SetClockTimezone {
                            sync_with_system: clock_sync_system_tz,
                            timezone: if clock_sync_system_tz { None } else { clock_tz },
                        },
                    ),
                )
                .await;
                Ok(live_tz)
            },
            on_done,
        );
    }
}

pub fn write_json_atomic<T: serde::Serialize>(path: &Path, val: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(val).map_err(std::io::Error::other)?;
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn resolve_best_niri_config_path() -> PathBuf {
    let default_cfg = default_niri_config_path();
    if default_cfg.is_file() {
        return default_cfg;
    }
    let repo_cfg = PathBuf::from("niri/config.kdl");
    if repo_cfg.is_file() {
        return repo_cfg;
    }
    default_cfg
}

fn build_fast_seed_wallpaper_library(
    wp_state: &WallpaperStateFile,
    user_state: &UserDesktopState,
) -> WallpaperLibrarySnapshot {
    let mut items = Vec::new();
    let mut candidates = Vec::new();
    if let Some(active) = user_state.wallpaper.resolved_static_backdrop() {
        candidates.push(active);
    }
    let local_dir = selandia_sys::default_local_wallpapers_dir();
    if local_dir.is_dir()
        && let Ok(rd) = fs::read_dir(&local_dir)
    {
        let mut list: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        list.sort();
        for p in list.into_iter().take(6) {
            candidates.push(p);
        }
    }

    let mut seen = std::collections::HashSet::new();
    for (idx, path) in candidates.into_iter().enumerate() {
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            continue;
        }
        let key = path.to_string_lossy().into_owned();
        if !seen.insert(key.clone()) {
            continue;
        }
        let size = fs::metadata(&path).map_or(0, |m| m.len());
        if size < 4096 {
            continue;
        }
        let fav = wp_state.is_favorite(&key);
        items.push(WallpaperItem {
            id: format!("seed-{idx:02}"),
            workshop_id: None,
            title: String::new(),
            kind: WallpaperKind::Image,
            source: WallpaperSource::Local,
            canonical_key: key,
            project_dir: None,
            media_path: path.clone(),
            preview_path: Some(path),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".to_string(),
            favorite: fav,
            file_size_bytes: size,
            modified_unix_secs: 0,
        });
    }

    WallpaperLibrarySnapshot {
        items,
        assets_dir: None,
        backends: selandia_sys::WallpaperBackendsInstalled::detect(),
        scanned_roots: Vec::new(),
        truncated: false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn hydrate_all_domains_async(
    mut data: StudioInitialData,
    socket_path: &Path,
    niri: Option<&NiriClient>,
    audio: &AudioController,
    brightness: &BrightnessController,
    hw_monitor: &Arc<Mutex<HardwareMonitor>>,
    proc_sampler: &Arc<Mutex<ProcessSampler>>,
    niri_root_config: &Path,
    snapshot_mgr: &NiriSnapshotManager,
) -> StudioInitialData {
    let base_snap = data.shell_snapshot.clone();
    let ipc_fut = async move {
        let mut online = false;
        let mut pid = None;
        let mut snap = base_snap;

        if let Ok(Ok(mut client)) = tokio::time::timeout(
            Duration::from_millis(200),
            IpcClient::connect(socket_path),
        )
        .await
        {
            if let Ok(Ok(DaemonResponse::Pong { pid: p, .. })) =
                tokio::time::timeout(Duration::from_millis(180), client.call(DaemonRequest::Ping))
                    .await
            {
                online = true;
                pid = Some(p);
            }
            if let Ok(Ok(DaemonResponse::StateSnapshot(s))) = tokio::time::timeout(
                Duration::from_millis(200),
                client.call(DaemonRequest::GetStateSnapshot),
            )
            .await
            {
                online = true;
                pid = Some(s.daemon_pid);
                snap = *s;
            }
        }
        (online, pid, snap)
    };

    let niri_fut = async {
        let Some(client) = niri else {
            return (None, Vec::new());
        };
        let ver = tokio::time::timeout(Duration::from_millis(220), client.version())
            .await
            .ok()
            .and_then(Result::ok);
        let outputs_map: HashMap<String, NiriOutput> =
            tokio::time::timeout(Duration::from_millis(220), client.outputs())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        let mut outputs: Vec<NiriOutput> = outputs_map.into_values().collect();
        outputs.sort_by(|a, b| a.name.cmp(&b.name));
        (ver, outputs)
    };

    let audio_fut = async {
        tokio::time::timeout(Duration::from_millis(400), audio.refresh_snapshot())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };

    let net_fut = async {
        let Ok(Ok(nm)) = tokio::time::timeout(
            Duration::from_millis(320),
            NetworkManagerClient::connect_system(),
        )
        .await
        else {
            return (None, Vec::new());
        };
        let status = tokio::time::timeout(Duration::from_millis(320), nm.status())
            .await
            .ok()
            .and_then(Result::ok);
        let aps = if status.as_ref().is_some_and(|s| s.wifi_enabled) {
            tokio::time::timeout(Duration::from_millis(320), nm.list_access_points())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        (status, aps)
    };

    let bt_fut = async {
        let Ok(Ok(bz)) =
            tokio::time::timeout(Duration::from_millis(320), BluezClient::connect_system()).await
        else {
            return BluetoothSnapshot::default();
        };
        tokio::time::timeout(Duration::from_millis(320), bz.snapshot())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };

    let ppd_fut = async {
        let Ok(Ok(ppd)) = tokio::time::timeout(
            Duration::from_millis(220),
            PowerProfilesClient::connect_system(),
        )
        .await
        else {
            return None;
        };
        tokio::time::timeout(Duration::from_millis(220), ppd.active_profile())
            .await
            .ok()
            .and_then(Result::ok)
    };

    let hw_clone = Arc::clone(hw_monitor);
    let proc_clone = Arc::clone(proc_sampler);
    let hw_proc_fut = async move {
        tokio::time::sleep(Duration::from_millis(55)).await;
        tokio::task::spawn_blocking(move || {
            let telem = hw_clone
                .lock()
                .ok()
                .and_then(|mut guard| guard.sample().ok());
            let top_cpu = proc_clone
                .lock()
                .ok()
                .map(|mut s| s.sample_top_processes(10).0)
                .unwrap_or_default();
            (telem, top_cpu)
        })
        .await
        .unwrap_or((None, Vec::new()))
    };

    let sysops_fut = async {
        let storage_f = tokio::time::timeout(Duration::from_millis(450), probe_storage_overview());
        let remote_f =
            tokio::time::timeout(Duration::from_millis(400), probe_remote_and_security());
        let scx_f = tokio::time::timeout(Duration::from_millis(300), probe_scx_and_gamemode());
        let pkgs_f =
            tokio::time::timeout(Duration::from_millis(450), probe_arch_packages(false));
        let virt_f =
            tokio::time::timeout(Duration::from_millis(400), probe_containers_and_virt());
        let def_apps_f =
            tokio::time::timeout(Duration::from_millis(400), query_default_apps());
        let svcs_f =
            tokio::time::timeout(Duration::from_millis(450), list_systemd_services(true, None));
        let log_filter = selandia_sys::JournalLogFilter {
            user_scope: true,
            unit: None,
            max_priority: Some(6),
            keyword: String::new(),
            limit: 60,
        };
        let logs_f = tokio::time::timeout(
            Duration::from_millis(450),
            query_journalctl_logs(&log_filter),
        );
        let tess_f = tokio::time::timeout(
            Duration::from_millis(300),
            selandia_sys::list_installed_tesseract_langs(),
        );

        tokio::join!(
            storage_f, remote_f, scx_f, pkgs_f, virt_f, def_apps_f, svcs_f, logs_f, tess_f
        )
    };

    let niri_dir = niri_root_config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let audit_dir = niri_dir.clone();
    let audit_fut = async move {
        tokio::time::timeout(
            Duration::from_millis(600),
            run_seven_layer_health_audit(&audit_dir),
        )
        .await
        .ok()
    };

    let wp_state_clone = data.wallpaper_state.clone();
    let seed_wp = data.wallpaper_library.clone();
    let snap_mgr_c = snapshot_mgr.clone();
    let fs_fut = tokio::task::spawn_blocking(move || {
        // Local wallpapers are strictly fixed to `~/Pictures/Wallpapers` (SHA-256 deduplicated);
        // Steam Workshop `431960` libraries are discovered alongside automatically.
        let mut wp_lib = scan_wallpaper_library(&wp_state_clone, &[]);
        if wp_lib.items.is_empty() {
            wp_lib = seed_wp;
        }
        let desktop_apps = scan_desktop_apps();
        let caches = inspect_user_caches();
        let snaps = snap_mgr_c.list_snapshots().unwrap_or_default();
        (wp_lib, desktop_apps, caches, snaps)
    });

    let (
        (daemon_online, daemon_pid, shell_snapshot),
        (niri_version, niri_outputs),
        audio_snapshot,
        (network_status, wifi_aps),
        bluetooth,
        ppd_profile,
        (telemetry, top_cpu_procs),
        (storage_r, remote_r, scx_r, pkgs_r, virt_r, def_apps_r, svcs_r, logs_r, tess_r),
        health_audit,
        fs_res,
    ) = tokio::join!(
        ipc_fut,
        niri_fut,
        audio_fut,
        net_fut,
        bt_fut,
        ppd_fut,
        hw_proc_fut,
        sysops_fut,
        audit_fut,
        fs_fut,
    );

    data.daemon_online = daemon_online;
    data.daemon_pid = daemon_pid;
    data.shell_snapshot = shell_snapshot;
    data.niri_version = niri_version;
    data.niri_outputs = niri_outputs;
    data.brightness_percent = brightness.get_percent();
    data.audio_snapshot = audio_snapshot;
    data.network_status = network_status;
    data.wifi_aps = wifi_aps;
    data.bluetooth = bluetooth;
    data.ppd_profile = ppd_profile;
    data.telemetry = telemetry;
    data.top_cpu_procs = top_cpu_procs;

    if let Ok(st) = storage_r {
        data.storage_overview = st;
    }
    if let Ok(rem) = remote_r {
        data.remote_security = rem;
    }
    if let Ok(scx) = scx_r {
        data.gaming_sched = scx;
    }
    if let Ok(pkgs) = pkgs_r {
        data.arch_packages = pkgs;
    }
    if let Ok(virt) = virt_r {
        data.containers_virt = virt;
    }
    if let Ok(def_apps) = def_apps_r {
        data.default_apps = def_apps;
    }
    if let Ok(Ok(svcs)) = svcs_r {
        data.systemd_services = svcs;
    }
    if let Ok(Ok(logs)) = logs_r {
        data.journal_logs = logs;
    }
    if let Ok(Ok(langs)) = tess_r
        && !langs.is_empty()
    {
        data.tesseract_langs = langs;
    }
    data.health_audit = health_audit;

    if let Ok((wp_lib, apps, caches, snaps)) = fs_res {
        data.wallpaper_library = wp_lib;
        data.desktop_apps = apps;
        data.cache_inspection = caches;
        data.snapshots = snaps;
    }

    data
}
