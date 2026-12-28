//! Asynchronous full-domain system hydration (`hydrate_all_domains_async`), fast wallpaper
//! library seeder, Niri config path resolution, and primary output selector.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient};
use niridesk_sys::{
    AspectCategory, AudioController, BluetoothSnapshot, BluezClient, BrightnessController,
    HardwareMonitor, NetworkManagerClient, NiriClient, NiriOutput, NiriSnapshotManager,
    NotificationRuleEngine, PowerProfilesClient, ProcessSampler, UserDesktopState,
    WallpaperItem, WallpaperKind, WallpaperLibrarySnapshot, WallpaperResolution, WallpaperSource,
    WallpaperStateFile, default_color_swatches_json_path, default_niri_config_path,
    detect_cpu_topology, detect_optional_tools, inspect_user_caches, list_available_timezones,
    list_systemd_services, load_swatches_json, probe_arch_packages, probe_containers_and_virt,
    probe_mangohud_status, probe_remote_and_security, probe_scx_and_gamemode,
    probe_storage_overview, query_default_apps, query_journalctl_logs,
    run_seven_layer_health_audit, scan_desktop_apps, scan_wallpaper_library,
};

use super::init_and_ipc::StudioInitialData;

pub(super) fn resolve_best_niri_config_path() -> PathBuf {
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

pub(super) fn build_fast_seed_wallpaper_library(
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

// Single internal call site (`bridge_ipc`); borrows 9 distinct runtime handles/paths without a throwaway context struct.
#[allow(clippy::too_many_arguments)]
pub(super) async fn hydrate_all_domains_async(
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
        let desktop_index = crate::domains::DesktopAppIndex::from_apps(&desktop_apps);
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
            (desktop_apps, desktop_index),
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
        (apps, index),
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
        data.desktop_index = index;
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

