//! Timeout-bounded concurrent async and blocking system probes for `health_audit::runner`.
//!
//! - **What this file owns**: `SyncProbeSnapshot`, `AsyncServiceSnapshot`, and the four
//!   concurrent probe tasks (`run_layer1_kdl_probe`, `run_niri_guards_probe`, `run_sync_probes`,
//!   `run_async_service_probes`).
//! - **Explicitly does NOT touch**: Audit item prose formatting (`layers_desktop.rs`,
//!   `layers_system.rs`) or direct file writes.
//! - **Safety & fault-isolation boundaries**: Every async and blocking probe is bounded by
//!   `PROBE_TIMEOUT`; non-absolute roots are skipped cleanly; `/proc/*` and `/sys/*` reads use
//!   bounded `O_NONBLOCK` I/O without `O_NOFOLLOW`.

use std::path::{Path, PathBuf};

use super::super::super::bootstrap_tier::{BootstrapProfileRecord, load_bootstrap_profile};
use super::super::super::storage_and_packages::{
    RemoteSecurityReport, probe_remote_and_security, systemctl_is_active,
};
use super::super::super::command_in_path;
use super::super::types_and_guards::{
    AuditSeverity, NiriGuardsAudit, SessionEnvAudit, has_active_xe_psr_guard,
    inspect_niri_guard_kdls, inspect_session_env_dropins, read_transparent_hugepage_mode,
};
use super::sanitize_and_io::{
    DEFAULT_SWAPPINESS, MAX_PROC_READ_BYTES, MAX_SWAPPINESS_READ_BYTES, PROBE_TIMEOUT,
    parse_btrfs_async_discard, parse_swappiness, parse_zram_active, read_proc_or_sysfs_bounded,
};
use crate::arch_maintenance::{ETC_ROOT_PATH, scan_pac_files, scan_pac_files_in};
use crate::audio::pulse_library_version;
use crate::audio_guard::{AudioGuardStatus, probe_audio_xrun_guard_status};
use crate::deep_kernel::scan_vaapi_drivers_in;
use crate::hardware::{GpuDeviceInfo, discover_gpus};
use crate::niri::validate_niri_config;

/// Aggregated result of the blocking filesystem/sysfs/proc probe bundle.
pub(super) struct SyncProbeSnapshot {
    pub gpus: Vec<GpuDeviceInfo>,
    pub dri_vaapi_drivers: Vec<String>,
    pub has_nvidia_nvdec: bool,
    pub portal_binary_present: bool,
    pub has_xe_psr_guard: bool,
    pub pulse_ver: String,
    pub fcitx_installed: bool,
    pub fonts_present: bool,
    pub zram_active: bool,
    pub swappiness: u32,
    pub btrfs_async_discard: bool,
    pub thp_mode: &'static str,
    /// Number observed and whether the scan is incomplete. None means no result.
    pub pac_pending_count: Option<(usize,bool)>,
    pub session_env: SessionEnvAudit,
    pub bootstrap_record: Option<BootstrapProfileRecord>,
}

impl Default for SyncProbeSnapshot {
    fn default() -> Self {
        Self {
            gpus: Vec::new(),
            dri_vaapi_drivers: Vec::new(),
            has_nvidia_nvdec: false,
            portal_binary_present: false,
            has_xe_psr_guard: false,
            pulse_ver: "unknown".to_string(),
            fcitx_installed: false,
            fonts_present: false,
            zram_active: false,
            swappiness: DEFAULT_SWAPPINESS,
            btrfs_async_discard: false,
            thp_mode: "unavailable",
            pac_pending_count: None,
            session_env: SessionEnvAudit::default(),
            bootstrap_record: None,
        }
    }
}

/// Aggregated result of the concurrent async systemd/security/PipeWire probes.
pub(super) struct AsyncServiceSnapshot {
    pub pw_ok: bool,
    pub wp_ok: bool,
    pub portal_ok: bool,
    pub sec: RemoteSecurityReport,
    pub polkitd_ok: bool,
    pub audio_guard: AudioGuardStatus,
}

fn fallback_audio_status() -> AudioGuardStatus {
    AudioGuardStatus {
        wireplumber_guard_installed: false,
        pulse_wine_guard_installed: false,
        wireplumber_conf_path: PathBuf::new(),
        pipewire_pulse_conf_path: PathBuf::new(),
        high_rate_usb_sinks: Vec::new(),
        total_usb_xruns: 0,
    }
}

/// Validate `config.kdl` inside a strict-absolute `niri_dir` with a bounded timeout.
pub(super) async fn run_layer1_kdl_probe(
    niri_dir: Option<PathBuf>,
) -> (AuditSeverity, String, String) {
    let Some(dir) = niri_dir else {
        return (
            AuditSeverity::Warn,
            "未检测到 config.kdl 主配置文件".to_string(),
            "config.kdl main file not found".to_string(),
        );
    };
    let root_kdl = dir.join("config.kdl");
    if !root_kdl.is_file() {
        (
            AuditSeverity::Warn,
            "未检测到 config.kdl 主配置文件".to_string(),
            "config.kdl main file not found".to_string(),
        )
    } else if !command_in_path("niri") {
        (
            AuditSeverity::Warn,
            "未检测到 niri 可执行程序".to_string(),
            "niri binary not found in PATH".to_string(),
        )
    } else {
        match tokio::time::timeout(PROBE_TIMEOUT, validate_niri_config(&root_kdl)).await {
            Ok(Ok(())) => (
                AuditSeverity::Ok,
                "config.kdl 及所有子模块通过语法校验".to_string(),
                "config.kdl and all included KDL modules passed validation".to_string(),
            ),
            Ok(Err(err)) => (
                AuditSeverity::Error,
                format!("KDL 语法校验失败：{err}"),
                format!("KDL validation failed: {err}"),
            ),
            Err(_) => (
                AuditSeverity::Warn,
                "KDL 语法校验超时".to_string(),
                "KDL validation timed out".to_string(),
            ),
        }
    }
}

/// Inspect isolated Niri guard KDL files with strict-absolute guard and bounded timeout.
pub(super) async fn run_niri_guards_probe(niri_dir: Option<PathBuf>) -> NiriGuardsAudit {
    let Some(dir) = niri_dir else {
        return NiriGuardsAudit::default();
    };
    tokio::time::timeout(PROBE_TIMEOUT, inspect_niri_guard_kdls(&dir))
        .await
        .unwrap_or_default()
}

/// Run blocking GPU/proc/sysfs/pacnew/session-env probes on Tokio's blocking pool with a timeout.
pub(super) async fn run_sync_probes(
    xdg_dir: Option<PathBuf>,
    etc_root: Option<PathBuf>,
    state_root: Option<PathBuf>,
) -> SyncProbeSnapshot {
    let handle = tokio::task::spawn_blocking(move || {
        let gpus = discover_gpus();
        let dri_vaapi_drivers = scan_vaapi_drivers_in(Path::new("/usr/lib/dri"));
        let has_nvidia_nvdec = Path::new("/usr/lib/libnvcuvid.so.1").is_file();
        let portal_binary_present = Path::new("/usr/lib/xdg-desktop-portal").is_file();
        let has_xe_psr_guard = has_active_xe_psr_guard();
        let pulse_ver = pulse_library_version();
        let fcitx_installed = command_in_path("fcitx5");
        let fonts_present =
            Path::new("/usr/share/fonts").is_dir() || Path::new("/usr/local/share/fonts").is_dir();

        let zram_active = read_proc_or_sysfs_bounded(Path::new("/proc/swaps"), MAX_PROC_READ_BYTES)
            .is_some_and(|raw| parse_zram_active(&raw));
        let swappiness = read_proc_or_sysfs_bounded(
            Path::new("/proc/sys/vm/swappiness"),
            MAX_SWAPPINESS_READ_BYTES,
        )
        .map(|raw| parse_swappiness(&raw))
        .unwrap_or(DEFAULT_SWAPPINESS);
        let btrfs_async_discard =
            read_proc_or_sysfs_bounded(Path::new("/proc/mounts"), MAX_PROC_READ_BYTES)
                .is_some_and(|raw| parse_btrfs_async_discard(&raw));
        let thp_mode = read_transparent_hugepage_mode();

        let pac_pending_count = etc_root.as_deref().map(|root|{
            let report=if root==Path::new(ETC_ROOT_PATH){scan_pac_files()}else{scan_pac_files_in(root)};
            (report.entries.len(),report.incomplete())
        });
        let session_env = xdg_dir
            .as_deref()
            .map(inspect_session_env_dropins)
            .unwrap_or_default();
        let bootstrap_record = state_root.as_deref().and_then(load_bootstrap_profile);

        SyncProbeSnapshot {
            gpus,
            dri_vaapi_drivers,
            has_nvidia_nvdec,
            portal_binary_present,
            has_xe_psr_guard,
            pulse_ver,
            fcitx_installed,
            fonts_present,
            zram_active,
            swappiness,
            btrfs_async_discard,
            thp_mode,
            pac_pending_count,
            session_env,
            bootstrap_record,
        }
    });

    match tokio::time::timeout(PROBE_TIMEOUT, handle).await {
        Ok(Ok(snapshot)) => snapshot,
        Ok(Err(_)) | Err(_) => SyncProbeSnapshot::default(),
    }
}

/// Run async service, firewall/keyring, and USB audio headroom probes concurrently with timeouts.
pub(super) async fn run_async_service_probes() -> AsyncServiceSnapshot {
    let (pw_ok, wp_ok, portal_ok, sec, polkitd_ok, audio_guard) = tokio::join!(
        async {
            tokio::time::timeout(PROBE_TIMEOUT, systemctl_is_active("pipewire.service", true))
                .await
                .unwrap_or(false)
        },
        async {
            tokio::time::timeout(
                PROBE_TIMEOUT,
                systemctl_is_active("wireplumber.service", true),
            )
            .await
            .unwrap_or(false)
        },
        async {
            tokio::time::timeout(
                PROBE_TIMEOUT,
                systemctl_is_active("xdg-desktop-portal.service", true),
            )
            .await
            .unwrap_or(false)
        },
        async {
            tokio::time::timeout(PROBE_TIMEOUT, probe_remote_and_security())
                .await
                .unwrap_or_default()
        },
        async {
            tokio::time::timeout(PROBE_TIMEOUT, systemctl_is_active("polkit.service", false))
                .await
                .unwrap_or(false)
        },
        async {
            tokio::time::timeout(PROBE_TIMEOUT, probe_audio_xrun_guard_status())
                .await
                .unwrap_or_else(|_| fallback_audio_status())
        },
    );

    AsyncServiceSnapshot {
        pw_ok,
        wp_ok,
        portal_ok,
        sec,
        polkitd_ok,
        audio_guard,
    }
}
