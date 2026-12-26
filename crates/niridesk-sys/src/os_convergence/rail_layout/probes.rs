//! Zero-script declarative status capsule probe evaluator (`LocalTcpPort`, `SystemdUnit`,
//! `SysfsThermal`, `FileText`).
//!
//! - **Does NOT own**: Config persistence (`config.rs`) or clock formatting (`clock_format.rs`).
//! - **Safety invariants**:
//!   - `SystemdUnit` invokes `systemctl` via `crate::cmd_env::sanitized_std_command` (absolute
//!     resolution, `env_clear()`, `SAFE_SYSTEM_PATH`, `stdin(Stdio::null())`), `--`, `1200ms`
//!     timeout + kill-on-timeout, and `128 B` stdout cap; when `user_bus` is true, allowlisted
//!     `XDG_RUNTIME_DIR` (absolute, no control chars) and `DBUS_SESSION_BUS_ADDRESS` (non-blank,
//!     no control chars) are selectively forwarded after `env_clear()`.
//!   - `FileText` rejects relative paths, `..`, symlinks (`O_NOFOLLOW`), and paths outside
//!     allowlisted runtime/state/sysfs directories.
//!   - `LocalTcpPort` connects strictly to loopback `127.0.0.1` with a `200ms` timeout.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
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
    if trimmed.is_empty() || trimmed.len() > 256 || crate::passkey::has_control_or_bidi(trimmed) {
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
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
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

fn is_loopback_self_connect(local: SocketAddr, peer: SocketAddr) -> bool {
    local == peer
}

fn is_safe_runtime_dir(dir: &str) -> bool {
    dir.starts_with('/') && !crate::passkey::has_control_or_bidi(dir)
}

fn build_systemctl_probe_command(
    unit: &str,
    user_bus: bool,
    xdg_runtime_dir: Option<&str>,
    dbus_session_addr: Option<&str>,
) -> std::io::Result<Command> {
    // Use Minimal so caller-supplied (or test-injected) bus env is never shadowed by host env.
    let mut cmd = sanitized_std_command("systemctl", SessionEnvScope::Minimal)?;
    if user_bus {
        cmd.arg("--user");
        if let Some(dir) = xdg_runtime_dir
            && is_safe_runtime_dir(dir)
        {
            cmd.env("XDG_RUNTIME_DIR", dir);
        }
        if let Some(addr) = dbus_session_addr
            && !addr.trim().is_empty()
            && !crate::passkey::has_control_or_bidi(addr)
        {
            cmd.env("DBUS_SESSION_BUS_ADDRESS", addr);
        }
    }
    cmd.args(["is-active", "--", unit.trim()]);
    Ok(cmd)
}

fn probe_systemd_unit(unit: &str, user_bus: bool) -> (bool, String) {
    if !is_valid_systemd_unit(unit) {
        return (false, "invalid unit".to_string());
    }
    let xdg_runtime_dir = if user_bus {
        std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|s| is_safe_runtime_dir(s))
            .or_else(|| {
                let cand = format!("/run/user/{}", fs_safe::effective_uid());
                Path::new(&cand).is_dir().then_some(cand)
            })
    } else {
        None
    };
    let dbus_session_addr = if user_bus {
        std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let Ok(cmd) = build_systemctl_probe_command(
        unit,
        user_bus,
        xdg_runtime_dir.as_deref(),
        dbus_session_addr.as_deref(),
    ) else {
        return (false, "systemctl unavailable".to_string());
    };

    let out = match crate::polkit::run_command_output_bounded_sync(
        cmd,
        SYSTEMCTL_TIMEOUT,
        MAX_CAPSULE_PROBE_BYTES,
        "systemctl",
    ) {
        Ok(out) => out,
        Err(crate::polkit::PkexecError::TimedOut { .. }) => {
            return (false, "timeout".to_string());
        }
        Err(_) => return (false, "systemctl unavailable".to_string()),
    };
    let status_txt = sanitize_single_line(&String::from_utf8_lossy(&out.stdout), 24);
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
        let raw = fs_safe::read_string_bounded_strict(&temp_path, 4 * 1024, false).ok()?;
        let milli = raw.trim().parse::<i64>().ok()?;
        let deg_c = i16::try_from(milli / 1000).ok()?;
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
        for entry in entries.filter_map(Result::ok).take(128) {
            let p = entry.path();
            if !entry.file_name().to_string_lossy().starts_with("thermal_zone") {
                continue;
            }
            let name = fs_safe::read_string_bounded_strict(&p.join("type"), 4 * 1024, false)
                .ok()
                .map(|s| sanitize_single_line(&s, 48))
                .unwrap_or_default();
            let _ = scan_pair(name, p.join("temp"));
        }
    }
    if let Ok(entries) = fs::read_dir(sysfs_root.join("class/hwmon")) {
        for entry in entries.filter_map(Result::ok).take(128) {
            let p = entry.path();
            let name = fs_safe::read_string_bounded_strict(&p.join("name"), 4 * 1024, false)
                .ok()
                .map(|s| sanitize_single_line(&s, 48))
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
                .is_ok_and(|stream| {
                    // Guard against Linux TCP loopback simultaneous self-connect where probing an
                    // unoccupied ephemeral port assigns `local_addr == peer_addr`.
                    stream
                        .local_addr()
                        .ok()
                        .zip(stream.peer_addr().ok())
                        .is_none_or(|(local, peer)| !is_loopback_self_connect(local, peer))
                });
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
                tooltip: format!("{} ({scope}) · {detail}", sanitize_single_line(unit, 128)),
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
                    tooltip: format!(
                        "thermal sensor unavailable ({})",
                        sanitize_single_line(zone_name, 48)
                    ),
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
                    tooltip: format!(
                        "{}: {snippet}",
                        sanitize_single_line(&safe_path.to_string_lossy(), 256)
                    ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_env::SAFE_SYSTEM_PATH;
    use std::collections::HashMap;
    use std::ffi::OsStr;

    fn env_map(cmd: &Command) -> HashMap<String, Option<String>> {
        cmd.get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|s| s.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn systemctl_probe_command_scopes_session_env_to_user_bus_only() {
        let sys_cmd = build_systemctl_probe_command(
            "sshd.service",
            false,
            Some("/run/user/1000"),
            Some("unix:path=/run/user/1000/bus"),
        )
        .unwrap();
        let sys_args: Vec<&OsStr> = sys_cmd.get_args().collect();
        assert_eq!(sys_args, vec!["is-active", "--", "sshd.service"]);
        let sys_envs = env_map(&sys_cmd);
        assert_eq!(sys_envs.get("PATH"), Some(&Some(SAFE_SYSTEM_PATH.into())));
        assert_eq!(sys_envs.get("LC_ALL"), Some(&Some("C".into())));
        assert!(!sys_envs.contains_key("XDG_RUNTIME_DIR"));
        assert!(!sys_envs.contains_key("DBUS_SESSION_BUS_ADDRESS"));

        let user_cmd = build_systemctl_probe_command(
            "pipewire.service",
            true,
            Some("/run/user/1000"),
            Some("unix:path=/run/user/1000/bus"),
        )
        .unwrap();
        let user_args: Vec<&OsStr> = user_cmd.get_args().collect();
        assert_eq!(user_args, vec!["--user", "is-active", "--", "pipewire.service"]);
        let user_envs = env_map(&user_cmd);
        assert_eq!(
            user_envs.get("XDG_RUNTIME_DIR"),
            Some(&Some("/run/user/1000".into()))
        );
        assert_eq!(
            user_envs.get("DBUS_SESSION_BUS_ADDRESS"),
            Some(&Some("unix:path=/run/user/1000/bus".into()))
        );
    }

    #[test]
    fn systemctl_probe_command_rejects_relative_and_control_byte_session_env() {
        for bad_rt in [
            "relative/dir",
            "/run/user/1000\nEVIL=1",
            "/run/user/1000\0bad",
        ] {
            for bad_bus in ["unix:path=/tmp/a\r\n", "unix:path=/tmp/a\0b", "   "] {
                let cmd = build_systemctl_probe_command(
                    "pipewire.service",
                    true,
                    Some(bad_rt),
                    Some(bad_bus),
                )
                .unwrap();
                let envs = env_map(&cmd);
                assert!(
                    !envs.contains_key("XDG_RUNTIME_DIR"),
                    "expected rejection for XDG_RUNTIME_DIR={bad_rt:?}"
                );
                assert!(
                    !envs.contains_key("DBUS_SESSION_BUS_ADDRESS"),
                    "expected rejection for DBUS_SESSION_BUS_ADDRESS={bad_bus:?}"
                );
            }
        }
    }

    #[test]
    fn loopback_self_connect_detector_flags_identical_endpoints() {
        let ep_a: SocketAddr = "127.0.0.1:41234".parse().unwrap();
        let ep_b: SocketAddr = "127.0.0.1:41235".parse().unwrap();
        assert!(is_loopback_self_connect(ep_a, ep_a));
        assert!(!is_loopback_self_connect(ep_a, ep_b));
    }

    #[test]
    fn read_bounded_text_file_rejects_symlinks_and_directories() {
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-capsule-file-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let regular = tmp.join("status.txt");
        fs::write(&regular, "  ok  \nsecond\n").unwrap();
        assert_eq!(read_bounded_text_file(&regular).as_deref(), Some("ok"));
        assert_eq!(read_bounded_text_file(&tmp), None);

        let sym = tmp.join("link.txt");
        std::os::unix::fs::symlink(&regular, &sym).unwrap();
        assert_eq!(read_bounded_text_file(&sym), None);

        let _ = fs::remove_dir_all(&tmp);
    }
}
