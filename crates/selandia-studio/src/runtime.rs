//! Shared Tokio <-> GLib async bridge, live system state loader, cross-app theme persister,
//! and `selandia-shell.sock` IPC dispatcher for `selandia-studio`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use selandia_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, ThemeTargetPaths, default_preset,
    find_preset, write_cross_app_themes,
};
use selandia_ipc::{
    DaemonRequest, DaemonResponse, DockEdge, IpcClient, PerfMode, ShellStateSnapshot,
    default_socket_path,
};
use selandia_sys::{
    AudioController, AudioSnapshot, BluetoothSnapshot, BluezClient, BrightnessController,
    ConfigSnapshotMeta, HardwareMonitor, NetworkManagerClient, NetworkStatus, NiriClient,
    NiriKeybind, NiriOutput, NiriSnapshotManager, PerfOrchestrator, PerfPolicyConfig,
    PowerProfilesClient, SystemTelemetrySnapshot, UserDesktopState, WifiAccessPoint,
    default_niri_config_path, load_user_desktop_state, parse_niri_keybinds, state_root_dir,
};

/// Active visual & structural theme state inside Studio.
#[derive(Debug, Clone)]
pub struct ActiveThemeConfig {
    pub preset_id: String,
    pub mode: ColorMode,
    pub eye_care: EyeCareMode,
    pub corner_override: Option<CornerProfile>,
    pub reduced_motion: bool,
    pub rail_edge: DockEdge,
    pub output_scale: f64,
    pub resolved: ResolvedTheme,
}

impl ActiveThemeConfig {
    pub fn from_user_state(state: &UserDesktopState, scale: f64) -> Self {
        let preset = find_preset(&state.appearance.preset).unwrap_or_else(|| default_preset());
        let mode = if state.appearance.is_dark() {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };
        let eye_care = match state.appearance.eye_care.trim().to_ascii_lowercase().as_str() {
            "standard" | "off" | "none" => EyeCareMode::Standard,
            "night_warm" | "warm" | "night" => EyeCareMode::NightWarm,
            _ => EyeCareMode::Comfort,
        };
        let reduced_motion = state.appearance.reduced_motion;
        let resolved = preset.resolve(mode, eye_care, reduced_motion);

        Self {
            preset_id: preset.id.to_string(),
            mode,
            eye_care,
            corner_override: None,
            reduced_motion,
            rail_edge: state.appearance.rail_edge,
            output_scale: if scale.is_finite() && (0.5..=4.0).contains(&scale) {
                scale
            } else {
                1.25
            },
            resolved,
        }
    }

    pub fn recompute(&mut self) {
        let preset = find_preset(&self.preset_id).unwrap_or_else(|| default_preset());
        let mut resolved = preset.resolve(self.mode, self.eye_care, self.reduced_motion);
        if let Some(override_profile) = self.corner_override {
            resolved.corner_profile = override_profile;
            resolved.geometry = override_profile.geometry();
        }
        self.preset_id = preset.id.to_string();
        self.resolved = resolved;
    }
}

/// Discovered wallpaper item for the Domain 1 Wallpaper Studio Grid.
#[derive(Debug, Clone)]
pub struct WallpaperEntry {
    pub path: PathBuf,
    pub title: String,
    pub source_tag: &'static str,
    pub byte_size: u64,
}

/// Complete initial snapshot loaded asynchronously before or upon Studio startup.
#[derive(Clone)]
pub struct StudioInitialData {
    pub user_state: UserDesktopState,
    pub daemon_online: bool,
    pub daemon_pid: Option<u32>,
    pub shell_snapshot: ShellStateSnapshot,
    pub niri_version: Option<String>,
    pub niri_outputs: Vec<NiriOutput>,
    pub brightness_percent: u8,
    pub audio_snapshot: AudioSnapshot,
    pub network_status: Option<NetworkStatus>,
    pub wifi_aps: Vec<WifiAccessPoint>,
    pub bluetooth: BluetoothSnapshot,
    pub ppd_profile: Option<String>,
    pub telemetry: Option<SystemTelemetrySnapshot>,
    pub keybinds: Vec<NiriKeybind>,
    pub niri_root_config: PathBuf,
    pub kdl_files: Vec<PathBuf>,
    pub snapshots: Vec<ConfigSnapshotMeta>,
    pub wallpapers: Vec<WallpaperEntry>,
    pub active_wallpaper: Option<PathBuf>,
}

/// Shared runtime services passed cleanly across all 6 Studio domains.
#[derive(Clone)]
pub struct StudioRuntime {
    pub tokio_rt: Arc<tokio::runtime::Runtime>,
    pub read_only_mode: bool,
    pub socket_path: PathBuf,
    pub audio: AudioController,
    pub brightness: BrightnessController,
    pub niri: Option<NiriClient>,
    pub snapshot_mgr: NiriSnapshotManager,
    pub hw_monitor: Arc<Mutex<HardwareMonitor>>,
    pub perf_orchestrator: Arc<tokio::sync::Mutex<PerfOrchestrator>>,
    pub theme_state: Rc<RefCell<ActiveThemeConfig>>,
    pub niri_root_config: PathBuf,
}

impl StudioRuntime {
    /// Construct the Tokio runtime + live hardware/IPC handles and gather initial telemetry.
    pub fn initialize(read_only_mode: bool) -> (Self, StudioInitialData) {
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(3)
                .enable_all()
                .thread_name("selandia-studio-io")
                .build()
                .expect("build tokio runtime for selandia-studio"),
        );

        let user_state = load_user_desktop_state();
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
            NiriSnapshotManager::new(&niri_dir, state_root_dir().join("recovery-snapshots"));

        let hw_monitor = Arc::new(Mutex::new(HardwareMonitor::new()));

        let initial = tokio_rt.block_on(load_initial_data_async(
            &user_state,
            &socket_path,
            niri.as_ref(),
            &audio,
            &brightness,
            &hw_monitor,
            &niri_root_config,
            &snapshot_mgr,
        ));

        let primary_scale = initial
            .niri_outputs
            .first()
            .and_then(|o| o.logical.as_ref().map(|l| l.scale))
            .unwrap_or(1.25);

        let theme_cfg = ActiveThemeConfig::from_user_state(&user_state, primary_scale);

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

        let ppd_client = tokio_rt
            .block_on(async {
                tokio::time::timeout(
                    Duration::from_millis(300),
                    PowerProfilesClient::connect_system(),
                )
                .await
                .ok()
                .and_then(Result::ok)
            });

        let perf_orchestrator = Arc::new(tokio::sync::Mutex::new(PerfOrchestrator::new(
            ppd_client,
            niri.clone(),
            audio.clone(),
            policy,
        )));

        let runtime = Self {
            tokio_rt,
            read_only_mode,
            socket_path,
            audio,
            brightness,
            niri,
            snapshot_mgr,
            hw_monitor,
            perf_orchestrator,
            theme_state: Rc::new(RefCell::new(theme_cfg)),
            niri_root_config,
        };

        (runtime, initial)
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

    /// Persist cross-app themes (`theme.kdl`, `alacritty.toml`, `gtk-3.0/4.0`, `fcitx5`),
    /// save `appearance.json`, and notify `selandia-shell` via `DaemonRequest::ReloadTheme`.
    pub fn persist_and_broadcast_theme(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let resolved = cfg.resolved.clone();
        let preset_id = cfg.preset_id.clone();
        let dark = cfg.mode.is_dark();
        let eye_care = cfg.eye_care.as_str().to_string();
        let reduced_motion = cfg.reduced_motion;
        let rail_edge = cfg.rail_edge;
        let scale = cfg.output_scale;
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
                    tracing::warn!(?err, "failed writing cross-app themes");
                }
            }

            // Update `~/.local/state/selandia-niri/appearance.json` atomically
            let state_dir = state_root_dir();
            let mut state = load_user_desktop_state();
            state.appearance.preset = preset_id.clone();
            state.appearance.color_mode = if dark { "dark".into() } else { "light".into() };
            state.appearance.eye_care = eye_care;
            state.appearance.reduced_motion = reduced_motion;
            state.appearance.rail_edge = rail_edge;
            let _ = write_json_atomic(&state_dir.join("appearance.json"), &state.appearance);

            let _ = tokio::time::timeout(
                Duration::from_millis(600),
                IpcClient::send_oneshot(
                    &sock,
                    DaemonRequest::ReloadTheme {
                        preset: Some(preset_id),
                        dark: Some(dark),
                    },
                ),
            )
            .await;
        });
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

#[allow(clippy::too_many_arguments)]
async fn load_initial_data_async(
    user_state: &UserDesktopState,
    socket_path: &Path,
    niri: Option<&NiriClient>,
    audio: &AudioController,
    brightness: &BrightnessController,
    hw_monitor: &Arc<Mutex<HardwareMonitor>>,
    niri_root_config: &Path,
    snapshot_mgr: &NiriSnapshotManager,
) -> StudioInitialData {
    let ipc_fut = async {
        let mut online = false;
        let mut pid = None;
        let mut snap = ShellStateSnapshot {
            perf_mode: user_state.performance.resolved_perf_mode(),
            perf_auto: user_state.performance.auto_dynamic,
            rail_edge: user_state.appearance.rail_edge,
            active_theme_preset: user_state.appearance.preset.clone(),
            dark_mode: user_state.appearance.is_dark(),
            wallpaper_path: user_state
                .wallpaper
                .resolved_static_backdrop()
                .map(|p| p.display().to_string()),
            ..ShellStateSnapshot::default()
        };

        if let Ok(Ok(mut client)) = tokio::time::timeout(
            Duration::from_millis(220),
            IpcClient::connect(socket_path),
        )
        .await
        {
            if let Ok(Ok(DaemonResponse::Pong { pid: p, .. })) =
                tokio::time::timeout(Duration::from_millis(200), client.call(DaemonRequest::Ping))
                    .await
            {
                online = true;
                pid = Some(p);
            }
            if let Ok(Ok(DaemonResponse::StateSnapshot(s))) = tokio::time::timeout(
                Duration::from_millis(220),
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
        let ver = tokio::time::timeout(Duration::from_millis(250), client.version())
            .await
            .ok()
            .and_then(Result::ok);
        let outputs_map: HashMap<String, NiriOutput> =
            tokio::time::timeout(Duration::from_millis(250), client.outputs())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        let mut outputs: Vec<NiriOutput> = outputs_map.into_values().collect();
        outputs.sort_by(|a, b| a.name.cmp(&b.name));
        (ver, outputs)
    };

    let audio_fut = async {
        tokio::time::timeout(Duration::from_millis(450), audio.refresh_snapshot())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };

    let net_fut = async {
        let Ok(Ok(nm)) = tokio::time::timeout(
            Duration::from_millis(350),
            NetworkManagerClient::connect_system(),
        )
        .await
        else {
            return (None, Vec::new());
        };
        let status = tokio::time::timeout(Duration::from_millis(350), nm.status())
            .await
            .ok()
            .and_then(Result::ok);
        let aps = if status.as_ref().is_some_and(|s| s.wifi_enabled) {
            tokio::time::timeout(Duration::from_millis(350), nm.list_access_points())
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
            tokio::time::timeout(Duration::from_millis(350), BluezClient::connect_system()).await
        else {
            return BluetoothSnapshot::default();
        };
        tokio::time::timeout(Duration::from_millis(350), bz.snapshot())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };

    let ppd_fut = async {
        let Ok(Ok(ppd)) = tokio::time::timeout(
            Duration::from_millis(250),
            PowerProfilesClient::connect_system(),
        )
        .await
        else {
            return None;
        };
        tokio::time::timeout(Duration::from_millis(250), ppd.active_profile())
            .await
            .ok()
            .and_then(Result::ok)
    };

    let hw_clone = Arc::clone(hw_monitor);
    let hw_fut = async move {
        // Wait briefly after HardwareMonitor::new()'s t0 prime so CPU %, Arc B580 fdinfo %,
        // and Δenergy1_input real-time board Watts have crisp real delta intervals immediately!
        tokio::time::sleep(Duration::from_millis(65)).await;
        tokio::task::spawn_blocking(move || {
            hw_clone
                .lock()
                .ok()
                .and_then(|mut guard| guard.sample().ok())
        })
        .await
        .ok()
        .flatten()
    };

    let root_cfg_buf = niri_root_config.to_path_buf();
    let snap_mgr_clone = snapshot_mgr.clone();
    let user_wallpaper = user_state.wallpaper.clone();
    let fs_fut = tokio::task::spawn_blocking(move || {
        let keybinds = parse_niri_keybinds(&root_cfg_buf).unwrap_or_default();
        let kdl_files = discover_modular_kdl_files(&root_cfg_buf);
        let snapshots = snap_mgr_clone.list_snapshots().unwrap_or_default();
        let active_wp = user_wallpaper.resolved_static_backdrop();
        let wallpapers = discover_wallpapers(&user_wallpaper);
        (keybinds, kdl_files, snapshots, wallpapers, active_wp)
    });

    let (
        (daemon_online, daemon_pid, shell_snapshot),
        (niri_version, niri_outputs),
        audio_snapshot,
        (network_status, wifi_aps),
        bluetooth,
        ppd_profile,
        telemetry,
        fs_res,
    ) = tokio::join!(
        ipc_fut, niri_fut, audio_fut, net_fut, bt_fut, ppd_fut, hw_fut, fs_fut
    );

    let (keybinds, kdl_files, snapshots, wallpapers, active_wallpaper) =
        fs_res.unwrap_or_default();

    StudioInitialData {
        user_state: user_state.clone(),
        daemon_online,
        daemon_pid,
        shell_snapshot,
        niri_version,
        niri_outputs,
        brightness_percent: brightness.get_percent(),
        audio_snapshot,
        network_status,
        wifi_aps,
        bluetooth,
        ppd_profile,
        telemetry,
        keybinds,
        niri_root_config: niri_root_config.to_path_buf(),
        kdl_files,
        snapshots,
        wallpapers,
        active_wallpaper,
    }
}

/// Discover modular `.kdl` files under `niri/` (`config.kdl`, `conf/*.kdl`, `conf/binds/*.kdl`, `theme/theme.kdl`).
pub fn discover_modular_kdl_files(root_config: &Path) -> Vec<PathBuf> {
    let Some(base_dir) = root_config.parent() else {
        return Vec::new();
    };
    let mut files = Vec::new();
    if root_config.is_file() {
        files.push(root_config.to_path_buf());
    }
    for sub in ["conf", "conf/binds", "theme"] {
        let dir = base_dir.join(sub);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut group: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("kdl"))
            .collect();
        group.sort();
        files.extend(group);
    }
    files
}

/// Discover static & cached Workshop wallpapers for the Domain 1 Wallpaper Studio Grid.
pub fn discover_wallpapers(
    wp_state: &selandia_sys::apps_and_store::MigratedWallpaperState,
) -> Vec<WallpaperEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();

    let mut push_candidate = |path: PathBuf, source_tag: &'static str, custom_title: Option<String>| {
        if entries.len() >= 18 || !path.is_file() {
            return;
        }
        let Ok(meta) = fs::metadata(&path) else {
            return;
        };
        // Skip tiny (< 4 KiB) placeholder images so every gallery thumbnail is crisp.
        if meta.len() < 4096 {
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            return;
        }
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canon) {
            return;
        }
        let title = custom_title.unwrap_or_else(|| {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("wallpaper");
            if stem.len() > 20 && stem.chars().all(|c| c.is_ascii_hexdigit()) {
                format!("Workshop #{}", stem[..8].to_uppercase())
            } else {
                stem.replace(['_', '-'], " ")
            }
        });
        entries.push(WallpaperEntry {
            path,
            title,
            source_tag,
            byte_size: meta.len(),
        });
    };

    // 1. Active static / fallback backdrop first
    if let Some(active) = wp_state.resolved_static_backdrop() {
        push_candidate(active, "ACTIVE", Some("当前壁纸 · Active".into()));
    }

    // 2. Curated repo / config Miku & Selandia backdrops
    for base in [
        env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".config/niri/assets/miku"))
            .unwrap_or_default(),
        PathBuf::from("niri/assets/miku"),
    ] {
        if base.is_dir()
            && let Ok(rd) = fs::read_dir(&base)
        {
            let mut list: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            list.sort();
            for p in list {
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if fname.contains("lock") || fname.contains("hero") || fname.contains("backdrop") {
                    push_candidate(p, "NYX ASSET", None);
                }
            }
        }
    }

    // 3. User's migrated wallpaper cache (`~/.cache/selandia-niri/wallpapers`) & `~/Pictures`
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        for (dir, tag) in [
            (home.join("Pictures/Wallpapers"), "PICTURES"),
            (home.join("Pictures"), "PICTURES"),
            (home.join(".cache/selandia-niri/wallpapers"), "WORKSHOP"),
        ] {
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            let mut files_with_mtime: Vec<(SystemTime, u64, PathBuf)> = rd
                .flatten()
                .filter_map(|e| {
                    let meta = e.metadata().ok()?;
                    if !meta.is_file() || meta.len() < 32_768 {
                        return None;
                    }
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    Some((mtime, meta.len(), e.path()))
                })
                .collect();
            // Prefer higher-resolution / newest cached frames
            files_with_mtime.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
            for (_, _, p) in files_with_mtime.into_iter().take(12) {
                push_candidate(p, tag, None);
            }
        }
    }

    // 4. Configured roots in `wallpaper.json`
    for root in &wp_state.roots {
        let dir = PathBuf::from(root);
        if let Ok(rd) = fs::read_dir(&dir) {
            for entry in rd.flatten().take(8) {
                push_candidate(entry.path(), "LIBRARY", None);
            }
        }
    }

    entries
}

/// Format PerfMode bilingual badge text.
pub const fn perf_mode_labels(mode: PerfMode) -> (&'static str, &'static str, &'static str) {
    match mode {
        PerfMode::Eco => ("节能 · Eco", "PPD: power-saver · 静音低温", "eco"),
        PerfMode::Balanced => ("平衡 · Balanced", "PPD: balanced · 日常自适应", "balanced"),
        PerfMode::Performance => ("性能 · Performance", "PPD: performance · 512q", "performance"),
        PerfMode::Gaming => ("游戏 · Gaming", "PPD: performance · 256q · VRR", "gaming"),
    }
}
