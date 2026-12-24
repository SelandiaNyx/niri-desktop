//! Read-only, zero-sudo system & session diagnostic collector for `niridesk-ctl doctor`.
//!
//! - **Owns**: Dynamic `x86_64` Arch Linux hardware/kernel topology probing (D3cold-safe DRM GPU
//!   discovery), `niri validate -c`, single-call `systemctl --user show` unit status, safe
//!   non-PII `niridesk-shell` IPC snapshot extraction, allowlisted env/binary presence audit,
//!   bounded `journalctl --user` warning digest, and check synthesis.
//! - **Does NOT own**: PII redaction rules (`redact.rs`), `.tar.gz` archive writing
//!   (`archive.rs`), or CLI flag parsing (`crate::cli`).
//! - **Safety & hardware boundaries**: Strictly NEVER wakes D3cold-suspended GPUs (skips DRM
//!   connector status reads when `power/runtime_status == "suspended"`), NEVER dumps full `env`,
//!   and caps every subprocess at `3 s` with `LC_ALL=C`, `NO_COLOR=1`, `Stdio::null()`, and
//!   `kill_on_drop(true)`.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::redact::{RedactionContext, redact_text};
use super::stage_probe::{
    DoctorStageProbe, probe_default_stage_socket, probe_stage_ipc, synthesize_stage_check,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const IPC_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_JOURNAL_BYTES: usize = 64 * 1024;
pub(super) const MAX_DOCTOR_CMD_STREAM_BYTES: usize = 256 * 1024;

const TRACKED_USER_UNITS: &[&str] = &[
    "niridesk-shell.service",
    "niridesk-niri.target",
    "niri.service",
    "pipewire.service",
    "wireplumber.service",
    "xdg-desktop-portal.service",
    "xdg-desktop-portal-gnome.service",
    "xdg-desktop-portal-wlr.service",
];

const ENV_ALLOWLIST: &[&str] = &[
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "WAYLAND_DISPLAY",
    "LANG",
    "LC_ALL",
    "QT_QPA_PLATFORM",
    "SDL_VIDEODRIVER",
    "MOZ_ENABLE_WAYLAND",
    "ELECTRON_OZONE_PLATFORM_HINT",
    "GTK_IM_MODULE",
    "QT_IM_MODULE",
    "XMODIFIERS",
];

const KEY_BINARIES: &[&str] = &[
    "niri",
    "niridesk-shell",
    "niridesk-stage",
    "niridesk-studio",
    "niridesk-capture",
    "niridesk-lock",
    "niridesk-wallpaperd",
    "niridesk-rgb",
    "pipewire",
    "ffmpeg",
    "fcitx5",
];

/// Severity level for synthesized doctor health checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckSeverity {
    Ok,
    Warn,
    Fail,
}

/// One synthesized health check entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub severity: CheckSeverity,
    pub detail: String,
}

/// Safe DRM GPU summary (strictly avoids waking D3cold-suspended devices).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorGpuEntry {
    pub card: String,
    pub vendor_id: String,
    pub device_id: String,
    pub driver: String,
    pub runtime_status: String,
    pub connected_connectors: Option<usize>,
}

/// Dynamic hardware & kernel topology snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorTopology {
    pub os_pretty_name: String,
    pub kernel_release: String,
    pub arch: String,
    pub mem_total_mib: u64,
    pub mem_available_mib: u64,
    pub zram_active: bool,
    pub cpu_model: String,
    pub cpu_online: String,
    pub cpu_core_list: Option<String>,
    pub cpu_atom_list: Option<String>,
    pub cpu_lowpower_list: Option<String>,
    pub scaling_governor: Option<String>,
    pub sched_ext_state: String,
    pub sched_ext_ops: Option<String>,
    pub gpus: Vec<DoctorGpuEntry>,
}

/// Result of `niri validate -c <config.kdl>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriValidateResult {
    pub status: String,
    pub config_path: String,
    pub ok: bool,
    pub output: String,
}

/// Status of one systemd `--user` unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorUnitStatus {
    pub id: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub result: String,
    pub n_restarts: u32,
    pub memory_current_bytes: Option<u64>,
}

/// Strictly non-PII subset of `niridesk-shell` live state snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorShellProbe {
    pub reachable: bool,
    pub error: Option<String>,
    pub ipc_rtt_us: Option<u64>,
    pub uptime_ms: Option<u64>,
    pub rail_visible: Option<bool>,
    pub rail_edge: Option<String>,
    pub rail_style: Option<String>,
    pub rail_show_telemetry: Option<bool>,
    pub open_surfaces: Vec<String>,
    pub perf_mode: Option<String>,
    pub perf_auto: Option<bool>,
    pub idle_inhibited: Option<bool>,
    pub dnd_enabled: Option<bool>,
    pub unread_notifications: Option<u32>,
    pub active_theme_preset: Option<String>,
    pub dark_mode: Option<bool>,
    pub locale: Option<String>,
    pub recording_active: Option<bool>,
    pub tray_item_count: Option<u32>,
    pub running_window_count: Option<u32>,
    pub active_cast_count: Option<u32>,
    pub active_cast_dynamic: Option<bool>,
    pub overview_open: Option<bool>,
}

/// Allowlisted environment variables and key binary availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorEnvAudit {
    pub vars: BTreeMap<String, String>,
    pub niri_socket_set: bool,
    pub dbus_session_set: bool,
    pub binaries: BTreeMap<String, bool>,
}

/// Complete sanitized diagnostic report produced by `niridesk-ctl doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub version: String,
    pub redactions_applied: usize,
    pub topology: DoctorTopology,
    pub niri_validate: NiriValidateResult,
    pub units: Vec<DoctorUnitStatus>,
    pub shell: DoctorShellProbe,
    #[serde(default)]
    pub stage: DoctorStageProbe,
    pub env_audit: DoctorEnvAudit,
    pub journal_included: bool,
    pub journal_warning_lines: usize,
    pub journal_digest: String,
    pub checks: Vec<DoctorCheck>,
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_meminfo_mib(proc_root: &Path, key: &str) -> u64 {
    let Ok(raw) = fs::read_to_string(proc_root.join("meminfo")) else {
        return 0;
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix(key)
            && let Some(kib) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
        {
            return kib / 1024;
        }
    }
    0
}

fn read_cpu_model(proc_root: &Path) -> String {
    let Ok(raw) = fs::read_to_string(proc_root.join("cpuinfo")) else {
        return "unknown".to_string();
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("model name")
            && let Some((_, val)) = rest.split_once(':')
        {
            let clean = val.trim();
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
    }
    "unknown".to_string()
}

fn parse_os_pretty_name(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        if let Some(val) = line.trim().strip_prefix("PRETTY_NAME=") {
            let clean = val.trim().trim_matches('"').trim_matches('\'');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn parse_uevent_driver(dev_dir: &Path) -> String {
    if let Ok(raw) = fs::read_to_string(dev_dir.join("uevent")) {
        for line in raw.lines() {
            if let Some(drv) = line.strip_prefix("DRIVER=") {
                let clean = drv.trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
        }
    }
    "unknown".to_string()
}

/// Probe hardware & kernel topology from arbitrary sysfs/procfs roots (unit-test friendly).
///
/// Strictly checks `device/power/runtime_status` before inspecting DRM connector `status` files
/// so D3cold-suspended secondary GPUs are NEVER woken up.
pub fn probe_topology_in(
    sys_root: &Path,
    proc_root: &Path,
    os_release_path: &Path,
) -> DoctorTopology {
    let os_pretty_name = parse_os_pretty_name(os_release_path)
        .or_else(|| parse_os_pretty_name(Path::new("/usr/lib/os-release")))
        .unwrap_or_else(|| "Arch Linux".to_string());
    let kernel_release =
        read_trimmed(&proc_root.join("sys/kernel/osrelease")).unwrap_or_else(|| "unknown".into());
    let mem_total_mib = read_meminfo_mib(proc_root, "MemTotal:");
    let mem_available_mib = read_meminfo_mib(proc_root, "MemAvailable:");
    let zram_active = fs::read_to_string(proc_root.join("swaps"))
        .map(|s| s.contains("/dev/zram"))
        .unwrap_or(false);

    let cpu_root = sys_root.join("devices/system/cpu");
    let cpu_online = read_trimmed(&cpu_root.join("online")).unwrap_or_else(|| "unknown".into());
    let cpu_core_list = read_trimmed(&sys_root.join("devices/cpu_core/cpus"));
    let cpu_atom_list = read_trimmed(&sys_root.join("devices/cpu_atom/cpus"));
    let cpu_lowpower_list = read_trimmed(&sys_root.join("devices/cpu_lowpower/cpus"));
    let scaling_governor = read_trimmed(&cpu_root.join("cpu0/cpufreq/scaling_governor"));

    let sched_ext_state =
        read_trimmed(&sys_root.join("kernel/sched_ext/state")).unwrap_or_else(|| "disabled".into());
    let sched_ext_ops = read_trimmed(&sys_root.join("kernel/sched_ext/root/ops"));

    let drm_dir = sys_root.join("class/drm");
    let mut gpus = Vec::new();
    if let Ok(entries) = fs::read_dir(&drm_dir) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
            .filter(|n| {
                n.strip_prefix("card")
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            })
            .collect();
        names.sort();
        for card in names {
            let card_dir = drm_dir.join(&card);
            let dev_dir = card_dir.join("device");
            let vendor_id = read_trimmed(&dev_dir.join("vendor")).unwrap_or_else(|| "unknown".into());
            let device_id = read_trimmed(&dev_dir.join("device")).unwrap_or_else(|| "unknown".into());
            let driver = parse_uevent_driver(&dev_dir);
            let runtime_status = read_trimmed(&dev_dir.join("power/runtime_status"))
                .unwrap_or_else(|| "unknown".into());
            // D3cold guard: NEVER touch connector status sysfs nodes on a suspended GPU.
            let connected_connectors = if runtime_status.eq_ignore_ascii_case("suspended") {
                None
            } else {
                let prefix = format!("{card}-");
                let mut count = 0_usize;
                if let Ok(conn_entries) = fs::read_dir(&drm_dir) {
                    for entry in conn_entries.flatten() {
                        let name = entry.file_name();
                        let s = name.to_string_lossy();
                        if s.starts_with(&prefix)
                            && read_trimmed(&entry.path().join("status")).as_deref()
                                == Some("connected")
                        {
                            count += 1;
                        }
                    }
                }
                Some(count)
            };
            gpus.push(DoctorGpuEntry {
                card,
                vendor_id,
                device_id,
                driver,
                runtime_status,
                connected_connectors,
            });
        }
    }

    DoctorTopology {
        os_pretty_name,
        kernel_release,
        arch: env::consts::ARCH.to_string(),
        mem_total_mib,
        mem_available_mib,
        zram_active,
        cpu_model: read_cpu_model(proc_root),
        cpu_online,
        cpu_core_list,
        cpu_atom_list,
        cpu_lowpower_list,
        scaling_governor,
        sched_ext_state,
        sched_ext_ops,
        gpus,
    }
}

fn find_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

/// Read up to `cap` bytes from an async pipe while draining any remaining bytes into a tiny
/// scratch buffer until EOF so producers never fail with premature `SIGPIPE` and memory stays bounded.
async fn drain_async_bounded<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut kept = Vec::new();
    let mut scratch = [0_u8; 4096];
    loop {
        let n = reader.read(&mut scratch).await?;
        if n == 0 {
            break;
        }
        let rem = cap.saturating_sub(kept.len());
        if rem > 0 {
            let take = n.min(rem);
            kept.extend_from_slice(&scratch[..take]);
        }
    }
    Ok(kept)
}

pub(super) async fn run_bounded_cmd(program: &str, args: &[&str]) -> Result<(bool, String), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to execute {program}: {e}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let waited = tokio::time::timeout(PROBE_TIMEOUT, async {
        let read_out = async {
            match stdout_pipe {
                Some(pipe) => drain_async_bounded(pipe, MAX_DOCTOR_CMD_STREAM_BYTES)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let read_err = async {
            match stderr_pipe {
                Some(pipe) => drain_async_bounded(pipe, MAX_DOCTOR_CMD_STREAM_BYTES)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let (status_res, raw_out, raw_err) = tokio::join!(child.wait(), read_out, read_err);
        status_res.map(|st| (st, raw_out, raw_err))
    })
    .await;
    let (status, raw_out, raw_err) = match waited {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(e)) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            return Err(format!("failed to execute {program}: {e}"));
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            return Err(format!(
                "{program} timed out after {}s",
                PROBE_TIMEOUT.as_secs()
            ));
        }
    };
    let stdout = String::from_utf8_lossy(&raw_out);
    let stderr = String::from_utf8_lossy(&raw_err);
    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (false, false) => format!("{}\n{}", stdout.trim(), stderr.trim()),
        (false, true) => stdout.trim().to_string(),
        (true, false) => stderr.trim().to_string(),
        (true, true) => String::new(),
    };
    Ok((status.success(), combined))
}

fn resolve_niri_config_path() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("niri/config.kdl"))
}

async fn probe_niri_validate(ctx: &RedactionContext, redactions: &mut usize) -> NiriValidateResult {
    let Some(cfg) = resolve_niri_config_path() else {
        return NiriValidateResult {
            status: "config_missing".into(),
            config_path: "~/.config/niri/config.kdl".into(),
            ok: false,
            output: "unable to resolve XDG_CONFIG_HOME or HOME".into(),
        };
    };
    let (redacted_path, c) = redact_text(&cfg.display().to_string(), ctx);
    *redactions += c;
    if !cfg.exists() {
        return NiriValidateResult {
            status: "config_missing".into(),
            config_path: redacted_path,
            ok: false,
            output: "config.kdl not found".into(),
        };
    }
    if !find_in_path("niri") {
        return NiriValidateResult {
            status: "tool_missing".into(),
            config_path: redacted_path,
            ok: false,
            output: "niri binary not installed in PATH".into(),
        };
    }
    let cfg_str = cfg.to_string_lossy().into_owned();
    match run_bounded_cmd("niri", &["validate", "-c", &cfg_str]).await {
        Ok((ok, raw)) => {
            let (clean, rc) = redact_text(&raw, ctx);
            *redactions += rc;
            NiriValidateResult {
                status: if ok { "ok" } else { "invalid" }.into(),
                config_path: redacted_path,
                ok,
                output: clean,
            }
        }
        Err(err) => {
            let (clean, rc) = redact_text(&err, ctx);
            *redactions += rc;
            NiriValidateResult {
                status: "error".into(),
                config_path: redacted_path,
                ok: false,
                output: clean,
            }
        }
    }
}

async fn probe_user_units() -> Vec<DoctorUnitStatus> {
    if !find_in_path("systemctl") {
        return Vec::new();
    }
    let mut args = vec![
        "--user",
        "show",
        "--property=Id,LoadState,ActiveState,SubState,Result,NRestarts,MemoryCurrent",
        "--",
    ];
    args.extend_from_slice(TRACKED_USER_UNITS);
    let Ok((_ok, raw)) = run_bounded_cmd("systemctl", &args).await else {
        return Vec::new();
    };
    let mut units = Vec::new();
    for block in raw.split("\n\n") {
        let mut id = String::new();
        let mut load_state = String::new();
        let mut active_state = String::new();
        let mut sub_state = String::new();
        let mut result = String::new();
        let mut n_restarts = 0_u32;
        let mut memory_current_bytes = None;
        for line in block.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k.trim() {
                "Id" => id = v.trim().to_string(),
                "LoadState" => load_state = v.trim().to_string(),
                "ActiveState" => active_state = v.trim().to_string(),
                "SubState" => sub_state = v.trim().to_string(),
                "Result" => result = v.trim().to_string(),
                "NRestarts" => n_restarts = v.trim().parse::<u32>().unwrap_or(0),
                "MemoryCurrent" => {
                    memory_current_bytes = v.trim().parse::<u64>().ok().filter(|&n| n < u64::MAX / 2);
                }
                _ => {}
            }
        }
        if !id.is_empty() {
            units.push(DoctorUnitStatus {
                id,
                load_state,
                active_state,
                sub_state,
                result,
                n_restarts,
                memory_current_bytes,
            });
        }
    }
    units
}

async fn probe_shell_ipc(socket: &Path) -> DoctorShellProbe {
    let empty = |error: Option<String>| DoctorShellProbe {
        reachable: false,
        error,
        ipc_rtt_us: None,
        uptime_ms: None,
        rail_visible: None,
        rail_edge: None,
        rail_style: None,
        rail_show_telemetry: None,
        open_surfaces: Vec::new(),
        perf_mode: None,
        perf_auto: None,
        idle_inhibited: None,
        dnd_enabled: None,
        unread_notifications: None,
        active_theme_preset: None,
        dark_mode: None,
        locale: None,
        recording_active: None,
        tray_item_count: None,
        running_window_count: None,
        active_cast_count: None,
        active_cast_dynamic: None,
        overview_open: None,
    };
    let t0 = Instant::now();
    let res = tokio::time::timeout(
        IPC_PROBE_TIMEOUT,
        IpcClient::send_oneshot(socket, DaemonRequest::GetStateSnapshot),
    )
    .await;
    let rtt_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
    match res {
        Ok(Ok(DaemonResponse::StateSnapshot(snap))) => DoctorShellProbe {
            reachable: true,
            error: None,
            ipc_rtt_us: Some(rtt_us),
            uptime_ms: Some(snap.uptime_ms),
            rail_visible: Some(snap.rail_visible),
            rail_edge: Some(snap.rail_edge.as_slug().to_string()),
            rail_style: Some(snap.rail_style.as_slug().to_string()),
            rail_show_telemetry: Some(snap.rail_show_telemetry),
            open_surfaces: snap.open_surfaces,
            perf_mode: Some(snap.perf_mode.as_slug().to_string()),
            perf_auto: Some(snap.perf_auto),
            idle_inhibited: Some(snap.idle_inhibited),
            dnd_enabled: Some(snap.dnd_enabled),
            unread_notifications: Some(snap.unread_notifications),
            active_theme_preset: Some(snap.active_theme_preset),
            dark_mode: Some(snap.dark_mode),
            locale: Some(snap.locale.as_code().to_string()),
            recording_active: Some(snap.recording_active),
            tray_item_count: Some(snap.tray_item_count),
            running_window_count: Some(snap.running_window_count),
            active_cast_count: Some(snap.active_cast_count),
            active_cast_dynamic: Some(snap.active_cast_dynamic),
            overview_open: Some(snap.overview_open),
        },
        Ok(Ok(DaemonResponse::Error { message, .. })) => empty(Some(message)),
        Ok(Ok(_)) => empty(Some("unexpected daemon response".into())),
        Ok(Err(err)) => empty(Some(err.to_string())),
        Err(_) => empty(Some("IPC probe timed out".into())),
    }
}

fn collect_env_audit(ctx: &RedactionContext, redactions: &mut usize) -> DoctorEnvAudit {
    let mut vars = BTreeMap::new();
    for &key in ENV_ALLOWLIST {
        if let Ok(val) = env::var(key)
            && !val.is_empty()
        {
            let (clean, c) = redact_text(&val, ctx);
            *redactions += c;
            vars.insert(key.to_string(), clean);
        }
    }
    let binaries = KEY_BINARIES
        .iter()
        .map(|&b| (b.to_string(), find_in_path(b)))
        .collect();
    DoctorEnvAudit {
        vars,
        niri_socket_set: env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty()),
        dbus_session_set: env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()),
        binaries,
    }
}

async fn probe_journal_warnings(
    lines: usize,
    ctx: &RedactionContext,
    redactions: &mut usize,
) -> (usize, String) {
    if !find_in_path("journalctl") {
        return (0, "journalctl not installed".into());
    }
    let count_str = lines.clamp(1, 500).to_string();
    let args = [
        "--user",
        "-u",
        "niridesk-shell.service",
        "-u",
        "niri.service",
        "-p",
        "warning..emerg",
        "-n",
        &count_str,
        "--no-pager",
        "--output=short-iso",
    ];
    let Ok((_ok, raw)) = run_bounded_cmd("journalctl", &args).await else {
        return (0, String::new());
    };
    let (mut clean, c) = redact_text(&raw, ctx);
    *redactions += c;
    if clean.len() > MAX_JOURNAL_BYTES {
        let mut cut = clean.len() - MAX_JOURNAL_BYTES;
        while cut < clean.len() && !clean.is_char_boundary(cut) {
            cut += 1;
        }
        clean = clean[cut..].to_string();
    }
    let warn_lines = clean
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.eq_ignore_ascii_case("-- No entries --")
        })
        .count();
    (warn_lines, clean)
}

fn synthesize_checks(
    topo: &DoctorTopology,
    niri: &NiriValidateResult,
    units: &[DoctorUnitStatus],
    shell: &DoctorShellProbe,
    stage: &DoctorStageProbe,
    env_audit: &DoctorEnvAudit,
    journal_warn_lines: usize,
) -> Vec<DoctorCheck> {
    let mut checks = Vec::new();
    checks.push(DoctorCheck {
        id: "niri-config".into(),
        severity: if niri.ok {
            CheckSeverity::Ok
        } else if niri.status == "tool_missing" {
            CheckSeverity::Warn
        } else {
            CheckSeverity::Fail
        },
        detail: niri.status.clone(),
    });
    checks.push(DoctorCheck {
        id: "shell-ipc".into(),
        severity: if shell.reachable {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if shell.reachable {
            format!("{}us", shell.ipc_rtt_us.unwrap_or(0))
        } else {
            "offline".into()
        },
    });
    checks.push(synthesize_stage_check(stage));
    let shell_unit = units.iter().find(|u| u.id == "niridesk-shell.service");
    let unit_ok = shell_unit.is_some_and(|u| u.active_state == "active");
    checks.push(DoctorCheck {
        id: "systemd-shell".into(),
        severity: if unit_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: shell_unit.map_or_else(|| "unknown".into(), |u| u.active_state.clone()),
    });
    let portal_ok = units.iter().any(|u| {
        (u.id == "xdg-desktop-portal-gnome.service" || u.id == "xdg-desktop-portal-wlr.service")
            && u.active_state == "active"
    });
    checks.push(DoctorCheck {
        id: "screencast-portal".into(),
        severity: if portal_ok {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if portal_ok { "active" } else { "inactive" }.into(),
    });
    checks.push(DoctorCheck {
        id: "gpu-discovery".into(),
        severity: if topo.gpus.is_empty() {
            CheckSeverity::Warn
        } else {
            CheckSeverity::Ok
        },
        detail: topo.gpus.len().to_string(),
    });
    checks.push(DoctorCheck {
        id: "wayland-session".into(),
        severity: if env_audit.vars.contains_key("WAYLAND_DISPLAY") && env_audit.niri_socket_set {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: if env_audit.niri_socket_set {
            "online"
        } else {
            "headless_or_external"
        }
        .into(),
    });
    checks.push(DoctorCheck {
        id: "journal-warnings".into(),
        severity: if journal_warn_lines == 0 {
            CheckSeverity::Ok
        } else {
            CheckSeverity::Warn
        },
        detail: journal_warn_lines.to_string(),
    });
    checks
}

/// Run the full read-only diagnostic sweep and return a redacted [`DoctorReport`].
pub async fn run_doctor(
    socket: &Path,
    include_journal: bool,
    journal_lines: usize,
    ctx: &RedactionContext,
) -> DoctorReport {
    let mut redactions = 0_usize;
    let topology = probe_topology_in(
        Path::new("/sys"),
        Path::new("/proc"),
        Path::new("/etc/os-release"),
    );
    let niri_validate = probe_niri_validate(ctx, &mut redactions).await;
    let units = probe_user_units().await;
    let mut shell = probe_shell_ipc(socket).await;
    if let Some(err) = shell.error.take() {
        let (clean, c) = redact_text(&err, ctx);
        redactions += c;
        shell.error = Some(clean);
    }
    let mut stage = match probe_default_stage_socket() {
        Some(sock) => probe_stage_ipc(&sock).await,
        None => DoctorStageProbe::default(),
    };
    if let Some(err) = stage.error.take() {
        let (clean, c) = redact_text(&err, ctx);
        redactions += c;
        stage.error = Some(clean);
    }
    let env_audit = collect_env_audit(ctx, &mut redactions);
    let (journal_warning_lines, journal_digest) = if include_journal {
        probe_journal_warnings(journal_lines, ctx, &mut redactions).await
    } else {
        (0, String::new())
    };
    let checks = synthesize_checks(
        &topology,
        &niri_validate,
        &units,
        &shell,
        &stage,
        &env_audit,
        journal_warning_lines,
    );
    DoctorReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        redactions_applied: redactions,
        topology,
        niri_validate,
        units,
        shell,
        stage,
        env_audit,
        journal_included: include_journal,
        journal_warning_lines,
        journal_digest,
        checks,
    }
}
