//! Read-only, zero-sudo concurrent system & session diagnostic collector for `niridesk-ctl doctor`.
//!
//! - **Owns**: Bounded subprocess runner ([`run_bounded_cmd`]), `niri validate -c`, single-call
//!   `systemctl --user show` unit status, safe non-PII `niridesk-shell` IPC snapshot extraction,
//!   allowlisted env/binary presence audit, bounded `journalctl --user` warning digest, and
//!   concurrent [`run_doctor`] orchestration via `tokio::join!`.
//! - **Does NOT own**: Serializable report models (`types.rs`), sysfs/procfs topology discovery
//!   (`topology.rs`), health check synthesis (`checks.rs`), PII redaction rules (`redact.rs`),
//!   `.tar.gz` archive writing (`archive.rs`), or CLI flag parsing (`crate::cli`).
//! - **Safety & hardware boundaries**: NEVER dumps full `env`, delegates D3cold-safe DRM GPU
//!   probing to `topology::probe_topology_in` on `spawn_blocking`, and caps every subprocess at
//!   `3 s` with `LC_ALL=C`, `NO_COLOR=1`, `Stdio::null()`, and `kill_on_drop(true)`.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient};
use tokio::process::Command;

use super::checks::synthesize_checks;
use super::redact::{RedactionContext, redact_text};
use super::stage_probe::{DoctorStageProbe, probe_default_stage_socket, probe_stage_ipc};

pub use super::topology::probe_topology_in;
pub use super::types::{
    CheckSeverity, DoctorCheck, DoctorEnvAudit, DoctorGpuEntry, DoctorReport, DoctorShellProbe,
    DoctorTopology, DoctorUnitStatus, NiriValidateResult,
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

async fn probe_niri_validate(ctx: &RedactionContext) -> (NiriValidateResult, usize) {
    let mut redactions = 0_usize;
    let Some(cfg) = resolve_niri_config_path() else {
        return (
            NiriValidateResult {
                status: "config_missing".into(),
                config_path: "~/.config/niri/config.kdl".into(),
                ok: false,
                output: "unable to resolve XDG_CONFIG_HOME or HOME".into(),
            },
            0,
        );
    };
    let (redacted_path, c) = redact_text(&cfg.display().to_string(), ctx);
    redactions += c;
    if !cfg.exists() {
        return (
            NiriValidateResult {
                status: "config_missing".into(),
                config_path: redacted_path,
                ok: false,
                output: "config.kdl not found".into(),
            },
            redactions,
        );
    }
    if !find_in_path("niri") {
        return (
            NiriValidateResult {
                status: "tool_missing".into(),
                config_path: redacted_path,
                ok: false,
                output: "niri binary not installed in PATH".into(),
            },
            redactions,
        );
    }
    let cfg_str = cfg.to_string_lossy().into_owned();
    let result = match run_bounded_cmd("niri", &["validate", "-c", &cfg_str]).await {
        Ok((ok, raw)) => {
            let (clean, rc) = redact_text(&raw, ctx);
            redactions += rc;
            NiriValidateResult {
                status: if ok { "ok" } else { "invalid" }.into(),
                config_path: redacted_path,
                ok,
                output: clean,
            }
        }
        Err(err) => {
            let (clean, rc) = redact_text(&err, ctx);
            redactions += rc;
            NiriValidateResult {
                status: "error".into(),
                config_path: redacted_path,
                ok: false,
                output: clean,
            }
        }
    };
    (result, redactions)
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

fn collect_env_audit(ctx: &RedactionContext) -> (DoctorEnvAudit, usize) {
    let mut redactions = 0_usize;
    let mut vars = BTreeMap::new();
    for &key in ENV_ALLOWLIST {
        if let Ok(val) = env::var(key)
            && !val.is_empty()
        {
            let (clean, c) = redact_text(&val, ctx);
            redactions += c;
            vars.insert(key.to_string(), clean);
        }
    }
    let binaries = KEY_BINARIES
        .iter()
        .map(|&b| (b.to_string(), find_in_path(b)))
        .collect();
    (
        DoctorEnvAudit {
            vars,
            niri_socket_set: env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty()),
            dbus_session_set: env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()),
            binaries,
        },
        redactions,
    )
}

async fn probe_journal_warnings(lines: usize, ctx: &RedactionContext) -> (usize, String, usize) {
    if !find_in_path("journalctl") {
        return (0, "journalctl not installed".into(), 0);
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
        return (0, String::new(), 0);
    };
    let (mut clean, c) = redact_text(&raw, ctx);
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
    (warn_lines, clean, c)
}

/// Run the full read-only diagnostic sweep concurrently and return a redacted [`DoctorReport`].
pub async fn run_doctor(
    socket: &Path,
    include_journal: bool,
    journal_lines: usize,
    ctx: &RedactionContext,
) -> DoctorReport {
    let topology_fut = async {
        tokio::task::spawn_blocking(|| {
            probe_topology_in(
                Path::new("/sys"),
                Path::new("/proc"),
                Path::new("/etc/os-release"),
            )
        })
        .await
        .unwrap_or_else(|_| {
            probe_topology_in(
                Path::new("/sys"),
                Path::new("/proc"),
                Path::new("/etc/os-release"),
            )
        })
    };
    let stage_fut = async {
        match probe_default_stage_socket() {
            Some(sock) => probe_stage_ipc(&sock).await,
            None => DoctorStageProbe::default(),
        }
    };
    let journal_fut = async {
        if include_journal {
            probe_journal_warnings(journal_lines, ctx).await
        } else {
            (0, String::new(), 0)
        }
    };

    let (
        topology,
        (niri_validate, niri_redactions),
        units,
        mut shell,
        mut stage,
        (journal_warning_lines, journal_digest, journal_redactions),
    ) = tokio::join!(
        topology_fut,
        probe_niri_validate(ctx),
        probe_user_units(),
        probe_shell_ipc(socket),
        stage_fut,
        journal_fut,
    );

    let mut redactions = niri_redactions + journal_redactions;
    if let Some(err) = shell.error.take() {
        let (clean, c) = redact_text(&err, ctx);
        redactions += c;
        shell.error = Some(clean);
    }
    if let Some(err) = stage.error.take() {
        let (clean, c) = redact_text(&err, ctx);
        redactions += c;
        stage.error = Some(clean);
    }
    let (env_audit, env_redactions) = collect_env_audit(ctx);
    redactions += env_redactions;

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
