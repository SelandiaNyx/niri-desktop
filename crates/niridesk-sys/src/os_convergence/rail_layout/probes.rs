//! Zero-script declarative status capsule probe evaluator (`LocalTcpPort`, `SystemdUnit`,
//! `SysfsThermal`, `FileText`).
//!
//! - **Does NOT own**: Config persistence (`config.rs`) or clock formatting (`clock_format.rs`).
//! - **Safety invariants**:
//!   - `SystemdUnit` invokes `/usr/bin/systemctl` directly with `env_clear()`, `--`, `1200ms`
//!     timeout + kill-on-timeout, and `128 B` stdout cap.
//!   - `FileText` rejects relative paths, `..`, symlinks (`O_NOFOLLOW`), and paths outside
//!     allowlisted runtime/state/sysfs directories.
//!   - `LocalTcpPort` connects strictly to loopback `127.0.0.1` with a `200ms` timeout.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::fs_safe;

use super::config::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_CAPSULE_PROBE_BYTES, RailLayoutConfig,
    is_valid_systemd_unit, is_valid_thermal_zone_query, sanitize_single_line,
};

const SYSTEMCTL_TIMEOUT: Duration = Duration::from_millis(1200);
const TCP_PROBE_TIMEOUT: Duration = Duration::from_millis(200);

/// Result of evaluating a single zero-script declarative status capsule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatedRailCapsule {
    pub id: String,
    pub label: String,
    pub text: String,
    pub active: bool,
    pub warn: bool,
    pub tooltip: String,
}

fn default_allowed_file_roots() -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(4);
    if let Ok(rt) = fs_safe::resolve_xdg_dir_strict("XDG_RUNTIME_DIR", ".cache/run") {
        roots.push(rt);
    }
    if let Ok(st) = fs_safe::resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state") {
        roots.push(st);
    }
    roots.push(PathBuf::from("/sys/class/power_supply"));
    roots
}

fn resolve_safe_capsule_file(raw: &str, allowed_roots: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    let path = Path::new(trimmed);
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let canon = fs::canonicalize(path).ok()?;
    let in_allowed = allowed_roots.iter().any(|root| {
        fs::canonicalize(root)
            .ok()
            .is_some_and(|canon_root| canon.starts_with(&canon_root))
    });
    in_allowed.then_some(canon)
}

fn read_bounded_text_file(path: &Path) -> Option<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let mut buf = Vec::with_capacity(MAX_CAPSULE_PROBE_BYTES);
    let _ = file
        .by_ref()
        .take(MAX_CAPSULE_PROBE_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

fn probe_systemd_unit(unit: &str, user_bus: bool) -> (bool, String) {
    if !is_valid_systemd_unit(unit) {
        return (false, "invalid unit".to_string());
    }
    let mut cmd = Command::new("/usr/bin/systemctl");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if user_bus {
        cmd.arg("--user");
    }
    cmd.args(["is-active", "--", unit.trim()]);

    let Ok(mut child) = cmd.spawn() else {
        return (false, "systemctl unavailable".to_string());
    };
    let deadline = Instant::now() + SYSTEMCTL_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return (false, "timeout".to_string());
            }
        }
    }
    let mut out_bytes = Vec::with_capacity(MAX_CAPSULE_PROBE_BYTES);
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout
            .by_ref()
            .take(MAX_CAPSULE_PROBE_BYTES as u64)
            .read_to_end(&mut out_bytes);
    }
    let status_txt = sanitize_single_line(&String::from_utf8_lossy(&out_bytes), 24);
    let active = status_txt == "active";
    let detail = if status_txt.is_empty() {
        "inactive".to_string()
    } else {
        status_txt
    };
    (active, detail)
}

fn probe_sysfs_thermal(sysfs_root: &Path, zone_name: &str) -> Option<(i16, String)> {
    let query = zone_name.trim().to_ascii_lowercase();
    if !is_valid_thermal_zone_query(&query) {
        return None;
    }
    let mut best: Option<(i16, String)> = None;
    let mut scan_pair = |label: String, temp_path: PathBuf| {
        let raw = fs::read_to_string(temp_path).ok()?;
        let milli = raw.trim().parse::<i64>().ok()?;
        let deg_c = (milli / 1000) as i16;
        if !(-20..=140).contains(&deg_c) {
            return None;
        }
        if !query.is_empty() && !label.to_ascii_lowercase().contains(&query) {
            return None;
        }
        if best.as_ref().is_none_or(|(prev, _)| deg_c > *prev) {
            best = Some((deg_c, label));
        }
        Some(())
    };

    if let Ok(entries) = fs::read_dir(sysfs_root.join("class/thermal")) {
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if !entry.file_name().to_string_lossy().starts_with("thermal_zone") {
                continue;
            }
            let name = fs::read_to_string(p.join("type"))
                .ok()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let _ = scan_pair(name, p.join("temp"));
        }
    }
    if let Ok(entries) = fs::read_dir(sysfs_root.join("class/hwmon")) {
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            let name = fs::read_to_string(p.join("name"))
                .ok()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let _ = scan_pair(name, p.join("temp1_input"));
        }
    }
    best
}

/// Evaluate a single declarative status capsule with injectable roots for deterministic testing.
pub fn evaluate_declarative_capsule_in(
    cap: &DeclarativeStatusCapsule,
    sysfs_root: &Path,
    allowed_file_roots: &[PathBuf],
    allow_systemctl: bool,
) -> EvaluatedRailCapsule {
    let label = sanitize_single_line(&cap.label, 8);
    match &cap.probe {
        DeclarativeProbeKind::LocalTcpPort { port } => {
            let active = *port > 0
                && TcpStream::connect_timeout(
                    &SocketAddr::from((Ipv4Addr::LOCALHOST, *port)),
                    TCP_PROBE_TIMEOUT,
                )
                .is_ok();
            let text = if active {
                format!("{label} ●")
            } else {
                format!("{label} ○")
            };
            EvaluatedRailCapsule {
                id: cap.id.clone(),
                text,
                tooltip: format!("127.0.0.1:{port} · {}", if active { "UP" } else { "DOWN" }),
                label,
                active,
                warn: false,
            }
        }
        DeclarativeProbeKind::SystemdUnit { unit, user_bus } => {
            let (active, detail) = if allow_systemctl {
                probe_systemd_unit(unit, *user_bus)
            } else {
                (false, "skipped".to_string())
            };
            let text = if active {
                format!("{label} ●")
            } else {
                format!("{label} ○")
            };
            let scope = if *user_bus { "user" } else { "system" };
            EvaluatedRailCapsule {
                id: cap.id.clone(),
                text,
                tooltip: format!("{unit} ({scope}) · {detail}"),
                label,
                active,
                warn: false,
            }
        }
        DeclarativeProbeKind::SysfsThermal { zone_name, warn_c } => {
            if let Some((deg_c, source)) = probe_sysfs_thermal(sysfs_root, zone_name) {
                let warn = deg_c >= *warn_c;
                let text = format!("{label} {deg_c}°");
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text,
                    tooltip: format!("{source} · {deg_c}°C (warn {warn_c}°C)"),
                    label,
                    active: true,
                    warn,
                }
            } else {
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text: format!("{label} --"),
                    tooltip: format!("thermal sensor unavailable ({zone_name})"),
                    label,
                    active: false,
                    warn: false,
                }
            }
        }
        DeclarativeProbeKind::FileText { path, max_chars } => {
            let max_c = usize::from((*max_chars).clamp(1, 12));
            if let Some(safe_path) = resolve_safe_capsule_file(path, allowed_file_roots)
                && let Some(line) = read_bounded_text_file(&safe_path)
            {
                let snippet = sanitize_single_line(&line, max_c);
                let text = if snippet.is_empty() {
                    format!("{label} --")
                } else {
                    sanitize_single_line(&format!("{label} {snippet}"), 16)
                };
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text,
                    tooltip: format!("{}: {snippet}", safe_path.display()),
                    label,
                    active: !snippet.is_empty(),
                    warn: false,
                }
            } else {
                EvaluatedRailCapsule {
                    id: cap.id.clone(),
                    text: format!("{label} --"),
                    tooltip: "file unavailable or disallowed".to_string(),
                    label,
                    active: false,
                    warn: false,
                }
            }
        }
    }
}

/// Evaluate a single declarative status capsule against live host sysfs/XDG roots.
pub fn evaluate_declarative_capsule(cap: &DeclarativeStatusCapsule) -> EvaluatedRailCapsule {
    let allowed = default_allowed_file_roots();
    evaluate_declarative_capsule_in(cap, Path::new("/sys"), &allowed, true)
}

/// Evaluate all enabled capsules in `cfg`, omitting inactive ones when `hide_when_inactive` is set.
pub fn evaluate_enabled_capsules(cfg: &RailLayoutConfig) -> Vec<EvaluatedRailCapsule> {
    let allowed = default_allowed_file_roots();
    cfg.sanitized()
        .capsules
        .iter()
        .filter(|cap| cap.enabled)
        .filter_map(|cap| {
            let res = evaluate_declarative_capsule_in(cap, Path::new("/sys"), &allowed, true);
            if cap.hide_when_inactive && !res.active {
                None
            } else {
                Some(res)
            }
        })
        .collect()
}
