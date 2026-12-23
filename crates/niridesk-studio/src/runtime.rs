//! Shared Tokio <-> GLib async bridge, `<10ms` fast baseline state loader, async background
//! system hydrator, 9-app theme persister, and `niridesk-shell.sock` IPC dispatcher.

use std::cell::RefCell;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static JSON_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE,
    MAX_FONT_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_OPACITY_OVERRIDE, ResolvedTheme, Rgb, StageUiResidencePolicy,
    ThemeTargetPaths, UiGtkRendererPreference, default_preset, find_preset,
    parse_dynamic_preset_id, resolve_dynamic_theme_pair, resolve_opacity_override,
    solve_dynamic_theme_tuned, write_cross_app_themes_pair,
};
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, DockEdge, IpcClient, RailStyle, ShellStateSnapshot, UiLocale,
    default_socket_path,
};
use niridesk_sys::{
    AppearanceConfigFile, ArchPackageReport, AspectCategory, AudioController, AudioSnapshot,
    BluetoothSnapshot, BluezClient, BrightnessController, ConfigFilesManager, ConfigSnapshotMeta,
    ContainerVirtReport, CpuTopologyInfo, DefaultAppRole, DesktopAppEntry, DesktopSettingsKdl,
    GamingSchedulerStatus, GpuLaunchMode, HardwareMonitor, InputSettingsKdl, JournalLogEntry,
    LanguageConfigFile, MangoHudPosition, MangoHudPreset, MangoHudStatus, NetworkManagerClient,
    NetworkStatus, NiriClient, NiriKeybind, NiriOutput, NiriSnapshotManager, NotificationRule,
    NotificationRuleEngine, PerfOrchestrator, PerfPolicyConfig, PickedColorSwatch,
    PowerProfilesClient, ProcessEntry, ProcessSampler, RemoteSecurityReport,
    ScreenRecorderController, StorageOverview, SystemHealthAuditReport, SystemTelemetrySnapshot,
    SystemdServiceInfo, UserCacheInspection, UserDesktopState, WallpaperBackendController,
    WallpaperItem, WallpaperKind, WallpaperLibrarySnapshot, WallpaperResolution, WallpaperSource,
    WallpaperStateFile, WifiAccessPoint, default_color_swatches_json_path,
    default_mangohud_config_path, default_niri_config_path, detect_cpu_topology,
    detect_optional_tools, inspect_user_caches, list_available_timezones, list_systemd_services,
    load_cpu_affinity_prefs, load_gpu_app_routing_prefs, load_swatches_json,
    load_user_desktop_state, parse_niri_keybinds, probe_arch_packages, probe_containers_and_virt,
    probe_mangohud_status, probe_remote_and_security, probe_scx_and_gamemode,
    probe_storage_overview, query_default_apps, query_journalctl_logs, read_system_timezone,
    run_seven_layer_health_audit, scan_desktop_apps, scan_wallpaper_library, set_system_timezone,
    state_root_dir,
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
    pub rail_style: RailStyle,
    pub rail_show_telemetry: bool,
    pub locale: UiLocale,
    pub opacity_override: Option<f32>,
    pub font_scale: f32,
    pub output_scale: f64,
    pub ui_font_override: Option<String>,
    pub mono_font_override: Option<String>,
    pub mono_size_override: Option<f32>,
    pub dynamic_palette_active: bool,
    pub wallpaper_seed: Option<String>,
    pub dynamic_variant: DynamicVariant,
    pub dynamic_seeds: Vec<String>,
    pub optical_frost_ring: Option<bool>,
    pub hue_nudge_deg: Option<f32>,
    pub chroma_scale: Option<f32>,
    pub stage_ui_residence: StageUiResidencePolicy,
    pub ui_gtk_renderer: UiGtkRendererPreference,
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
        // Honor explicit `custom_opacity` AND genuine non-default legacy `opacity` values while
        // ignoring historical `0.95` / `1.0` defaults so frosted presets stay translucent.
        let opacity_override =
            resolve_opacity_override(app_file.opacity as f32, app_file.custom_opacity);
        let font_scale = app_file
            .font_scale
            .clamp(MIN_FONT_SCALE, MAX_FONT_SCALE);
        let locale = UiLocale::try_from_code(&lang_file.ui_language)
            .or_else(|| UiLocale::try_from_code(&state.language.ui_language))
            .unwrap_or_else(UiLocale::from_env);

        let parsed_dyn = parse_dynamic_preset_id(&app_file.preset);
        let dynamic_palette_active = app_file.dynamic_palette_active || parsed_dyn.is_some();
        let dynamic_variant = app_file
            .dynamic_variant
            .as_deref()
            .and_then(DynamicVariant::from_slug)
            .or_else(|| parsed_dyn.map(|(v, _)| v))
            .unwrap_or(DynamicVariant::TonalSpot);
        let wallpaper_seed = app_file
            .wallpaper_seed
            .as_deref()
            .and_then(|s| Rgb::from_hex(s).ok())
            .or_else(|| parsed_dyn.map(|(_, c)| c))
            .map(|c| c.to_hex());
        let dynamic_seeds = if !app_file.dynamic_seeds.is_empty() {
            app_file.dynamic_seeds.clone()
        } else {
            state.appearance.dynamic_seeds.clone()
        };
        let optical_frost_ring = app_file.optical_frost_ring;
        let hue_nudge_deg = app_file
            .hue_nudge_deg
            .or(state.appearance.hue_nudge_deg)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_HUE_NUDGE_DEG as f32, MAX_HUE_NUDGE_DEG as f32));
        let chroma_scale = app_file
            .chroma_scale
            .or(state.appearance.chroma_scale)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_CHROMA_SCALE as f32, MAX_CHROMA_SCALE as f32));

        let ui_font_ov = (!app_file.font.trim().is_empty() && app_file.font != "Noto Sans CJK SC")
            .then(|| app_file.font.trim().to_string());
        let mono_font_ov = (!app_file.mono_font.trim().is_empty()
            && app_file.mono_font != "JetBrainsMono Nerd Font")
            .then(|| app_file.mono_font.trim().to_string());
        let mono_sz_ov = ((app_file.mono_size - 11.5).abs() > 0.05
            && app_file.mono_size.is_finite()
            && (6.0..=48.0).contains(&app_file.mono_size))
        .then_some(app_file.mono_size as f32);

        let mut cfg = Self {
            preset_id: preset.id.to_string(),
            mode,
            eye_care,
            corner_override,
            reduced_motion,
            rail_edge: app_file.rail_edge,
            rail_style: app_file.rail_style,
            rail_show_telemetry: app_file.rail_show_telemetry,
            locale,
            opacity_override,
            font_scale,
            output_scale: if scale.is_finite() && (0.5..=4.0).contains(&scale) {
                scale
            } else {
                1.25
            },
            ui_font_override: ui_font_ov,
            mono_font_override: mono_font_ov,
            mono_size_override: mono_sz_ov,
            dynamic_palette_active,
            wallpaper_seed,
            dynamic_variant,
            dynamic_seeds,
            optical_frost_ring,
            hue_nudge_deg,
            chroma_scale,
            stage_ui_residence: StageUiResidencePolicy::from_slug(&app_file.stage_ui_residence)
                .unwrap_or_default(),
            ui_gtk_renderer: UiGtkRendererPreference::from_slug(&app_file.ui_gtk_renderer)
                .unwrap_or_default(),
            resolved: preset
                .resolve(mode, eye_care, reduced_motion)
                .with_icon_theme(app_file.icon_theme.clone()),
        };
        cfg.recompute();
        cfg
    }

    /// Update stored UI font override and recompute `self.resolved` (so clearing to `None`
    /// or the default family restores the active preset's font defaults immediately).
    pub fn set_ui_font_override(&mut self, family: Option<String>) {
        self.ui_font_override = family.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty() && trimmed != "Noto Sans CJK SC").then(|| trimmed.to_string())
        });
        self.recompute();
    }

    /// Update stored monospace font/size override and recompute `self.resolved` (so clearing
    /// to `None` or preset defaults restores the active preset's mono family/size immediately).
    pub fn set_mono_font_override(&mut self, family: Option<String>, size_pt: Option<f32>) {
        self.mono_font_override = family.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty() && trimmed != "JetBrainsMono Nerd Font")
                .then(|| trimmed.to_string())
        });
        self.mono_size_override = size_pt
            .filter(|v| v.is_finite() && (6.0..=48.0).contains(v) && (*v - 11.5).abs() > 0.05);
        self.recompute();
    }

    /// Return whether Optical Neutral Frost Ring is effectively active (defaults ON in dynamic
    /// mode, OFF in static preset mode unless explicitly toggled by the user).
    pub fn effective_optical_frost_ring(&self) -> bool {
        self.optical_frost_ring
            .unwrap_or(self.dynamic_palette_active)
    }

    /// Return the active dynamic seed color (`wallpaper_seed` -> first extracted seed -> default).
    pub fn effective_seed_rgb(&self) -> Rgb {
        self.wallpaper_seed
            .as_deref()
            .and_then(|s| Rgb::from_hex(s).ok())
            .or_else(|| {
                self.dynamic_seeds
                    .first()
                    .and_then(|s| Rgb::from_hex(s).ok())
            })
            .unwrap_or_else(|| Rgb::hex("#39c5bb"))
    }

    /// Compute both `(dark_theme, light_theme)` so cross-app writes never fall back to a default preset.
    pub fn resolve_theme_pair(&self) -> (ResolvedTheme, ResolvedTheme) {
        let preset = find_preset(&self.preset_id).unwrap_or_else(default_preset);
        let clamped_opacity = self
            .opacity_override
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        let clamped_scale = self.font_scale.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE);
        let eff_frost = self.effective_optical_frost_ring();
        let prev_icon = self.resolved.icon_theme_override.clone();

        let (mut dark_theme, mut light_theme) = if self.dynamic_palette_active {
            let nudge = self
                .hue_nudge_deg
                .filter(|v| v.is_finite())
                .map_or(0.0, |v| f64::from(v).clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG));
            let c_scale = self
                .chroma_scale
                .filter(|v| v.is_finite())
                .map_or(1.0, |v| f64::from(v).clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE));
            if nudge.abs() < 1e-6 && (c_scale - 1.0).abs() < 1e-6 {
                resolve_dynamic_theme_pair(&DynamicThemeRequest {
                    seed: self.effective_seed_rgb(),
                    variant: self.dynamic_variant,
                    mode: self.mode,
                    eye_care: self.eye_care,
                    corner_profile: self.corner_override.unwrap_or(preset.corner_profile),
                    reduced_motion: self.reduced_motion,
                    opacity_override: clamped_opacity,
                    font_scale: Some(clamped_scale),
                    optical_frost_ring: eff_frost,
                })
            } else {
                let corner = self.corner_override.unwrap_or(preset.corner_profile);
                let apply_meta = |mut t: ResolvedTheme| -> ResolvedTheme {
                    t.eye_care = self.eye_care;
                    t.reduced_motion = self.reduced_motion;
                    t.opacity_override = clamped_opacity;
                    t.font_scale = clamped_scale;
                    t.base_size_px =
                        ((preset.typography.base_size_px * clamped_scale) * 10.0).round() / 10.0;
                    t.mono_size_pt =
                        ((preset.typography.mono_size_pt * clamped_scale) * 10.0).round() / 10.0;
                    t
                };
                (
                    apply_meta(solve_dynamic_theme_tuned(
                        self.effective_seed_rgb(),
                        self.dynamic_variant,
                        ColorMode::Dark,
                        self.eye_care,
                        corner,
                        nudge,
                        c_scale,
                        eff_frost,
                    )),
                    apply_meta(solve_dynamic_theme_tuned(
                        self.effective_seed_rgb(),
                        self.dynamic_variant,
                        ColorMode::Light,
                        self.eye_care,
                        corner,
                        nudge,
                        c_scale,
                        eff_frost,
                    )),
                )
            }
        } else {
            let mut dt = preset
                .resolve_with_overrides(
                    ColorMode::Dark,
                    self.eye_care,
                    self.reduced_motion,
                    clamped_opacity,
                    Some(clamped_scale),
                )
                .with_optical_frost_ring(eff_frost);
            let mut lt = preset
                .resolve_with_overrides(
                    ColorMode::Light,
                    self.eye_care,
                    self.reduced_motion,
                    clamped_opacity,
                    Some(clamped_scale),
                )
                .with_optical_frost_ring(eff_frost);
            if let Some(override_profile) = self.corner_override {
                dt = dt.with_corner_profile(override_profile);
                lt = lt.with_corner_profile(override_profile);
            }
            (dt, lt)
        };

        dark_theme = dark_theme
            .with_icon_theme(prev_icon.clone())
            .with_font_overrides(
                self.ui_font_override.as_deref(),
                self.mono_font_override.as_deref(),
                self.mono_size_override,
            );
        light_theme = light_theme.with_icon_theme(prev_icon).with_font_overrides(
            self.ui_font_override.as_deref(),
            self.mono_font_override.as_deref(),
            self.mono_size_override,
        );
        (dark_theme, light_theme)
    }

    pub fn recompute(&mut self) {
        let preset = find_preset(&self.preset_id).unwrap_or_else(default_preset);
        self.opacity_override = self
            .opacity_override
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        self.font_scale = self.font_scale.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE);
        self.preset_id = preset.id.to_string();
        let (dark_theme, light_theme) = self.resolve_theme_pair();
        self.resolved = if self.mode.is_dark() {
            dark_theme
        } else {
            light_theme
        };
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
            reduced_motion: Some(self.reduced_motion),
            clear_opacity_override: self.opacity_override.is_none(),
            dynamic_palette: Some(self.dynamic_palette_active),
            wallpaper_seed: self.dynamic_palette_active.then(|| self.effective_seed_rgb().to_hex()),
            dynamic_variant: Some(self.dynamic_variant.as_str().to_string()),
            optical_frost_ring: self.optical_frost_ring,
            hue_nudge_deg: self
                .hue_nudge_deg
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(MIN_HUE_NUDGE_DEG as f32, MAX_HUE_NUDGE_DEG as f32)),
            chroma_scale: self
                .chroma_scale
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(MIN_CHROMA_SCALE as f32, MAX_CHROMA_SCALE as f32)),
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

fn evaluate_eco_targets(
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

fn resolve_xdg_theme_targets() -> Option<ThemeTargetPaths> {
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

impl StudioRuntime {
    /// Non-blocking `<10ms` initialization for instant single-press `<60ms` window presentation!
    /// Performs zero subprocess invocations and zero network/D-Bus awaits on the UI thread.
    pub fn initialize_fast(read_only_mode: bool) -> (Self, StudioInitialData) {
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(3)
                .enable_all()
                .thread_name("niridesk-studio-io")
                .build()
                .expect("build tokio runtime for niridesk-studio"),
        );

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

    /// Persist all 9 cross-ecosystem application themes, save `appearance.json`,
    /// and notify `niridesk-shell` via full `DaemonRequest::ReloadTheme`.
    pub fn persist_and_broadcast_theme(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let (dark_theme, light_theme) = cfg.resolve_theme_pair();
        let preset_id = cfg.preset_id.clone();
        let dark = cfg.mode.is_dark();
        let eye_care = cfg.eye_care.as_str().to_string();
        let corner_profile = cfg.corner_override.map(|p| p.as_str().to_string());
        let reduced_motion = cfg.reduced_motion;
        let rail_edge = cfg.rail_edge;
        let rail_style = cfg.rail_style;
        let rail_show_telemetry = cfg.rail_show_telemetry;
        let custom_opacity = cfg.opacity_override.is_some();
        let opacity = cfg
            .opacity_override
            .unwrap_or(cfg.resolved.elevation.studio_opacity);
        let font_scale = cfg.font_scale;
        let dynamic_palette_active = cfg.dynamic_palette_active;
        let wallpaper_seed = cfg.wallpaper_seed.clone();
        let dynamic_variant = Some(cfg.dynamic_variant.as_str().to_string());
        let dynamic_seeds = cfg.dynamic_seeds.clone();
        let optical_frost_ring = cfg.optical_frost_ring;
        let hue_nudge_deg = cfg.hue_nudge_deg;
        let chroma_scale = cfg.chroma_scale;
        let scale = cfg.output_scale;
        let reload_req = cfg.build_reload_theme_request();
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);

        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            if let Some(targets) = resolve_xdg_theme_targets()
                && let Err(err) =
                    write_cross_app_themes_pair(&dark_theme, &light_theme, dark, &targets, scale)
            {
                tracing::warn!(?err, "failed writing 9-app cross-ecosystem themes");
            }

            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.preset = preset_id;
            app_cfg.color_mode = if dark { "dark".into() } else { "light".into() };
            app_cfg.eye_care = eye_care;
            app_cfg.corner_profile = corner_profile;
            app_cfg.reduced_motion = reduced_motion;
            app_cfg.rail_edge = rail_edge;
            app_cfg.rail_style = rail_style;
            app_cfg.rail_show_telemetry = rail_show_telemetry;
            app_cfg.opacity = f64::from(opacity);
            app_cfg.custom_opacity = Some(custom_opacity);
            app_cfg.font_scale = font_scale;
            app_cfg.dynamic_palette_active = dynamic_palette_active;
            app_cfg.wallpaper_colors = dynamic_palette_active;
            app_cfg.wallpaper_seed = wallpaper_seed;
            app_cfg.dynamic_variant = dynamic_variant;
            if !dynamic_seeds.is_empty() {
                app_cfg.dynamic_seeds = dynamic_seeds;
            }
            app_cfg.optical_frost_ring = optical_frost_ring;
            app_cfg.hue_nudge_deg = hue_nudge_deg;
            app_cfg.chroma_scale = chroma_scale;
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving appearance.json");
            }

            match tokio::time::timeout(
                Duration::from_millis(600),
                IpcClient::send_oneshot(&sock, reload_req),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => tracing::debug!(?err, "ReloadTheme IPC failed"),
                Err(_) => tracing::debug!("ReloadTheme IPC timed out"),
            }
            if let Ok(niri) = NiriClient::from_env()
                && let Err(err) = niri
                    .action(niridesk_sys::NiriAction::LoadConfigFile { path: None })
                    .await
            {
                tracing::debug!(?err, "niri LoadConfigFile after theme sync failed");
            }
        });
    }

    /// Probe existing 9-ecosystem target status asynchronously without mutating files.
    pub(crate) async fn probe_eco_targets_async() -> Vec<(&'static str, EcoSyncState)> {
        tokio::task::spawn_blocking(|| {
            resolve_xdg_theme_targets()
                .map(|t| evaluate_eco_targets(&t, None))
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }

    /// Probe existing 9-ecosystem target status asynchronously without mutating files.
    pub fn probe_eco_target_statuses<F>(&self, on_done: F)
    where
        F: FnOnce(Vec<(&'static str, EcoSyncState)>) + 'static,
    {
        self.spawn_on_main(Self::probe_eco_targets_async(), on_done);
    }

    /// Explicitly write all 9-ecosystem theme targets, save `appearance.json`, notify shell,
    /// and return per-target sync status for interactive feedback.
    pub fn sync_cross_app_themes_with_status<F>(&self, cfg: &ActiveThemeConfig, on_done: F)
    where
        F: FnOnce(Vec<(&'static str, EcoSyncState)>) + 'static,
    {
        if self.read_only_mode {
            self.probe_eco_target_statuses(on_done);
            return;
        }
        let (dark_theme, light_theme) = cfg.resolve_theme_pair();
        let preset_id = cfg.preset_id.clone();
        let dark = cfg.mode.is_dark();
        let eye_care = cfg.eye_care.as_str().to_string();
        let corner_profile = cfg.corner_override.map(|p| p.as_str().to_string());
        let reduced_motion = cfg.reduced_motion;
        let rail_edge = cfg.rail_edge;
        let rail_style = cfg.rail_style;
        let rail_show_telemetry = cfg.rail_show_telemetry;
        let custom_opacity = cfg.opacity_override.is_some();
        let opacity = cfg
            .opacity_override
            .unwrap_or(cfg.resolved.elevation.studio_opacity);
        let font_scale = cfg.font_scale;
        let dynamic_palette_active = cfg.dynamic_palette_active;
        let wallpaper_seed = cfg.wallpaper_seed.clone();
        let dynamic_variant = Some(cfg.dynamic_variant.as_str().to_string());
        let dynamic_seeds = cfg.dynamic_seeds.clone();
        let optical_frost_ring = cfg.optical_frost_ring;
        let hue_nudge_deg = cfg.hue_nudge_deg;
        let chroma_scale = cfg.chroma_scale;
        let scale = cfg.output_scale;
        let reload_req = cfg.build_reload_theme_request();
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);

        self.spawn_on_main(
            async move {
                let _guard = write_lock.lock().await;
                let results = tokio::task::spawn_blocking(move || {
                    let Some(targets) = resolve_xdg_theme_targets() else {
                        return Vec::new();
                    };
                    let write_err = write_cross_app_themes_pair(
                        &dark_theme,
                        &light_theme,
                        dark,
                        &targets,
                        scale,
                    )
                    .err()
                    .map(|e| e.to_string());

                    let app_path = AppearanceConfigFile::default_path();
                    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
                    app_cfg.preset = preset_id;
                    app_cfg.color_mode = if dark { "dark".into() } else { "light".into() };
                    app_cfg.eye_care = eye_care;
                    app_cfg.corner_profile = corner_profile;
                    app_cfg.reduced_motion = reduced_motion;
                    app_cfg.rail_edge = rail_edge;
                    app_cfg.rail_style = rail_style;
                    app_cfg.rail_show_telemetry = rail_show_telemetry;
                    app_cfg.opacity = f64::from(opacity);
                    app_cfg.custom_opacity = Some(custom_opacity);
                    app_cfg.font_scale = font_scale;
                    app_cfg.dynamic_palette_active = dynamic_palette_active;
                    app_cfg.wallpaper_colors = dynamic_palette_active;
                    app_cfg.wallpaper_seed = wallpaper_seed;
                    app_cfg.dynamic_variant = dynamic_variant;
                    if !dynamic_seeds.is_empty() {
                        app_cfg.dynamic_seeds = dynamic_seeds;
                    }
                    app_cfg.optical_frost_ring = optical_frost_ring;
                    app_cfg.hue_nudge_deg = hue_nudge_deg;
                    app_cfg.chroma_scale = chroma_scale;
                    if let Err(err) = app_cfg.save_to(&app_path) {
                        tracing::warn!(?err, path = %app_path.display(), "failed saving appearance.json");
                    }

                    evaluate_eco_targets(&targets, write_err.as_deref())
                })
                .await
                .unwrap_or_default();

                let _ = tokio::time::timeout(
                    Duration::from_millis(600),
                    IpcClient::send_oneshot(&sock, reload_req),
                )
                .await;
                if let Ok(niri) = NiriClient::from_env() {
                    let _ = niri
                        .action(niridesk_sys::NiriAction::LoadConfigFile { path: None })
                        .await;
                }

                results
            },
            on_done,
        );
    }

    /// Persist 4-way `DockEdge` to `appearance.json` and dispatch `DaemonRequest::SetDockEdge`
    /// sequentially under `theme_write_lock` (avoiding concurrent dual-write races).
    pub fn persist_and_broadcast_dock_edge(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let edge = cfg.rail_edge;
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.rail_edge = edge;
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving rail_edge");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, DaemonRequest::SetDockEdge { edge }),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetDockEdge IPC failed");
            }
        });
    }

    /// Persist `RailStyle` + independent telemetry island toggle to `appearance.json` and immediately
    /// dispatch `DaemonRequest::SetRailStyle` to `niridesk-shell` for live 5-island reflow.
    pub fn persist_and_broadcast_rail_style(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let style = cfg.rail_style;
        let show_telemetry = cfg.rail_show_telemetry;
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.rail_style = style;
            app_cfg.rail_show_telemetry = show_telemetry;
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving rail_style");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(
                    &sock,
                    DaemonRequest::SetRailStyle {
                        style,
                        show_telemetry: Some(show_telemetry),
                    },
                ),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetRailStyle IPC failed");
            }
        });
    }

    /// Persist `StageUiResidencePolicy` & `UiGtkRendererPreference` to `appearance.json` and
    /// trigger an explicit live `ReloadTheme` on `niridesk-shell` so residence policy applies
    /// immediately (while renderer backend changes persist cleanly for the next shell restart).
    pub fn persist_stage_policy_and_reload(
        &self,
        residence: StageUiResidencePolicy,
        renderer: UiGtkRendererPreference,
    ) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.stage_ui_residence = residence.as_str().to_string();
            app_cfg.ui_gtk_renderer = renderer.as_str().to_string();
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving stage policy");
            }
            let reload_req = DaemonRequest::ReloadTheme {
                preset: None,
                dark: None,
                eye_care: None,
                corner_profile: None,
                rail_edge: None,
                locale: None,
                opacity_override: None,
                font_scale: None,
                reduced_motion: None,
                clear_opacity_override: false,
                dynamic_palette: None,
                wallpaper_seed: None,
                dynamic_variant: None,
                optical_frost_ring: None,
                hue_nudge_deg: None,
                chroma_scale: None,
            };
            let _ = tokio::time::timeout(
                Duration::from_millis(600),
                IpcClient::send_oneshot(&sock, reload_req),
            )
            .await;
        });
    }

    /// Persist `UiLocale` to `language.json` and send `DaemonRequest::SetLocale` serialized under
    /// `theme_write_lock` (avoiding concurrent dual-spawn writes against `appearance.json`).
    pub fn persist_and_broadcast_locale(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let locale = cfg.locale;
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.ui_language = locale.as_code().to_string();
            if let Err(err) = lang_cfg.save_to(&lang_path) {
                tracing::warn!(?err, path = %lang_path.display(), "failed saving ui_language");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, DaemonRequest::SetLocale { locale }),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetLocale IPC failed");
            }
        });
    }

    /// Persist status-bar/calendar/lockscreen clock timezone settings to `language.json` and
    /// immediately push `DaemonRequest::SetClockTimezone` to `niridesk-shell`.
    pub fn persist_and_broadcast_clock_timezone(
        &self,
        sync_with_system: bool,
        timezone: Option<String>,
    ) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.clock_sync_system_tz = sync_with_system;
            if let Some(ref tz) = timezone
                && !tz.trim().is_empty()
            {
                lang_cfg.clock_timezone = tz.trim().to_string();
            }
            if let Err(err) = lang_cfg.save_to(&lang_path) {
                tracing::warn!(?err, path = %lang_path.display(), "failed saving clock timezone");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(
                    &sock,
                    DaemonRequest::SetClockTimezone {
                        sync_with_system,
                        timezone: if sync_with_system { None } else { timezone },
                    },
                ),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetClockTimezone IPC failed");
            }
        });
    }

    /// Switch the OS system timezone via `org.freedesktop.timedate1` (interactive Polkit prompt)
    /// and notify `niridesk-shell` to refresh its clock if synced with system timezone.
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
            let loc = self.theme_state.borrow().locale;
            let msg = match loc {
                UiLocale::ZhCn => "预览模式：已跳过系统时区变更。",
                UiLocale::EnUs => "Preview mode: skipped system timezone change.",
            };
            on_done(Err(msg.to_string()));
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
    use std::io::Write;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent directory")
    })?;
    fs::create_dir_all(parent)?;
    // Refuse replacing a symlink target directly in state directories so redirects can't
    // trick atomic writes into overwriting unrelated files.
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refusing to write JSON over symlink: {}", path.display()),
        ));
    }
    let seq = JSON_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp = parent.join(format!(".{fname}.tmp-{}-{seq}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(val).map_err(std::io::Error::other)?;
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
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
    let mut candidates = Vec::with_capacity(1);
    if let Some(active) = user_state.wallpaper.resolved_static_backdrop() {
        candidates.push(active);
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
        backends: niridesk_sys::WallpaperBackendsInstalled::default(),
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
    hw_monitor: &Arc<Mutex<Option<HardwareMonitor>>>,
    proc_sampler: &Arc<Mutex<Option<ProcessSampler>>>,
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
            return (None, Vec::new(), None);
        };
        let ver = tokio::time::timeout(Duration::from_millis(450), client.version())
            .await
            .ok()
            .and_then(Result::ok);
        let outputs_map: HashMap<String, NiriOutput> =
            tokio::time::timeout(Duration::from_millis(450), client.outputs())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        let workspaces =
            tokio::time::timeout(Duration::from_millis(450), client.workspaces())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        let focused_name = workspaces
            .iter()
            .find(|ws| ws.is_focused)
            .or_else(|| workspaces.iter().find(|ws| ws.is_active))
            .and_then(|ws| ws.output.clone());
        let mut outputs: Vec<NiriOutput> = outputs_map.into_values().collect();
        outputs.sort_by(|a, b| {
            let af = focused_name.as_deref() == Some(a.name.as_str());
            let bf = focused_name.as_deref() == Some(b.name.as_str());
            bf.cmp(&af)
                .then_with(|| b.logical.is_some().cmp(&a.logical.is_some()))
                .then_with(|| a.name.cmp(&b.name))
        });
        let primary_name = focused_name.or_else(|| outputs.first().map(|o| o.name.clone()));
        (ver, outputs, primary_name)
    };

    let audio_fut = async {
        tokio::time::timeout(Duration::from_millis(600), audio.refresh_snapshot())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };

    let net_fut = async {
        let Ok(Ok(nm)) = tokio::time::timeout(
            Duration::from_millis(600),
            NetworkManagerClient::connect_system(),
        )
        .await
        else {
            return (None, Vec::new());
        };
        let status = tokio::time::timeout(Duration::from_millis(600), nm.status())
            .await
            .ok()
            .and_then(Result::ok);
        let aps = if status.as_ref().is_some_and(|s| s.wifi_enabled) {
            tokio::time::timeout(Duration::from_millis(600), nm.list_access_points())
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
            tokio::time::timeout(Duration::from_millis(600), BluezClient::connect_system()).await
        else {
            return BluetoothSnapshot::default();
        };
        tokio::time::timeout(Duration::from_millis(600), bz.snapshot())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };

    let ppd_fut = async {
        let Ok(Ok(ppd)) = tokio::time::timeout(
            Duration::from_millis(450),
            PowerProfilesClient::connect_system(),
        )
        .await
        else {
            return None;
        };
        tokio::time::timeout(Duration::from_millis(450), ppd.active_profile())
            .await
            .ok()
            .and_then(Result::ok)
    };

    let hw_clone = Arc::clone(hw_monitor);
    let proc_clone = Arc::clone(proc_sampler);
    let hw_proc_fut = async move {
        tokio::time::sleep(Duration::from_millis(55)).await;
        tokio::task::spawn_blocking(move || {
            let telem = hw_clone.lock().ok().and_then(|mut guard| {
                guard
                    .get_or_insert_with(HardwareMonitor::new)
                    .sample()
                    .ok()
            });
            let all_procs = proc_clone
                .lock()
                .ok()
                .map(|mut s| {
                    s.get_or_insert_with(ProcessSampler::new)
                        .sample_all_processes()
                })
                .unwrap_or_default();
            (telem, all_procs)
        })
        .await
        .unwrap_or((None, Vec::new()))
    };

    let sysops_fut = async {
        let storage_f = tokio::time::timeout(Duration::from_millis(1200), probe_storage_overview());
        let remote_f =
            tokio::time::timeout(Duration::from_millis(1000), probe_remote_and_security());
        let scx_f = tokio::time::timeout(Duration::from_millis(900), probe_scx_and_gamemode());
        let pkgs_f =
            tokio::time::timeout(Duration::from_millis(2500), probe_arch_packages(false));
        let virt_f =
            tokio::time::timeout(Duration::from_millis(1000), probe_containers_and_virt());
        let def_apps_f =
            tokio::time::timeout(Duration::from_millis(1000), query_default_apps());
        let svcs_f =
            tokio::time::timeout(Duration::from_millis(1200), list_systemd_services(true, None));
        let log_filter = niridesk_sys::JournalLogFilter {
            user_scope: true,
            unit: None,
            max_priority: Some(6),
            keyword: String::new(),
            limit: 60,
        };
        let logs_f = tokio::time::timeout(
            Duration::from_millis(1200),
            query_journalctl_logs(&log_filter),
        );
        let tess_f = tokio::time::timeout(
            Duration::from_millis(900),
            niridesk_sys::list_installed_tesseract_langs(),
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
            Duration::from_millis(2500),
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
            let backends = wp_lib.backends;
            wp_lib = seed_wp;
            wp_lib.backends = backends;
        }
        let desktop_apps = scan_desktop_apps();
        let caches = inspect_user_caches();
        let snaps = snap_mgr_c.list_snapshots().unwrap_or_default();
        let swatches = load_swatches_json(&default_color_swatches_json_path());
        let notif_rules = NotificationRuleEngine::load(None, None).rules();
        let opt_tools = detect_optional_tools();
        let avail_tz = list_available_timezones();
        let hidraw_devs = niridesk_rgb::probe_hidraw_devices().unwrap_or_default();
        let mangohud = probe_mangohud_status();
        let cpu_topology = detect_cpu_topology();
        (
            wp_lib,
            desktop_apps,
            caches,
            snaps,
            swatches,
            notif_rules,
            opt_tools,
            avail_tz,
            hidraw_devs,
            mangohud,
            cpu_topology,
        )
    });

    let (
        (daemon_online, daemon_pid, shell_snapshot),
        (niri_version, niri_outputs, primary_output_name),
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
    data.primary_output_name = primary_output_name;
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
    let pkgs_failed = pkgs_r.is_err();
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

    if let Ok((
        wp_lib,
        apps,
        caches,
        snaps,
        swatches,
        notif_rules,
        opt_tools,
        avail_tz,
        hidraw_devs,
        mangohud,
        cpu_topology,
    )) = fs_res
    {
        data.wallpaper_library = wp_lib;
        data.desktop_apps = apps;
        data.cache_inspection = caches;
        data.snapshots = snaps;
        data.color_swatches = swatches;
        data.notification_rules = notif_rules;
        data.hidraw_devices = Some(hidraw_devs);
        data.mangohud = mangohud;
        data.cpu_topology = cpu_topology;
        if pkgs_failed || data.arch_packages.optional_tools.is_empty() {
            data.arch_packages.optional_tools = opt_tools;
        }
        if !avail_tz.is_empty() {
            data.available_timezones = avail_tz;
        }
    }

    data
}

/// Resolve the focused/active output from `outputs` before falling back to logical or first.
pub fn primary_niri_output<'a>(
    outputs: &'a [NiriOutput],
    preferred_name: Option<&str>,
) -> Option<&'a NiriOutput> {
    if let Some(name) = preferred_name
        && let Some(found) = outputs.iter().find(|o| o.name == name)
    {
        return Some(found);
    }
    outputs
        .iter()
        .find(|o| o.logical.is_some())
        .or_else(|| outputs.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_json_atomic_handles_concurrent_threads_without_tmp_collision() {
        let sandbox = std::env::temp_dir().join(format!(
            "niridesk-studio-json-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let target = sandbox.join("concurrent.json");
        std::thread::scope(|s| {
            for i in 0..8_u32 {
                let p = target.clone();
                s.spawn(move || {
                    write_json_atomic(&p, &serde_json::json!({ "iter": i }))
                        .expect("concurrent write_json_atomic ok");
                });
            }
        });
        assert!(target.is_file());
        let raw = std::fs::read_to_string(&target).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(parsed.get("iter").is_some());
        let leftovers: Vec<_> = std::fs::read_dir(&sandbox)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files found: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn initialize_fast_populates_defaults_and_resolves_focused_primary_output() {
        let (rt, init) = StudioRuntime::initialize_fast(true);
        assert!(rt.read_only_mode);
        assert!(!rt.theme_state.borrow().preset_id.is_empty());
        assert!((0.5..=4.0).contains(&rt.theme_state.borrow().output_scale));
        assert!(init.primary_output_name.is_none());

        let mk_out = |name: &str, scale: Option<f64>| NiriOutput {
            name: name.to_string(),
            make: String::new(),
            model: String::new(),
            serial: None,
            physical_size: None,
            modes: Vec::new(),
            current_mode: None,
            is_custom_mode: false,
            vrr_supported: false,
            vrr_enabled: false,
            logical: scale.map(|s| niridesk_sys::NiriLogicalOutput {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale: s,
                transform: "normal".to_string(),
            }),
        };

        let outs = vec![mk_out("DP-1", Some(1.0)), mk_out("HDMI-A-1", Some(1.5))];
        assert_eq!(
            primary_niri_output(&outs, Some("HDMI-A-1")).map(|o| o.name.as_str()),
            Some("HDMI-A-1")
        );
        let outs_disabled_first = vec![mk_out("DP-1", None), mk_out("eDP-1", Some(1.25))];
        assert_eq!(
            primary_niri_output(&outs_disabled_first, None).map(|o| o.name.as_str()),
            Some("eDP-1")
        );
    }

    #[test]
    fn active_theme_config_clamps_bounds_and_builds_reload_request() {
        let mut user_state = UserDesktopState::default();
        user_state.appearance.preset = "also-nonexistent".into();
        let app_file = AppearanceConfigFile {
            preset: "nonexistent-preset-id".into(),
            color_mode: "light".into(),
            eye_care: EyeCareMode::NightWarm.as_str().into(),
            corner_profile: Some(CornerProfile::ArchitecturalCrisp.as_str().into()),
            reduced_motion: true,
            opacity: 9.9,
            custom_opacity: Some(true),
            font_scale: 0.1,
            rail_edge: DockEdge::Right,
            ..AppearanceConfigFile::default()
        };
        let lang_file = LanguageConfigFile {
            ui_language: "en_US".into(),
            ..LanguageConfigFile::default()
        };

        let mut cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, f64::NAN);
        assert_eq!(cfg.preset_id, default_preset().id);
        assert_eq!(cfg.mode, ColorMode::Light);
        assert_eq!(cfg.eye_care, EyeCareMode::NightWarm);
        assert_eq!(cfg.corner_override, Some(CornerProfile::ArchitecturalCrisp));
        assert_eq!(cfg.rail_edge, DockEdge::Right);
        assert_eq!(cfg.locale, UiLocale::EnUs);
        assert!((cfg.output_scale - 1.25).abs() < f64::EPSILON);
        assert_eq!(cfg.opacity_override, Some(MAX_OPACITY_OVERRIDE));
        assert_eq!(cfg.font_scale, MIN_FONT_SCALE);

        cfg.opacity_override = Some(0.01);
        cfg.font_scale = 8.0;
        cfg.recompute();
        assert_eq!(cfg.opacity_override, Some(MIN_OPACITY_OVERRIDE));
        assert_eq!(cfg.font_scale, MAX_FONT_SCALE);

        match cfg.build_reload_theme_request() {
            DaemonRequest::ReloadTheme {
                preset,
                dark,
                eye_care,
                corner_profile,
                rail_edge,
                locale,
                opacity_override,
                font_scale,
                reduced_motion,
                clear_opacity_override,
                dynamic_palette,
                wallpaper_seed,
                dynamic_variant,
                optical_frost_ring,
                hue_nudge_deg,
                chroma_scale,
            } => {
                assert_eq!(preset.as_deref(), Some(default_preset().id));
                assert_eq!(dark, Some(false));
                assert_eq!(eye_care.as_deref(), Some(EyeCareMode::NightWarm.as_str()));
                assert_eq!(
                    corner_profile.as_deref(),
                    Some(CornerProfile::ArchitecturalCrisp.as_str())
                );
                assert_eq!(rail_edge, Some(DockEdge::Right));
                assert_eq!(locale, Some(UiLocale::EnUs));
                assert_eq!(opacity_override, Some(MIN_OPACITY_OVERRIDE));
                assert_eq!(font_scale, Some(MAX_FONT_SCALE));
                assert_eq!(reduced_motion, Some(true));
                assert!(!clear_opacity_override);
                assert_eq!(dynamic_palette, Some(false));
                assert_eq!(wallpaper_seed, None);
                assert_eq!(dynamic_variant.as_deref(), Some("tonal_spot"));
                assert_eq!(optical_frost_ring, None);
                assert_eq!(hue_nudge_deg, None);
                assert_eq!(chroma_scale, None);
            }
            other => panic!("unexpected daemon request: {other:?}"),
        }
    }

    #[test]
    fn active_theme_config_ignores_legacy_opaque_default_without_flag() {
        let user_state = UserDesktopState::default();
        let lang_file = LanguageConfigFile::default();

        let legacy_opaque = AppearanceConfigFile {
            opacity: 1.0,
            custom_opacity: None,
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &legacy_opaque, &lang_file, 1.0)
                .opacity_override,
            None
        );

        let legacy_custom = AppearanceConfigFile {
            opacity: 0.82,
            custom_opacity: None,
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &legacy_custom, &lang_file, 1.0)
                .opacity_override,
            Some(0.82)
        );

        // Explicit `custom_opacity: false` suppresses even a non-default hand-edited opacity.
        let explicit_disabled = AppearanceConfigFile {
            opacity: 0.82,
            custom_opacity: Some(false),
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &explicit_disabled, &lang_file, 1.0)
                .opacity_override,
            None
        );

        let explicit_opaque = AppearanceConfigFile {
            opacity: 1.0,
            custom_opacity: Some(true),
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &explicit_opaque, &lang_file, 1.0)
                .opacity_override,
            Some(1.0)
        );
    }

    #[test]
    fn active_theme_config_recompute_preserves_font_overrides() {
        let user_state = UserDesktopState::default();
        let lang_file = LanguageConfigFile::default();
        let app_file = AppearanceConfigFile {
            font: "Inter".into(),
            mono_font: "Iosevka Term".into(),
            mono_size: 13.0,
            font_scale: 1.1,
            icon_theme: Some("Tela-dark".into()),
            ..AppearanceConfigFile::default()
        };

        let mut cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.0);
        assert_eq!(cfg.resolved.ui_sans_family, "Inter");
        assert_eq!(cfg.resolved.mono_family, "Iosevka Term");
        assert!((cfg.resolved.mono_size_pt - 14.3).abs() < 0.1);
        assert_eq!(cfg.resolved.icon_theme_override.as_deref(), Some("Tela-dark"));

        // Toggling mode, eye care, corner profile, or preset must keep all user font overrides.
        cfg.mode = ColorMode::Light;
        cfg.eye_care = EyeCareMode::NightWarm;
        cfg.corner_override = Some(CornerProfile::TechnicalChamfer);
        cfg.font_scale = 1.0;
        cfg.recompute();

        assert_eq!(cfg.resolved.ui_sans_family, "Inter");
        assert_eq!(cfg.resolved.cjk_fallback_family, "Inter");
        assert_eq!(cfg.resolved.mono_family, "Iosevka Term");
        assert!((cfg.resolved.mono_size_pt - 13.0).abs() < 0.1);
        assert_eq!(cfg.resolved.icon_theme_override.as_deref(), Some("Tela-dark"));

        cfg.set_ui_font_override(Some("Cantarell".into()));
        cfg.recompute();
        assert_eq!(cfg.resolved.ui_sans_family, "Cantarell");
        assert_eq!(cfg.resolved.mono_family, "Iosevka Term");

        // Clearing overrides back to `None` must immediately restore preset defaults.
        let preset_defaults = default_preset().resolve_with_overrides(
            cfg.mode,
            cfg.eye_care,
            cfg.reduced_motion,
            cfg.opacity_override,
            Some(cfg.font_scale),
        );
        cfg.set_ui_font_override(None);
        cfg.set_mono_font_override(None, None);
        assert_eq!(cfg.resolved.ui_sans_family, preset_defaults.ui_sans_family);
        assert_eq!(
            cfg.resolved.cjk_fallback_family,
            preset_defaults.cjk_fallback_family
        );
        assert_eq!(cfg.resolved.mono_family, preset_defaults.mono_family);
        assert!((cfg.resolved.mono_size_pt - preset_defaults.mono_size_pt).abs() < 0.01);
    }

    #[test]
    fn active_theme_config_persists_clamped_hue_nudge_and_chroma_scale() {
        let user_state = UserDesktopState::default();
        let app_file = AppearanceConfigFile {
            dynamic_palette_active: true,
            wallpaper_seed: Some("#39c5bb".into()),
            dynamic_variant: Some("tonal_spot".into()),
            hue_nudge_deg: Some(18.0),
            chroma_scale: Some(1.22),
            ..AppearanceConfigFile::default()
        };
        let lang_file = LanguageConfigFile::default();
        let cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.0);
        assert_eq!(cfg.hue_nudge_deg, Some(18.0));
        assert_eq!(cfg.chroma_scale, Some(1.22));
        match cfg.build_reload_theme_request() {
            DaemonRequest::ReloadTheme {
                hue_nudge_deg,
                chroma_scale,
                dynamic_palette,
                ..
            } => {
                assert_eq!(dynamic_palette, Some(true));
                assert_eq!(hue_nudge_deg, Some(18.0));
                assert_eq!(chroma_scale, Some(1.22));
            }
            other => panic!("unexpected request: {other:?}"),
        }

        let untuned_cfg = ActiveThemeConfig::from_files(
            &user_state,
            &AppearanceConfigFile {
                dynamic_palette_active: true,
                wallpaper_seed: Some("#39c5bb".into()),
                dynamic_variant: Some("tonal_spot".into()),
                ..AppearanceConfigFile::default()
            },
            &lang_file,
            1.0,
        );
        assert_ne!(cfg.resolved.roles.accent, untuned_cfg.resolved.roles.accent);
    }
}
